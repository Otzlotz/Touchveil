//! Screenshots for the scratchpad: which monitor, taking the picture, and the overlay's
//! control socket through which `touchveil-overlay --screenshot` (a hotkey, e.g. a
//! Hyprland bind) asks the running overlay for one.
//!
//! The control socket sits next to the daemon's (`touchveil.overlay.sock`) and takes one
//! line per connection: `screenshot` or `screenshot MONITOR`. The answer is `ok` or
//! `error: ...`.

use crate::app::Msg;
use layer_shika::calloop::channel::Sender;
use serde::Deserialize;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The control socket for the daemon socket `sock`.
pub fn control_path(sock: &Path) -> PathBuf {
    sock.with_extension("overlay.sock")
}

/// A request on the control socket.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// A screenshot of this monitor, or of the one in `[scratchpad] screenshot_output`.
    Screenshot(Option<String>),
}

impl Command {
    pub fn parse(line: &str) -> Result<Self, String> {
        let mut words = line.split_whitespace();
        match words.next() {
            Some("screenshot") => {
                let output = words.next().map(String::from);
                match words.next() {
                    None => Ok(Command::Screenshot(output)),
                    Some(_) => Err("screenshot takes at most one monitor".into()),
                }
            }
            Some(w) => Err(format!("unknown command \"{w}\"")),
            None => Err("empty command".into()),
        }
    }

    pub fn line(&self) -> String {
        match self {
            Command::Screenshot(None) => "screenshot".into(),
            Command::Screenshot(Some(o)) => format!("screenshot {o}"),
        }
    }
}

/// Listens on the control socket in its own thread. The overlay holds the instance lock,
/// so a socket file left there belongs to a dead overlay and is replaced.
pub fn listen(path: PathBuf, tx: Sender<Msg>) {
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!(
                "Control socket {}: {e} (touchveil-overlay --screenshot will not work)",
                path.display()
            );
            return;
        }
    };
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
            let mut line = String::new();
            let mut reader = BufReader::new(&stream);
            if reader.read_line(&mut line).is_err() {
                continue;
            }
            let answer = match Command::parse(line.trim()) {
                Ok(Command::Screenshot(output)) => {
                    if tx.send(Msg::Screenshot(output)).is_err() {
                        return;
                    }
                    "ok".to_string()
                }
                Err(e) => format!("error: {e}"),
            };
            let _ = (&stream).write_all(format!("{answer}\n").as_bytes());
        }
    });
}

/// Sends `cmd` to the running overlay (the `--screenshot` command line).
pub fn send(path: &Path, cmd: &Command) -> Result<(), String> {
    let mut stream = UnixStream::connect(path)
        .map_err(|e| format!("touchveil-overlay is not running ({}: {e})", path.display()))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    stream
        .write_all(format!("{}\n", cmd.line()).as_bytes())
        .map_err(|e| e.to_string())?;
    let mut answer = String::new();
    BufReader::new(&stream)
        .read_line(&mut answer)
        .map_err(|e| e.to_string())?;
    match answer.trim() {
        "ok" => Ok(()),
        a => Err(a.strip_prefix("error: ").unwrap_or(a).to_string()),
    }
}

#[derive(Deserialize)]
struct Monitor {
    name: String,
    #[serde(default)]
    focused: bool,
}

/// The focused monitor: Hyprland's, else Sway's.
pub fn focused_output() -> Result<String, String> {
    if let Some(sock) = crate::hypr::socket_dir().map(|d| d.join(".socket.sock")) {
        if let Ok(json) = crate::hypr::request(&sock, "j/monitors") {
            return focused_in(&json).ok_or_else(|| "Hyprland names no focused monitor.".into());
        }
    }
    let out = std::process::Command::new("swaymsg")
        .args(["-t", "get_outputs", "-r"])
        .output()
        .map_err(|_| "Cannot find the focused monitor (no Hyprland or Sway).".to_string())?;
    focused_in(&String::from_utf8_lossy(&out.stdout))
        .ok_or_else(|| "The compositor names no focused monitor.".into())
}

fn focused_in(json: &str) -> Option<String> {
    let monitors: Vec<Monitor> = serde_json::from_str(json).ok()?;
    monitors.into_iter().find(|m| m.focused).map(|m| m.name)
}

/// Takes the screenshot of `output` as PNG; also writes it to `keep` (a folder) if given.
pub fn take(
    output: &str,
    cursor: bool,
    transform: crate::upright::Mode,
    keep: Option<PathBuf>,
) -> Result<Vec<u8>, String> {
    let img = crate::mirror::capture_once(output, cursor, transform)?;
    let mut png = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .map_err(|e| format!("PNG: {e}"))?;
    if let Some(dir) = keep {
        let (stem, _) = crate::scratchpad::store::timestamp();
        let stem = format!("screenshot-{stem}");
        let stem = crate::scratchpad::store::free_stem(&dir, &stem, &["png"]);
        let path = dir.join(format!("{stem}.png"));
        let res = std::fs::create_dir_all(&dir).and_then(|_| std::fs::write(&path, &png));
        if let Err(e) = res {
            eprintln!("Screenshot: {}: {e}", path.display());
        }
    }
    Ok(png)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_and_focus() {
        assert_eq!(Command::parse("screenshot"), Ok(Command::Screenshot(None)));
        assert_eq!(
            Command::parse(" screenshot DP-1 "),
            Ok(Command::Screenshot(Some("DP-1".into())))
        );
        assert!(Command::parse("screenshot a b").is_err());
        assert!(Command::parse("rm -rf").is_err());
        assert!(Command::parse("").is_err());
        let c = Command::Screenshot(Some("HDMI-A-1".into()));
        assert_eq!(Command::parse(&c.line()), Ok(c));
        assert_eq!(
            control_path(Path::new("/run/user/1/touchveil.sock")),
            PathBuf::from("/run/user/1/touchveil.overlay.sock")
        );
        let json = r#"[{"name":"eDP-1","focused":false},{"name":"DP-2","focused":true}]"#;
        assert_eq!(focused_in(json).as_deref(), Some("DP-2"));
        assert_eq!(focused_in("[]"), None);
    }
}
