//! Custom gestures: send their shapes to the daemon, run the one it recognized, and show
//! a short hint that it fired.

use super::view::num;
use super::{Msg, Overlay};
use crate::gestures::{self, Action};
use crate::link::send_to_daemon;
use layer_shika::slint_interpreter::Value;
use std::time::Duration;
use touchveil_common::ToDaemon;

/// Id of the problems with `[[gestures]]` among the warnings.
const GESTURES_WARNING: &str = "gestures";
/// How long the hint stays after the last step.
const HINT: Duration = Duration::from_millis(900);
/// How often the config file is looked at while the overlay is closed.
const CONFIG_CHECK: Duration = Duration::from_secs(2);

/// Sends `Msg::ConfigCheck` now and then (a stat of the file, nothing more).
pub(super) fn watch_config(tx: layer_shika::calloop::channel::Sender<Msg>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(CONFIG_CHECK);
        if tx.send(Msg::ConfigCheck).is_err() {
            return;
        }
    });
}

impl Overlay {
    /// The config changed: check the gestures again and tell the daemon.
    pub(super) fn gestures_config(&mut self) {
        let (ready, problems) = self.cfg.custom_gestures();
        for p in &problems {
            eprintln!("{p}");
        }
        if problems.is_empty() {
            self.unwarn(GESTURES_WARNING);
        } else {
            self.warn(GESTURES_WARNING, &problems.join("\n"));
        }
        self.gestures = ready;
        self.send_gestures();
    }

    /// Sends the gestures if the daemon does not have them yet.
    pub(super) fn send_gestures(&mut self) {
        let g = gestures::shapes(&self.gestures, self.cfg.gesture.gather_ms);
        if self.sent_gestures.as_ref() != Some(&g) {
            self.sent_gestures = Some(g.clone());
            send_to_daemon(&self.writer, ToDaemon::Gestures(g));
        }
    }

    /// The daemon recognized gesture `index` (`step` counts repeats, from 0).
    pub(super) fn gesture_fired(&mut self, index: usize, step: u32) {
        let Some(g) = self.gestures.get(index).cloned() else {
            return;
        };
        match &g.action {
            Action::Exec(cmd) => crate::exec::spawn(cmd),
            Action::Dispatch(d) => dispatch(d.clone()),
        }
        if g.feedback && !self.open {
            self.gesture_hint_serial += 1;
            let text = if step > 0 {
                format!("{} ×{}", g.label, step + 1)
            } else {
                g.label.clone()
            };
            self.set("gfb-glyph", Value::String(gestures::glyph(&g.shape).into()));
            self.set("gfb-text", Value::String(text.as_str().into()));
            self.set("gfb-dir", num(gfb_dir(&g.shape)));
            self.set("gfb-on", Value::Bool(true));
            let serial = self.gesture_hint_serial;
            let tx = self.tx.clone();
            std::thread::spawn(move || {
                std::thread::sleep(HINT);
                let _ = tx.send(Msg::GestureHintOff(serial));
            });
        }
    }

    /// The hint's time is over (unless a newer one came since).
    pub(super) fn gesture_hint_off(&mut self, serial: u64) {
        if serial == self.gesture_hint_serial {
            self.set("gfb-on", Value::Bool(false));
        }
    }
}

/// Which way the hint slides: 0 none, 1 left, 2 right, 3 up, 4 down.
fn gfb_dir(s: &touchveil_common::gesture::Shape) -> f32 {
    use touchveil_common::gesture::{Dir, Kind};
    match (s.kind, s.dir) {
        (Kind::Swipe | Kind::Edge, Dir::Left) => 1.0,
        (Kind::Swipe | Kind::Edge, Dir::Right) => 2.0,
        (Kind::Swipe | Kind::Edge, Dir::Up) => 3.0,
        (Kind::Swipe | Kind::Edge, Dir::Down) => 4.0,
        _ => 0.0,
    }
}

/// Runs a Hyprland dispatcher over its socket, like `hyprctl dispatch <text>`.
fn dispatch(text: String) {
    let Some(dir) = crate::hypr::socket_dir() else {
        eprintln!("gesture: dispatch \"{text}\" needs Hyprland");
        return;
    };
    std::thread::spawn(move || {
        match crate::hypr::request(&dir.join(".socket.sock"), &format!("dispatch {text}")) {
            Ok(r) if r.trim() == "ok" => {}
            Ok(r) => eprintln!("gesture: dispatch {text}: {}", r.trim()),
            Err(e) => eprintln!("gesture: dispatch {text}: {e}"),
        }
    });
}
