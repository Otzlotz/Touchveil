//! "Edit config" and "Show log" in the tray: open config.toml or the log in the user's
//! editor, whatever editor that is and however the overlay was started.
//!
//! `xdg-open` alone is not enough: it starts a terminal editor without a terminal (or in
//! the one the overlay was started from, unseen) and reports success, and an editor that
//! already runs on another workspace takes the file without coming to the front. So this
//! starts the default editor itself, a terminal one in a terminal, and looks in Hyprland's
//! window list whether something showed up. If no editor opens, the file manager shows the
//! folder with the file selected; if that fails too, a notification names the path.

use crate::apps::{self, App, Env, Launch};
use crate::exec::{self, sh};
use crate::log;
use crate::workspaces::hyprctl::{self, Window};
use std::collections::HashMap;
use std::fmt::Display;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use zbus::blocking::{connection, Connection};
use zbus::zvariant::Value;

/// How often the window list and the started program are looked at.
const POLL: Duration = Duration::from_millis(100);
/// A new window is waited for this long before a window that was already there is taken.
const NEW_WINDOW: Duration = Duration::from_millis(1500);
/// Without a window for this long, a notification says that the program is slow.
const SLOW: Duration = Duration::from_secs(5);
/// A file manager asked over D-Bus shows its window within this time.
const ASKED: Duration = Duration::from_secs(5);
/// A program without a window is not waited for any longer. If it still runs, nothing else
/// is started: its window may come later.
const NO_WINDOW: Duration = Duration::from_secs(20);
/// Without a window list: a program that still runs after this has opened.
const STILL_RUNNING: Duration = Duration::from_secs(3);
/// For `xdg-mime` and D-Bus calls (which may start a file manager first).
const ANSWER: Duration = Duration::from_secs(5);

/// A second click this soon is a double click and needs no answer.
const DOUBLE_CLICK: Duration = Duration::from_secs(1);

/// Since when an editor is starting, and with which file. One at a time: a second click
/// does not start another.
static OPENING: Mutex<Option<(Instant, PathBuf)>> = Mutex::new(None);

/// Ends [`OPENING`], also if the thread panics.
struct Opening;

impl Opening {
    /// `Err`: one is starting already, for this long and with this file.
    fn begin(path: &Path) -> Result<Self, (Duration, PathBuf)> {
        let mut since = OPENING.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((t, path)) = &*since {
            return Err((t.elapsed(), path.clone()));
        }
        *since = Some((Instant::now(), path.to_path_buf()));
        Ok(Self)
    }
}

impl Drop for Opening {
    fn drop(&mut self) {
        *OPENING.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

/// How starting a program went.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Started {
    /// Its window is there.
    Shown,
    /// It still runs, but there is no window yet.
    Running,
    /// It ended without a window, or did not start.
    Failed,
}

/// What the started program is doing while its window is missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Starter {
    Running,
    /// Runs for longer than [`SLOW`].
    Slow,
    /// Ended well: it handed over to a running program.
    Ended,
}

/// What is opened.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum What {
    Config,
    Log,
}

impl What {
    /// The tray's entry, in front of messages.
    fn entry(self) -> &'static str {
        match self {
            What::Config => "Edit config",
            What::Log => "Show log",
        }
    }

    /// Many editors only register for plain text.
    fn mimes(self) -> [&'static str; 2] {
        match self {
            What::Config => ["application/toml", "text/plain"],
            What::Log => ["text/x-log", "text/plain"],
        }
    }
}

/// What `[apps]` says about starting programs.
pub struct Settings {
    pub terminal: String,
    pub prefix: String,
}

/// Opens `path` in its own thread; `done` gets an error if not even its folder opened.
pub fn open(
    what: What,
    path: PathBuf,
    settings: Settings,
    done: impl FnOnce(Result<(), String>) + Send + 'static,
) {
    let opening = match Opening::begin(&path) {
        Ok(o) => o,
        Err((since, path)) => {
            if since >= DOUBLE_CLICK {
                std::thread::spawn(move || {
                    notify(
                        "The editor is still starting.",
                        &format!("It opens {}.", path.display()),
                    );
                });
            }
            return;
        }
    };
    std::thread::spawn(move || {
        // config.toml may have been found in the working directory.
        let path = std::path::absolute(&path).unwrap_or(path);
        let res = Opener::new(what, settings).open(&path);
        drop(opening);
        done(res);
    });
}

/// Collects the log and opens it, both in its own thread. A notification says if that fails.
pub fn show_log(settings: Settings) {
    std::thread::spawn(move || {
        let failed = |e: String| notify("Touchveil", &e);
        match log::collect() {
            Ok(path) => open(What::Log, path, settings, move |res| {
                if let Err(e) = res {
                    failed(e);
                }
            }),
            Err(e) => failed(e),
        }
    });
}

struct Opener {
    what: What,
    settings: Settings,
    dirs: Vec<PathBuf>,
    env: Env,
    /// Hyprland's command socket.
    hypr: Option<PathBuf>,
}

impl Opener {
    fn new(what: What, settings: Settings) -> Self {
        Self {
            what,
            settings,
            dirs: apps::app_dirs(),
            env: Env::from_process(),
            hypr: hyprctl::socket().filter(|p| p.exists()),
        }
    }

    fn open(&self, path: &Path) -> Result<(), String> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if self.open_default(&self.what.mimes(), path, &name) {
            return Ok(());
        }
        if let Some(cmd) = self.env_editor(path) {
            if self.start(&cmd, path, &name, None) != Started::Failed {
                return Ok(());
            }
        }
        let text = format!("No editor opened {}.", path.display());
        self.say(&text);
        if self.show_folder(path) {
            notify(&text, "Its folder is shown in the file manager instead.");
            return Ok(());
        }
        Err(format!("{text} Open it by hand."))
    }

    /// Opens `target` with the default app of the first of `mimes` that has one that works
    /// (or may still show its window).
    fn open_default(&self, mimes: &[&str], target: &Path, title: &str) -> bool {
        let mut tried: Vec<String> = Vec::new();
        for mime in mimes {
            let out = exec::output(&format!("xdg-mime query default {mime}"), ANSWER);
            let exec::Output::Done(true, out) = out else {
                continue;
            };
            // Several apps can be named, separated by semicolons.
            for id in out.split([';', '\n']).map(str::trim) {
                if id.is_empty() || tried.iter().any(|t| t == id) {
                    continue;
                }
                tried.push(id.to_string());
                let Some(app) = apps::opener(id, &self.dirs, &self.env, target) else {
                    self.say(format_args!("the default app {id} is not installed."));
                    continue;
                };
                let cmd = self.launch().command(&app);
                if self.start(&cmd, target, title, Some(&app)) != Started::Failed {
                    return true;
                }
            }
        }
        false
    }

    fn say(&self, text: impl Display) {
        eprintln!("{}: {text}", self.what.entry());
    }

    fn launch(&self) -> Launch<'_> {
        Launch {
            terminal: &self.settings.terminal,
            prefix: &self.settings.prefix,
        }
    }

    /// `$VISUAL` or `$EDITOR` in a terminal, for systems without a default app.
    fn env_editor(&self, path: &Path) -> Option<String> {
        let editor = ["VISUAL", "EDITOR"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .find(|v| !v.trim().is_empty())?;
        // It may carry arguments, so it is not quoted.
        let cmd = format!("{editor} {}", apps::sh_quote(&path.to_string_lossy()));
        Some(self.launch().in_terminal(&cmd))
    }

    /// Runs `cmd`, which opens `target`, and waits for its window (`title` is part of the
    /// title it should get).
    fn start(&self, cmd: &str, target: &Path, title: &str, app: Option<&App>) -> Started {
        self.say(cmd);
        let before = self.windows();
        let mut c = sh(cmd);
        c.stdout(std::process::Stdio::null());
        exec::detach(&mut c);
        let mut child = match c.spawn() {
            Ok(child) => child,
            Err(e) => {
                self.say(e);
                return Started::Failed;
            }
        };
        let slow = || {
            let name = app.map_or("The editor", |a| &a.name);
            let summary = format!("{name} has not shown a window yet.");
            let body = format!("If none appears, open {} by hand.", target.display());
            std::thread::spawn(move || notify(&summary, &body));
        };
        let shown = self.shown(Some(&mut child), before, title, app, slow);
        // Wait for it to exit, otherwise a zombie is left behind.
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        shown
    }

    /// The windows, if Hyprland can tell.
    fn windows(&self) -> Option<Vec<Window>> {
        let sock = self.hypr.as_ref()?;
        hyprctl::windows(sock).map_err(|e| self.say(e)).ok()
    }

    /// Waits until a new window is there, or brings the one that took the file to the
    /// front. `child`: the program started (`None`: started by someone else, went well).
    /// `slow` is called once if a started program takes long.
    fn shown(
        &self,
        mut child: Option<&mut Child>,
        before: Option<Vec<Window>>,
        title: &str,
        app: Option<&App>,
        slow: impl FnOnce(),
    ) -> Started {
        let start = Instant::now();
        let limit = if child.is_some() { NO_WINDOW } else { ASKED };
        let mut slow = child.is_some().then_some(slow);
        let mut ended = child.is_none();
        loop {
            if !ended {
                match child.as_mut().map(|c| c.try_wait()) {
                    Some(Ok(Some(status))) if !status.success() => {
                        self.say(format_args!("ended with {status}"));
                        return Started::Failed;
                    }
                    Some(Ok(None)) => {}
                    _ => ended = true,
                }
            }
            let waited = start.elapsed();
            let Some(before) = &before else {
                // Nobody to ask about windows: it runs, or it ended well.
                if ended || waited >= STILL_RUNNING {
                    return Started::Shown;
                }
                std::thread::sleep(POLL);
                continue;
            };
            // One failed request says nothing about the program: ask again.
            if let Some(now) = self.windows() {
                if now
                    .iter()
                    .any(|w| before.iter().all(|b| b.address != w.address))
                {
                    return Started::Shown;
                }
                let starter = match ended {
                    true => Starter::Ended,
                    false if waited >= SLOW => Starter::Slow,
                    false => Starter::Running,
                };
                if waited >= NEW_WINDOW {
                    if let Some(w) = took_file(&now, title, app, starter) {
                        // It has the file, even if its window stays where it is.
                        self.focus(w);
                        return Started::Shown;
                    }
                }
            }
            if waited >= limit {
                self.say("no window showed up.");
                return if ended {
                    Started::Failed
                } else {
                    Started::Running
                };
            }
            if waited >= SLOW {
                if let Some(slow) = slow.take() {
                    slow();
                }
            }
            std::thread::sleep(POLL);
        }
    }

    fn focus(&self, w: &Window) {
        let Some(sock) = &self.hypr else {
            return;
        };
        if let Err(e) = hyprctl::focus(sock, &w.address, None) {
            self.say(format_args!("focusing \"{}\": {e}", w.title));
        }
    }

    /// Shows the folder of `path`: with the file selected if the file manager can do that,
    /// else with the default app for folders.
    fn show_folder(&self, path: &Path) -> bool {
        let Some(dir) = path.parent() else {
            return false;
        };
        let title = dir.file_name().unwrap_or_default().to_string_lossy();
        let before = self.windows();
        match show_items(path) {
            Ok(()) if self.shown(None, before, &title, None, || {}) == Started::Shown => {
                return true
            }
            Ok(()) => {}
            Err(e) => self.say(format_args!("org.freedesktop.FileManager1: {e}")),
        }
        self.open_default(&["inode/directory"], dir, &title)
    }
}

/// The window that was already there and took the file: one of the app that names it or,
/// once the starter handed over and ended, any that names it, or any of the app. A slow
/// starter may be waiting for its app's window, so that one counts too. The one used last
/// wins.
fn took_file<'a>(
    windows: &'a [Window],
    title: &str,
    app: Option<&App>,
    starter: Starter,
) -> Option<&'a Window> {
    let recent = |w: &&Window| w.recent.unwrap_or(u32::MAX);
    let named = windows
        .iter()
        .filter(|w| !title.is_empty() && w.title.contains(title));
    // The app's own window first: another program may show a file of the same name.
    let owned = |w: &&Window| app.is_some_and(|a| a.owns_window(&w.class));
    let found = named.clone().filter(owned).min_by_key(recent);
    if found.is_some() || starter == Starter::Running {
        return found;
    }
    named
        .min_by_key(recent)
        .filter(|_| starter == Starter::Ended)
        .or_else(|| windows.iter().filter(owned).min_by_key(recent))
}

fn session() -> zbus::Result<Connection> {
    connection::Builder::session()?
        .method_timeout(ANSWER)
        .build()
}

/// Asks the file manager to show `path` selected in its folder.
fn show_items(path: &Path) -> zbus::Result<()> {
    session()?.call_method(
        Some("org.freedesktop.FileManager1"),
        "/org/freedesktop/FileManager1",
        Some("org.freedesktop.FileManager1"),
        "ShowItems",
        &(vec![file_uri(path)], ""),
    )?;
    Ok(())
}

/// `file://` URI, everything but plain characters escaped.
fn file_uri(path: &Path) -> String {
    let mut out = String::from("file://");
    for &b in path.as_os_str().as_bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~/".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A desktop notification: visible with the overlay closed. Without a notification
/// service, Hyprland shows it. Blocks; not for the event loop.
pub fn notify(summary: &str, body: &str) {
    eprintln!("{summary} {body}");
    let sent = session().and_then(|c| {
        c.call_method(
            Some("org.freedesktop.Notifications"),
            "/org/freedesktop/Notifications",
            Some("org.freedesktop.Notifications"),
            "Notify",
            &(
                "Touchveil",
                0u32,
                "touchveil",
                summary,
                body,
                Vec::<&str>::new(),
                HashMap::<&str, Value>::new(),
                -1i32,
            ),
        )
    });
    let Err(e) = sent else {
        return;
    };
    eprintln!("Notification: {e}");
    if let Some(sock) = hyprctl::socket().filter(|p| p.exists()) {
        // Icon 0 (warning), milliseconds, default color.
        let _ = crate::hypr::request(&sock, &format!("notify 0 10000 0 {summary} {body}"));
    }
}

#[cfg(test)]
mod tests {
    use super::Starter::*;
    use super::*;

    fn win(address: &str, class: &str, title: &str, recent: u32) -> Window {
        Window {
            address: address.into(),
            class: class.into(),
            title: title.into(),
            recent: Some(recent),
        }
    }

    #[test]
    fn finds_the_window_that_took_the_file() {
        let w = [
            win("1", "firefox", "Docs", 0),
            win("2", "foot", "vim config.toml", 1),
            win(
                "3",
                "org.gnome.TextEditor",
                "config.toml (~/) - Text Editor",
                2,
            ),
        ];
        let app = App {
            id: "org.gnome.TextEditor".into(),
            ..Default::default()
        };
        let took = |t, a, s| took_file(&w, t, a, s).map(|w| w.address.as_str());
        assert_eq!(took("config.toml", Some(&app), Running), Some("3"));
        assert_eq!(took("config.toml", None, Running), None);
        assert_eq!(took("config.toml", None, Ended), Some("2"));
        // Another program's window is no reason to stop waiting for a slow one.
        assert_eq!(took("config.toml", None, Slow), None);
        // An editor that does not name the file: only once it was handed over, or if its
        // starter keeps waiting.
        assert_eq!(took("other.toml", Some(&app), Running), None);
        assert_eq!(took("other.toml", Some(&app), Slow), Some("3"));
        assert_eq!(took("other.toml", Some(&app), Ended), Some("3"));
        assert_eq!(took("other.toml", None, Ended), None);
    }

    #[test]
    fn one_editor_at_a_time() {
        let file = Path::new("config.toml");
        let first = Opening::begin(file).ok().unwrap();
        assert!(Opening::begin(file).is_err());
        drop(first);
        // A thread that panics does not block "Edit config" for good.
        let _ = std::thread::spawn(|| {
            let _opening = Opening::begin(file).ok().unwrap();
            panic!("on purpose");
        })
        .join();
        assert!(Opening::begin(file).is_ok());
    }

    #[test]
    fn uris_are_escaped() {
        assert_eq!(
            file_uri(Path::new("/home/ä b/config.toml")),
            "file:///home/%C3%A4%20b/config.toml"
        );
    }
}
