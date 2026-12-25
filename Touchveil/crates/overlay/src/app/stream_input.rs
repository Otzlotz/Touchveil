//! Touches on a fullscreen stream, passed back to the program that sends it.
//!
//! A program that wants touches names a Unix socket in the stream property
//! `touchveil.input` (`unix:/path/to/socket`) and listens on it. The overlay connects
//! when the first finger goes to the program and writes one line per event:
//!
//! ```text
//! down <id> <x> <y>
//! move <id> <x> <y>
//! up <id>
//! ```
//!
//! `x` and `y` are relative to the stream's picture (0..1 from the top left corner),
//! whatever the zoom; `id` tells fingers apart while they are down. When the connection
//! drops (also when the program reads too slowly), all fingers count as lifted.
//!
//! Like in the mirror: a single finger on the picture goes to the program once no second
//! finger followed within [`WAIT`]; two fingers zoom and move the picture. Once a finger
//! is with the program, further fingers go there too.
//!
//! A touch app (`touchveil.mode = app`, see `touch_apps.rs`) gets every finger on its
//! picture right away: no waiting, no zoom.
//!
//! Protocol version 2 (the stream property `touchveil.input.version = 2`) adds:
//!
//! ```text
//! hello 2 <width> <height>   the picture's size on the touchscreen in pixels: first
//!                            line of a connection (or once the first frame is shown),
//!                            again whenever it changes
//! cancel <id>                the finger was taken back (a gesture of Touchveil, the
//!                            view closed): forget it, it did not end as a release
//! shown                      the stream is shown fullscreen now
//! hidden                     it is not any more (the connection closes after this): time
//!                            to pause
//! ```
//!
//! A version 2 program is connected to as soon as its stream is shown, so that it hears
//! `shown` before the first finger.
//!
//! Protocol version 3 (`touchveil.input.version = 3`) uses the connection both ways: the
//! program puts buttons over its picture (`stream_overlay.rs`), and hears presses:
//!
//! ```text
//! program -> Touchveil:
//! button <id> <x> <y> <w> <h> <flags> <label>   adds or changes button id (> 0): x, y,
//!                                               w, h 0..1 on the picture; flags 1:
//!                                               toggle, 2: on
//! button-on <id> <0|1>                          switches a toggle
//! unbutton <id>                                 takes a button away
//! Touchveil -> program:
//! button <id> down | up | cancel                a finger on a plain button: up is a
//!                                               press, cancel none (slid off, taken)
//! button <id> toggle <0|1>                      a tap switched a toggle
//! ```
//!
//! Buttons belong to a connection: the program sends them again on every new one
//! (`hello` comes as `hello 3 …`).

use super::{Msg, Overlay, Target};
use layer_shika::calloop::channel::Sender;
use layer_shika::slint::ComponentHandle;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

/// How long a first finger waits for a second one (which makes it a pinch).
const WAIT: Duration = Duration::from_millis(60);

/// Do not try to connect more often than this after a failure.
const RETRY: Duration = Duration::from_secs(1);

/// Longest line a program may send (longer ones end its connection).
const MAX_LINE: u64 = 1024;

/// A connection to a program. Dropping it shuts it down, so that the thread reading it
/// (version 3) ends too.
pub(super) struct Sock(UnixStream);

impl std::ops::Deref for Sock {
    type Target = UnixStream;
    fn deref(&self) -> &UnixStream {
        &self.0
    }
}

impl std::ops::DerefMut for Sock {
    fn deref_mut(&mut self) -> &mut UnixStream {
        &mut self.0
    }
}

impl Drop for Sock {
    fn drop(&mut self) {
        let _ = self.0.shutdown(std::net::Shutdown::Both);
    }
}

/// Reads a version 3 program's lines in a thread of its own (the socket is non-blocking,
/// so it waits with poll) and passes them to the event loop; `None` when it ends.
fn read_lines(sock: UnixStream, serial: u64, tx: Sender<Msg>) {
    let spawned = std::thread::Builder::new()
        .name("touchveil-app-lines".into())
        .spawn(move || {
            let fd = sock.as_raw_fd();
            let mut reader = BufReader::new(sock);
            let mut line = Vec::new();
            loop {
                let mut p = libc::pollfd {
                    fd,
                    events: libc::POLLIN,
                    revents: 0,
                };
                // Only wait when nothing is left from the last read: poll does not see lines
                // that are in `reader` already.
                // SAFETY: one valid pollfd; the socket lives as long as `reader`.
                if reader.buffer().is_empty() && unsafe { libc::poll(&mut p, 1, 1000) } < 0 {
                    if std::io::Error::last_os_error().kind() == ErrorKind::Interrupted {
                        continue;
                    }
                    break;
                }
                match (&mut reader)
                    .take(MAX_LINE + 1 - line.len() as u64)
                    .read_until(b'\n', &mut line)
                {
                    Ok(0) => break,
                    Ok(_) if line.ends_with(b"\n") => {
                        let text = String::from_utf8_lossy(&line).into_owned();
                        line.clear();
                        let msg = Msg::StreamApp {
                            serial,
                            line: Some(text),
                        };
                        if tx.send(msg).is_err() {
                            return;
                        }
                    }
                    Ok(_) if line.len() as u64 > MAX_LINE => break,
                    Ok(_) => {}
                    Err(e)
                        if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
                    Err(_) => break,
                }
            }
            let _ = tx.send(Msg::StreamApp { serial, line: None });
        });
    if let Err(e) = spawned {
        eprintln!("Stream touches: no thread for the program's lines: {e}");
    }
}

#[derive(Default)]
pub(super) struct StInput {
    /// First finger, waiting whether a second one follows.
    pending: Option<Pending>,
    /// Counts the waits, so that an old timer does nothing.
    seq: u64,
    /// Fingers with the program: slot -> last position sent.
    fingers: BTreeMap<u32, (f32, f32)>,
    conn: Option<(String, Sock)>,
    /// Number of the current connection (lines of older ones are ignored).
    serial: u64,
    /// No new connection before this (after a failure).
    retry_at: Option<Instant>,
    /// Socket of the version 2 program that was told `shown` (until `hidden`).
    shown: Option<String>,
    /// Picture size last sent with `hello`.
    hello: Option<(u32, u32)>,
}

struct Pending {
    slot: u32,
    seq: u64,
    /// Where it came down, relative to the picture.
    at: (f32, f32),
}

impl Overlay {
    /// Socket of the fullscreen stream, if it takes touches.
    fn st_input_path(&self) -> Option<String> {
        let id = self.st.live?;
        self.st.source(id)?.input.clone()
    }

    /// Protocol version of the fullscreen stream's program.
    fn st_input_version(&self) -> u8 {
        self.st
            .live
            .and_then(|id| self.st.source(id))
            .map_or(1, |s| s.input_version)
    }

    /// Size of the picture on the touchscreen in pixels (`None` before the first frame).
    fn st_input_size(&self) -> Option<(u32, u32)> {
        let p = self.viewport.placement()?;
        let k = self.ui.window().scale_factor();
        let [_, _, w, h] = p.screen;
        Some(((w * k).round() as u32, (h * k).round() as u32))
    }

    /// Window point -> point on the stream's picture (0..1 inside it).
    fn st_input_point(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        let (sx, sy) = self.viewport.to_source(x, y)?;
        let (w, h) = self.viewport.source();
        (w > 0.0 && h > 0.0).then_some((sx / w, sy / h))
    }

    /// A finger came down on the stream's picture. Returns whether it goes to the
    /// program right away (more fingers for it); otherwise it stays with the picture,
    /// maybe waiting to become the program's.
    pub(super) fn st_input_down(&mut self, slot: u32, x: f32, y: f32) -> bool {
        if self.st_input_path().is_none() {
            return false;
        }
        let Some(p) = self.st_input_point(x, y) else {
            return false;
        };
        let inside = (0.0..=1.0).contains(&p.0) && (0.0..=1.0).contains(&p.1);
        if self.st_app_shown() {
            // A touch app: every finger on the picture is the program's, right away.
            if inside {
                self.st_input_send(slot, p, "down");
            }
            return inside;
        }
        if !self.st.input.fingers.is_empty() {
            if !inside {
                return false;
            }
            self.st_input_send(slot, p, "down");
            return true;
        }
        if self.st.input.pending.take().is_some() {
            return false; // a second finger: pinch
        }
        let busy = self.touches.values().any(|t| t.target == Target::Mirror)
            || self.pinch.is_some()
            || self.swipe.is_some();
        if !inside || busy {
            return false;
        }
        let i = &mut self.st.input;
        i.seq += 1;
        let seq = i.seq;
        i.pending = Some(Pending { slot, seq, at: p });
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            std::thread::sleep(WAIT);
            let _ = tx.send(Msg::StreamTouchWait(seq));
        });
        false
    }

    /// The wait of a first finger is over: no second one came, it goes to the program.
    pub(super) fn st_input_waited(&mut self, seq: u64) {
        if self.st.input.pending.as_ref().is_some_and(|p| p.seq == seq) {
            self.st_input_commit();
        }
    }

    /// The waiting finger goes to the program: down where it came down, then where it is.
    fn st_input_commit(&mut self) {
        let Some(p) = self.st.input.pending.take() else {
            return;
        };
        let Some(t) = self.touches.get_mut(&p.slot) else {
            return;
        };
        if t.target != Target::Mirror {
            return;
        }
        t.target = Target::StApp;
        let (x, y) = (t.x, t.y);
        self.pinch = None;
        self.st_input_send(p.slot, p.at, "down");
        self.st_input_move(p.slot, x, y);
    }

    pub(super) fn st_input_move(&mut self, slot: u32, x: f32, y: f32) {
        let Some(p) = self.st_input_point(x, y) else {
            return;
        };
        let p = (p.0.clamp(0.0, 1.0), p.1.clamp(0.0, 1.0));
        if self.st.input.fingers.get(&slot) != Some(&p) {
            self.st_input_send(slot, p, "move");
        }
    }

    /// A finger is about to lift: if it was still waiting, it was a tap for the program.
    pub(super) fn st_input_lifting(&mut self, slot: u32) {
        if self
            .st
            .input
            .pending
            .as_ref()
            .is_some_and(|p| p.slot == slot)
        {
            self.st_input_commit();
        }
    }

    pub(super) fn st_input_up(&mut self, slot: u32) {
        if self.st.input.fingers.contains_key(&slot) {
            self.st_input_send(slot, (0.0, 0.0), "up");
        }
    }

    /// Takes all of the program's fingers back and forgets a waiting one (the stream goes
    /// away, the view closes, all touches are gone, a gesture of Touchveil): `cancel`
    /// for version 2 programs, `up` for the others.
    pub(super) fn st_input_end(&mut self) {
        self.st.input.pending = None;
        let slots: Vec<u32> = self.st.input.fingers.keys().copied().collect();
        let what = if self.st_input_version() >= 2 {
            "cancel"
        } else {
            "up"
        };
        for slot in slots {
            self.st_input_send(slot, (0.0, 0.0), what);
        }
        self.st.input.fingers.clear();
        for t in self.touches.values_mut() {
            if t.target == Target::StApp {
                t.target = Target::None;
            }
        }
    }

    /// Tells a version 2 program whether its stream is shown fullscreen: connects and
    /// says `shown` when it is, `hidden` (and disconnects) when it no longer is. Called
    /// whenever the fullscreen stream may have changed.
    pub(super) fn st_input_sync_shown(&mut self) {
        let now = self
            .st_input_path()
            .filter(|_| self.open && self.mirror_on && self.st_input_version() >= 2);
        if self.st.input.shown == now {
            return;
        }
        if let Some(old) = self.st.input.shown.take() {
            if self.st.input.conn.as_ref().is_some_and(|(p, _)| *p == old) {
                self.st_input_write("hidden\n");
                self.tapp_left(&old);
                self.st.input.conn = None;
            }
        }
        if let Some(path) = now {
            self.st.input.retry_at = None;
            let was = self.st.input.conn.as_ref().is_some_and(|(p, _)| *p == path);
            self.st.input.shown = Some(path.clone());
            self.tapp_entered();
            // A new connection says `shown` itself.
            if self.st_input_connect(&path) && was {
                self.st_input_write("shown\n");
            }
        }
        // Widgets and buttons over a touch app follow what is shown.
        self.sov_update();
    }

    /// The picture may have changed size: a version 2 program hears the new one.
    pub(super) fn st_input_size_changed(&mut self) {
        self.sov_picture_moved();
        if self.st.input.conn.is_some()
            && self.st_input_version() >= 2
            && self.st_input_size().is_some()
            && self.st_input_size() != self.st.input.hello
        {
            self.st_input_hello();
        }
    }

    fn st_input_hello(&mut self) {
        self.st.input.hello = self.st_input_size();
        let (w, h) = self.st.input.hello.unwrap_or((0, 0));
        let v = self.st_input_version().min(3);
        self.st_input_write(&format!("hello {v} {w} {h}\n"));
    }

    /// Connects to `path` unless already connected there (at most once a second after a
    /// failure). A new version 2 connection starts with `hello`, and `shown` if it is.
    fn st_input_connect(&mut self, path: &str) -> bool {
        let lines = self.st_input_version() >= 3;
        let tx = self.tx.clone();
        let i = &mut self.st.input;
        if i.conn.as_ref().is_some_and(|(p, _)| p != path) {
            i.conn = None;
        }
        if i.conn.is_some() {
            return true;
        }
        if i.retry_at.is_some_and(|t| Instant::now() < t) {
            return false;
        }
        match UnixStream::connect(path).and_then(|s| {
            s.set_nonblocking(true)?;
            Ok(s)
        }) {
            Ok(s) => {
                i.serial += 1;
                // Version 3 programs send lines too.
                let reader = lines.then(|| s.try_clone()).transpose();
                match reader {
                    Ok(Some(r)) => read_lines(r, i.serial, tx),
                    Ok(None) => {}
                    Err(e) => eprintln!("Stream touches to {path}: {e}"),
                }
                i.conn = Some((path.to_string(), Sock(s)));
            }
            Err(e) => {
                eprintln!("Stream touches to {path}: {e}");
                i.retry_at = Some(Instant::now() + RETRY);
                return false;
            }
        }
        if self.st_input_version() >= 2 {
            // The size follows with the first frame if it is not known yet.
            self.st.input.hello = None;
            if self.st_input_size().is_some() {
                self.st_input_hello();
            }
            // Connected late (the program listened only after the stream was shown).
            if self.st.input.shown.as_deref() == Some(path) {
                self.st_input_write("shown\n");
            }
        }
        self.st.input.conn.is_some()
    }

    fn st_input_write(&mut self, line: &str) {
        let i = &mut self.st.input;
        let Some((path, s)) = i.conn.as_mut() else {
            return;
        };
        if let Err(e) = s.write_all(line.as_bytes()) {
            if e.kind() == ErrorKind::WouldBlock {
                eprintln!("Stream touches to {path}: the program does not read, dropping it");
            } else {
                eprintln!("Stream touches to {path}: {e}");
            }
            i.conn = None;
            i.retry_at = Some(Instant::now() + RETRY);
        }
    }

    fn st_input_send(&mut self, slot: u32, p: (f32, f32), what: &str) {
        let line = if what == "up" || what == "cancel" {
            self.st.input.fingers.remove(&slot);
            format!("{what} {slot}\n")
        } else {
            self.st.input.fingers.insert(slot, p);
            format!("{what} {slot} {:.5} {:.5}\n", p.0, p.1)
        };
        let Some(path) = self.st_input_path() else {
            return;
        };
        let connected = self.st.input.conn.as_ref().is_some_and(|(c, _)| *c == path);
        // A new connection starts with a finger coming down.
        if !connected && (what != "down" || !self.st_input_connect(&path)) {
            return;
        }
        self.st_input_write(&line);
    }

    /// A line from a version 3 program (or the end of its connection).
    pub(super) fn st_input_app(&mut self, serial: u64, line: Option<String>) {
        let current = self.st.input.serial == serial && self.st.input.conn.is_some();
        if !current {
            return;
        }
        match line {
            Some(l) => self.sov_app_line(&l),
            None => self.sov_app_gone(),
        }
    }

    /// Writes `lines` to the program of the fullscreen stream, if it is connected.
    pub(super) fn st_app_send(&mut self, lines: &str) {
        if self.st.input.conn.is_some() {
            self.st_input_write(lines);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use layer_shika::calloop::channel::channel;

    #[test]
    fn lines_sent_at_once_arrive_at_once() {
        let (mut app, sock) = UnixStream::pair().unwrap();
        sock.set_nonblocking(true).unwrap();
        let (tx, rx) = channel();
        read_lines(sock, 1, tx);
        let start = Instant::now();
        app.write_all(b"unbutton 1\nunbutton 2\nunbutton 3\n")
            .unwrap();
        for want in ["unbutton 1\n", "unbutton 2\n", "unbutton 3\n"] {
            match rx.recv() {
                Ok(Msg::StreamApp { line, .. }) => assert_eq!(line.as_deref(), Some(want)),
                _ => panic!("no line"),
            }
        }
        // Below one wait of the reader's poll.
        assert!(start.elapsed() < Duration::from_millis(500));
    }
}
