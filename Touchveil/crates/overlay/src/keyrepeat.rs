//! Key repeat for the text boxes (scratchpad text, layout editor fields).
//!
//! layer-shika passes key presses and releases to Slint, but never repeats a held key.
//! So the overlay does it itself: `Held` decides which keys repeat and when a release
//! ends it, and a small thread sends `Msg::KeyRepeat` after the delay and then at the
//! rate, while a key is held. Rate and delay come from `[keyboard]` or Hyprland's
//! `input:repeat_rate` / `input:repeat_delay`.

use crate::app::Msg;
use layer_shika::calloop::channel::Sender;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Used when neither `[keyboard]` nor Hyprland say otherwise (Hyprland's own defaults).
pub const DEFAULT_RATE: u32 = 25;
pub const DEFAULT_DELAY_MS: u32 = 600;

/// Slint's codes of keys that may repeat besides plain text (see `slint::platform::Key`).
const BACKSPACE: char = '\u{8}';
const DELETE: char = '\u{7f}';
const UP: char = '\u{F700}';
const DOWN: char = '\u{F701}';
const LEFT: char = '\u{F702}';
const RIGHT: char = '\u{F703}';

/// Whether a held key repeats: text, Backspace, Delete and the arrows; with Ctrl only
/// Backspace, Delete and the arrows (word by word). Not Escape, Enter, Tab, modifiers,
/// function keys or shortcuts like Ctrl+V.
pub fn repeats(key: &str, ctrl: bool) -> bool {
    let mut chars = key.chars();
    let Some(c) = chars.next() else {
        return false;
    };
    if chars.next().is_some() {
        // Several characters at once (compose): typed once.
        return false;
    }
    match c {
        BACKSPACE | DELETE | UP | DOWN | LEFT | RIGHT => true,
        _ if ctrl => false,
        _ => !c.is_control() && !('\u{F700}'..='\u{F8FF}').contains(&c),
    }
}

/// Keys that are down and the one that repeats.
#[derive(Default, Debug)]
pub struct Held {
    /// The repeating key and whether Ctrl was down when it was pressed.
    pub key: Option<(String, bool)>,
    /// Other keys pressed while it was held that are still down (to tell their release
    /// from the release of the repeating key).
    others: Vec<String>,
}

impl Held {
    /// A key went down. Returns whether a repeat starts (a new one replaces the old).
    pub fn press(&mut self, key: &str, ctrl: bool) -> bool {
        if repeats(key, ctrl) {
            if let Some((old, _)) = self.key.take() {
                self.others.push(old);
            }
            self.key = Some((key.to_string(), ctrl));
            true
        } else {
            if !is_modifier(key) && self.key.is_some() {
                // Any other key (Enter, Escape, Ctrl+V, ...) ends the repeat, like in
                // other programs.
                self.stop();
            }
            false
        }
    }

    /// A key went up. Returns whether the repeat ends.
    pub fn release(&mut self, key: &str) -> bool {
        let Some((held, _)) = &self.key else {
            return false;
        };
        if is_modifier(key) {
            return false;
        }
        if same_key(held, key) {
            self.stop();
            return true;
        }
        if let Some(i) = self.others.iter().position(|k| same_key(k, key)) {
            self.others.remove(i);
            return false;
        }
        // A release we cannot match (Shift changed the text between press and release,
        // e.g. "!" down and "1" up): better stop than repeat forever.
        self.stop();
        true
    }

    pub fn stop(&mut self) {
        self.key = None;
        self.others.clear();
    }
}

/// Same key, whether Shift or Caps Lock changed in between.
fn same_key(a: &str, b: &str) -> bool {
    a == b || a.to_lowercase() == b.to_lowercase()
}

/// Shift, Ctrl, Alt, AltGr, Caps Lock, Meta and their right-hand twins in Slint's codes.
fn is_modifier(key: &str) -> bool {
    let mut chars = key.chars();
    matches!(
        (chars.next(), chars.next()),
        (Some('\u{10}'..='\u{18}'), None)
    )
}

#[derive(Default)]
struct State {
    /// Number of the current hold; a new press or a stop changes it.
    gen: u64,
    held: bool,
    delay: Duration,
    interval: Duration,
}

/// Sends `Msg::KeyRepeat(gen)` while a key is held: once after the delay, then at the
/// rate. At most one message waits in the channel, so a slow event loop does not get a
/// burst of keys afterwards.
pub struct Repeater {
    state: Arc<(Mutex<State>, Condvar)>,
    pending: Arc<AtomicBool>,
}

impl Repeater {
    pub fn new(tx: Sender<Msg>) -> Self {
        let state = Arc::new((Mutex::new(State::default()), Condvar::new()));
        let pending = Arc::new(AtomicBool::new(false));
        let (s, p) = (state.clone(), pending.clone());
        std::thread::spawn(move || run(&s, &p, &tx));
        Self { state, pending }
    }

    /// Starts repeating (after `delay`) at `rate` keys per second; returns the number of
    /// this hold. A rate of 0 does nothing.
    pub fn start(&self, rate: u32, delay_ms: u32) -> u64 {
        let (m, cv) = &*self.state;
        let mut s = m.lock().unwrap();
        s.gen += 1;
        s.held = rate > 0;
        s.delay = Duration::from_millis(u64::from(delay_ms));
        s.interval = Duration::from_secs(1) / rate.max(1);
        cv.notify_all();
        s.gen
    }

    pub fn stop(&self) {
        let (m, cv) = &*self.state;
        let mut s = m.lock().unwrap();
        if s.held {
            s.gen += 1;
            s.held = false;
            cv.notify_all();
        }
    }

    /// The event loop took the waiting message.
    pub fn taken(&self) {
        self.pending.store(false, Ordering::Release);
    }
}

fn run(state: &(Mutex<State>, Condvar), pending: &AtomicBool, tx: &Sender<Msg>) {
    let (m, cv) = state;
    let mut s = m.lock().unwrap();
    loop {
        while !s.held {
            s = cv.wait(s).unwrap();
        }
        let gen = s.gen;
        let mut wait = s.delay;
        loop {
            let (next, _) = cv
                .wait_timeout_while(s, wait, |st| st.gen == gen && st.held)
                .unwrap();
            s = next;
            if s.gen != gen || !s.held {
                break;
            }
            if !pending.swap(true, Ordering::AcqRel) && tx.send(Msg::KeyRepeat(gen)).is_err() {
                return;
            }
            wait = s.interval;
        }
    }
}

/// Hyprland's repeat rate and delay (`input:repeat_rate`, `input:repeat_delay`), if it
/// answers. Blocks for at most a moment (one request on its socket each).
pub fn hyprland() -> Option<(u32, u32)> {
    let sock = crate::hypr::socket_dir()?.join(".socket.sock");
    let get = |name: &str| -> Option<u32> {
        let reply = crate::hypr::request(&sock, &format!("j/getoption {name}")).ok()?;
        option_int(&reply)
    };
    Some((get("input:repeat_rate")?, get("input:repeat_delay")?))
}

/// The integer of a `j/getoption` reply, e.g. `{"option": "input:repeat_rate", "int": 25, "set": true}`.
fn option_int(reply: &str) -> Option<u32> {
    let v: serde_json::Value = serde_json::from_str(reply).ok()?;
    u32::try_from(v.get("int")?.as_i64()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn which_keys_repeat() {
        assert!(repeats("a", false));
        assert!(repeats("Ä", false));
        assert!(repeats(" ", false));
        assert!(repeats("\u{8}", false));
        assert!(repeats("\u{8}", true)); // Ctrl+Backspace: word by word
        assert!(repeats("\u{F702}", true));
        assert!(repeats("\u{7f}", false));
        assert!(!repeats("v", true)); // Ctrl+V
        assert!(!repeats("\u{16}", false)); // Ctrl+V as the keymap reports it
        assert!(!repeats("\u{1b}", false)); // Escape
        assert!(!repeats("\n", false));
        assert!(!repeats("\r", false));
        assert!(!repeats("\t", false));
        assert!(!repeats("\u{10}", false)); // Shift
        assert!(!repeats("\u{F704}", false)); // F1
        assert!(!repeats("", false));
        assert!(!repeats("ab", false));
    }

    #[test]
    fn release_of_the_held_key_stops() {
        let mut h = Held::default();
        assert!(h.press("a", false));
        assert!(!h.release("\u{10}")); // Shift up: keeps going
        assert!(h.key.is_some());
        assert!(h.release("A")); // Shift changed the text: still the same key
        assert!(h.key.is_none());
        assert!(!h.release("a")); // nothing held
    }

    #[test]
    fn a_new_key_takes_over_and_the_old_release_is_ignored() {
        let mut h = Held::default();
        assert!(h.press("a", false));
        assert!(h.press("b", false));
        assert_eq!(h.key, Some(("b".into(), false)));
        assert!(!h.release("a")); // the old key goes up: b keeps repeating
        assert_eq!(h.key, Some(("b".into(), false)));
        assert!(h.release("b"));
    }

    #[test]
    fn other_keys_end_the_repeat() {
        let mut h = Held::default();
        h.press("\u{8}", false);
        assert!(!h.press("\u{10}", false)); // Shift down: keeps going
        assert!(h.key.is_some());
        assert!(!h.press("\u{1b}", false)); // Escape
        assert!(h.key.is_none());
        h.press("x", false);
        assert!(h.release("?")); // unknown release: stop rather than repeat forever
        assert!(h.key.is_none());
    }

    #[test]
    fn hyprland_option_reply() {
        let r = r#"{"option": "input:repeat_rate", "int": 40, "set": true}"#;
        assert_eq!(option_int(r), Some(40));
        assert_eq!(option_int("no such option"), None);
        assert_eq!(option_int(r#"{"int": -1}"#), None);
    }

    #[test]
    fn repeater_sends_after_the_delay_until_stopped() {
        let (tx, rx) = layer_shika::calloop::channel::channel::<Msg>();
        let r = Repeater::new(tx);
        let gen = r.start(100, 30);
        let first = std::time::Instant::now();
        let mut got = 0;
        while got < 3 && first.elapsed() < Duration::from_secs(2) {
            match rx.try_recv() {
                Ok(Msg::KeyRepeat(g)) => {
                    assert_eq!(g, gen);
                    got += 1;
                    r.taken();
                }
                Ok(_) => unreachable!(),
                Err(_) => std::thread::sleep(Duration::from_millis(2)),
            }
        }
        assert_eq!(got, 3);
        assert!(first.elapsed() >= Duration::from_millis(30));
        r.stop();
        r.taken();
        // Drain one that may have been on its way, then nothing more comes.
        std::thread::sleep(Duration::from_millis(50));
        while rx.try_recv().is_ok() {}
        std::thread::sleep(Duration::from_millis(60));
        assert!(rx.try_recv().is_err());
    }
}
