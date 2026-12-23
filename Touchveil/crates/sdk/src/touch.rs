//! The touch side: a Unix socket that Touchveil connects to (`touchveil.input`), the
//! lines of touch protocol version 3, and the queue of events for the program.
//!
//! Version 3 uses the connection both ways: the program's buttons go to Touchveil as
//! `button` lines (sent again on every new connection), presses come back.

use crate::{Button, Event};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Events kept for the program at most; older ones go first when it does not read.
const MAX_EVENTS: usize = 4096;

/// How often the socket thread looks whether it should stop.
const STOP_POLL: Duration = Duration::from_millis(100);

/// Most buttons a surface can have.
pub const MAX_BUTTONS: usize = 64;

/// Longest button label in characters (longer ones are cut).
pub const MAX_LABEL: usize = 64;

/// How long writing a button line may take before the connection counts as stuck.
const WRITE_TIMEOUT: Duration = Duration::from_millis(500);

/// Parses one line of touch protocol version 3 (or older).
pub fn parse_line(line: &str) -> Option<Event> {
    let mut w = line.split_whitespace();
    let word = w.next()?;
    if word == "button" {
        let id = w.next()?.parse::<u32>().ok()?;
        return match (w.next()?, w.next()) {
            ("down", None) => Some(Event::ButtonDown { id }),
            ("up", None) => Some(Event::ButtonUp { id }),
            ("cancel", None) => Some(Event::ButtonCancel { id }),
            ("toggle", Some(v @ ("0" | "1"))) => Some(Event::ButtonToggle { id, on: v == "1" }),
            _ => None,
        };
    }
    let mut num = || w.next()?.parse::<f32>().ok().filter(|v| v.is_finite());
    let ev = match word {
        "hello" => {
            let _version = num()?;
            Event::Hello {
                width: num()? as u32,
                height: num()? as u32,
            }
        }
        "shown" => Event::Shown,
        "hidden" => Event::Hidden,
        "down" | "move" => {
            let id = num()? as u32;
            let (x, y) = (num()?, num()?);
            if word == "down" {
                Event::Down { id, x, y }
            } else {
                Event::Move { id, x, y }
            }
        }
        "up" => Event::Up { id: num()? as u32 },
        "cancel" => Event::Cancel { id: num()? as u32 },
        _ => return None,
    };
    Some(ev)
}

/// The protocol version in a `hello` line (the event itself does not carry it).
pub fn hello_version(line: &str) -> Option<u32> {
    let mut w = line.split_whitespace();
    (w.next()? == "hello").then_some(())?;
    w.next()?.parse::<u32>().ok().filter(|v| *v > 0)
}

/// What the socket thread and the program share.
#[derive(Default)]
pub struct Queue {
    events: Mutex<VecDeque<Event>>,
    ready: Condvar,
    /// The picture is shown on the touchscreen (between `shown` and `hidden`).
    pub shown: AtomicBool,
    /// Size of the picture on the touchscreen (from `hello`), packed as w << 16 | h.
    pub size: AtomicU32,
    /// Touchveil is connected to the socket now.
    pub connected: AtomicBool,
    /// Touch protocol version Touchveil speaks on this connection (from `hello`), 0
    /// before the first `hello` and when not connected.
    pub version: AtomicU32,
    /// The program's buttons, sent to Touchveil on every connection.
    buttons: Mutex<BTreeMap<u32, Button>>,
    /// Write side of the current connection.
    conn: Mutex<Option<UnixStream>>,
}

/// The line that tells Touchveil about button `id`.
pub fn button_line(id: u32, b: &Button) -> String {
    let [x, y, w, h] = b.rect.map(|v| if v.is_finite() { v } else { 0.0 });
    let flags = u32::from(b.toggle) | (u32::from(b.on) << 1);
    let label: String = b
        .label
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(MAX_LABEL)
        .collect();
    format!("button {id} {x:.5} {y:.5} {w:.5} {h:.5} {flags} {label}\n")
}

impl Queue {
    pub fn push(&self, ev: Event) {
        match ev {
            Event::Shown => self.shown.store(true, Ordering::Relaxed),
            Event::Hidden => self.shown.store(false, Ordering::Relaxed),
            Event::Hello { width, height } => self.size.store(
                (width.min(0xffff) << 16) | height.min(0xffff),
                Ordering::Relaxed,
            ),
            Event::ButtonToggle { id, on } => {
                if let Some(b) = self.buttons.lock().unwrap().get_mut(&id) {
                    b.on = on;
                }
            }
            _ => {}
        }
        let mut q = self.events.lock().unwrap();
        if q.len() >= MAX_EVENTS {
            q.pop_front();
        }
        q.push_back(ev);
        self.ready.notify_all();
    }

    pub fn pop(&self) -> Option<Event> {
        self.events.lock().unwrap().pop_front()
    }

    /// Waits for an event, at most `timeout` (`None`: as long as it takes).
    pub fn wait(&self, timeout: Option<Duration>) -> Option<Event> {
        let deadline = timeout.map(|t| Instant::now() + t);
        let mut q = self.events.lock().unwrap();
        loop {
            if let Some(ev) = q.pop_front() {
                return Some(ev);
            }
            q = match deadline {
                None => self.ready.wait(q).unwrap(),
                Some(d) => {
                    let left = d.checked_duration_since(Instant::now())?;
                    self.ready.wait_timeout(q, left).unwrap().0
                }
            };
        }
    }

    pub fn size(&self) -> Option<(u32, u32)> {
        let s = self.size.load(Ordering::Relaxed);
        (s != 0).then_some((s >> 16, s & 0xffff))
    }

    /// Adds or changes button `id`. `false` if there are too many already.
    pub fn set_button(&self, id: u32, b: Button) -> bool {
        let line = {
            let mut all = self.buttons.lock().unwrap();
            if !all.contains_key(&id) && all.len() >= MAX_BUTTONS {
                return false;
            }
            let line = button_line(id, &b);
            all.insert(id, b);
            line
        };
        self.send(&line);
        true
    }

    /// Turns toggle button `id` on or off. `false` if there is no such button.
    pub fn set_button_on(&self, id: u32, on: bool) -> bool {
        let line = {
            let mut all = self.buttons.lock().unwrap();
            let Some(b) = all.get_mut(&id) else {
                return false;
            };
            b.on = on;
            format!("button-on {id} {}\n", u8::from(on))
        };
        self.send(&line);
        true
    }

    /// Removes button `id`. `false` if there was none.
    pub fn remove_button(&self, id: u32) -> bool {
        if self.buttons.lock().unwrap().remove(&id).is_none() {
            return false;
        }
        self.send(&format!("unbutton {id}\n"));
        true
    }

    /// Writes a line to Touchveil if it is connected (dropping a stuck connection: the
    /// next one gets all buttons anyway).
    fn send(&self, line: &str) {
        let mut conn = self.conn.lock().unwrap();
        if let Some(c) = conn.as_mut() {
            if c.write_all(line.as_bytes()).is_err() {
                let _ = c.shutdown(std::net::Shutdown::Both);
                *conn = None;
            }
        }
    }

    /// A new connection: it gets every button.
    fn connected(&self, conn: Option<UnixStream>) {
        let mut slot = self.conn.lock().unwrap();
        self.connected.store(conn.is_some(), Ordering::Relaxed);
        self.version.store(0, Ordering::Relaxed);
        *slot = conn;
        let Some(c) = slot.as_mut() else {
            return;
        };
        let _ = c.set_write_timeout(Some(WRITE_TIMEOUT));
        let lines: String = self
            .buttons
            .lock()
            .unwrap()
            .iter()
            .map(|(id, b)| button_line(*id, b))
            .collect();
        if !lines.is_empty() && c.write_all(lines.as_bytes()).is_err() {
            *slot = None;
        }
    }
}

/// A free socket path in `$XDG_RUNTIME_DIR` (only this user can reach it).
pub fn socket_path() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    dir.join(format!("touchveil-app-{}-{n}.sock", std::process::id()))
}

/// Listens on `path` in a thread of its own until `stop` is set; one connection at a time
/// (Touchveil makes only one).
pub fn listen(path: &Path, queue: Arc<Queue>, stop: Arc<AtomicBool>) -> std::io::Result<()> {
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    // Only this user (the directory is private anyway, /tmp is not).
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    listener.set_nonblocking(true)?;
    std::thread::Builder::new()
        .name("touchveil-touch".into())
        .spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((conn, _)) => serve(conn, &queue, &stop),
                    Err(e) if e.kind() == ErrorKind::WouldBlock => std::thread::sleep(STOP_POLL),
                    Err(_) => std::thread::sleep(STOP_POLL),
                }
            }
        })?;
    Ok(())
}

/// Reads one connection's lines. When it ends, fingers still down are cancelled and the
/// picture counts as hidden.
fn serve(conn: UnixStream, queue: &Queue, stop: &AtomicBool) {
    let _ = conn.set_nonblocking(false);
    let _ = conn.set_read_timeout(Some(STOP_POLL));
    queue.connected(conn.try_clone().ok());
    let mut down = BTreeSet::new();
    let mut reader = BufReader::new(conn);
    let mut line = String::new();
    while !stop.load(Ordering::Relaxed) {
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                if !line.ends_with('\n') {
                    continue; // the rest of the line follows
                }
                if let Some(ev) = parse_line(&line) {
                    if let Some(v) = hello_version(&line) {
                        queue.version.store(v, Ordering::Relaxed);
                    }
                    match ev {
                        Event::Down { id, .. } => {
                            down.insert(id);
                        }
                        Event::Up { id } | Event::Cancel { id } => {
                            down.remove(&id);
                        }
                        _ => {}
                    }
                    queue.push(ev);
                }
                line.clear();
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
            Err(_) => break,
        }
    }
    queue.connected(None);
    for id in down {
        queue.push(Event::Cancel { id });
    }
    if queue.shown.load(Ordering::Relaxed) {
        queue.push(Event::Hidden);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines() {
        assert_eq!(
            parse_line("hello 2 1280 720\n"),
            Some(Event::Hello {
                width: 1280,
                height: 720
            })
        );
        assert_eq!(
            parse_line("down 3 0.25000 0.50000"),
            Some(Event::Down {
                id: 3,
                x: 0.25,
                y: 0.5
            })
        );
        assert_eq!(
            parse_line("move 3 1 0"),
            Some(Event::Move {
                id: 3,
                x: 1.0,
                y: 0.0
            })
        );
        assert_eq!(parse_line("up 3"), Some(Event::Up { id: 3 }));
        assert_eq!(parse_line("cancel 4"), Some(Event::Cancel { id: 4 }));
        assert_eq!(parse_line("shown"), Some(Event::Shown));
        assert_eq!(parse_line("hidden"), Some(Event::Hidden));
        assert_eq!(
            parse_line("button 7 down"),
            Some(Event::ButtonDown { id: 7 })
        );
        assert_eq!(parse_line("button 7 up"), Some(Event::ButtonUp { id: 7 }));
        assert_eq!(
            parse_line("button 7 cancel"),
            Some(Event::ButtonCancel { id: 7 })
        );
        assert_eq!(
            parse_line("button 7 toggle 1"),
            Some(Event::ButtonToggle { id: 7, on: true })
        );
        assert_eq!(parse_line("button 7 toggle 2"), None);
        assert_eq!(parse_line("button x down"), None);
        assert_eq!(parse_line("down 3 0.5"), None);
        assert_eq!(parse_line("down 3 NaN 0.5"), None);
        assert_eq!(parse_line("wave 1"), None);
        assert_eq!(parse_line(""), None);
    }

    #[test]
    fn a_dropped_connection_cancels_and_hides() {
        let path = socket_path();
        let queue = Arc::new(Queue::default());
        let stop = Arc::new(AtomicBool::new(false));
        listen(&path, queue.clone(), stop.clone()).unwrap();
        {
            use std::io::Write;
            let mut c = UnixStream::connect(&path).unwrap();
            c.write_all(b"hello 2 640 360\nshown\ndown 1 0.1 0.2\ndown 2 0.3 0.4\nup 1\n")
                .unwrap();
        }
        let mut got = Vec::new();
        while let Some(ev) = queue.wait(Some(Duration::from_secs(2))) {
            got.push(ev);
            if ev == Event::Hidden {
                break;
            }
        }
        assert_eq!(
            got,
            [
                Event::Hello {
                    width: 640,
                    height: 360
                },
                Event::Shown,
                Event::Down {
                    id: 1,
                    x: 0.1,
                    y: 0.2
                },
                Event::Down {
                    id: 2,
                    x: 0.3,
                    y: 0.4
                },
                Event::Up { id: 1 },
                Event::Cancel { id: 2 },
                Event::Hidden,
            ]
        );
        assert_eq!(queue.size(), Some((640, 360)));
        assert!(!queue.shown.load(Ordering::Relaxed));
        stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn connection_and_version() {
        assert_eq!(hello_version("hello 3 640 360\n"), Some(3));
        assert_eq!(hello_version("hello 0 640 360"), None);
        assert_eq!(hello_version("down 3 0.5 0.5"), None);
        let path = socket_path();
        let queue = Arc::new(Queue::default());
        let stop = Arc::new(AtomicBool::new(false));
        listen(&path, queue.clone(), stop.clone()).unwrap();
        assert!(!queue.connected.load(Ordering::Relaxed));
        let mut c = UnixStream::connect(&path).unwrap();
        c.write_all(b"hello 3 640 360\n").unwrap();
        assert!(matches!(
            queue.wait(Some(Duration::from_secs(2))),
            Some(Event::Hello { .. })
        ));
        assert!(queue.connected.load(Ordering::Relaxed));
        assert_eq!(queue.version.load(Ordering::Relaxed), 3);
        drop(c);
        let deadline = Instant::now() + Duration::from_secs(2);
        while queue.connected.load(Ordering::Relaxed) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!queue.connected.load(Ordering::Relaxed));
        assert_eq!(queue.version.load(Ordering::Relaxed), 0);
        stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn button_lines() {
        let b = Button::new("Jump\nhigh", [0.5, 0.25, 0.125, 0.1]);
        assert_eq!(
            button_line(3, &b),
            "button 3 0.50000 0.25000 0.12500 0.10000 0 Jump high\n"
        );
        let t = Button::toggle("Eraser", [0.0, 0.0, 0.2, 0.2], true);
        assert_eq!(
            button_line(4, &t),
            "button 4 0.00000 0.00000 0.20000 0.20000 3 Eraser\n"
        );
    }

    #[test]
    fn every_connection_gets_the_buttons() {
        let path = socket_path();
        let queue = Arc::new(Queue::default());
        let stop = Arc::new(AtomicBool::new(false));
        listen(&path, queue.clone(), stop.clone()).unwrap();
        assert!(queue.set_button(1, Button::new("A", [0.0, 0.0, 0.5, 0.5])));
        assert!(queue.set_button(2, Button::toggle("B", [0.5, 0.5, 0.5, 0.5], false)));
        let read = |c: &UnixStream, n: usize| {
            let mut r = BufReader::new(c.try_clone().unwrap());
            (0..n)
                .map(|_| {
                    let mut l = String::new();
                    r.read_line(&mut l).unwrap();
                    l
                })
                .collect::<Vec<_>>()
        };
        for round in 0..2 {
            let mut c = UnixStream::connect(&path).unwrap();
            c.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let got = read(&c, 2);
            assert!(got[0].starts_with("button 1 "), "{round}: {got:?}");
            let flags = if round == 0 { " 1 B" } else { " 3 B" };
            assert!(got[1].contains(flags), "{round}: {got:?}");
            if round == 0 {
                // Touchveil switches the toggle on; the next connection hears it so.
                c.write_all(b"button 2 toggle 1\n").unwrap();
                let ev = queue.wait(Some(Duration::from_secs(2)));
                assert_eq!(ev, Some(Event::ButtonToggle { id: 2, on: true }));
                // Changes while connected go out right away.
                assert!(queue.remove_button(1));
                assert_eq!(read(&c, 1), ["unbutton 1\n"]);
                assert!(queue.set_button(1, Button::new("A", [0.0, 0.0, 0.5, 0.5])));
                assert!(read(&c, 1)[0].starts_with("button 1 "));
            }
        }
        assert!(!queue.remove_button(9));
        stop.store(true, Ordering::Relaxed);
        let _ = std::fs::remove_file(path);
    }
}
