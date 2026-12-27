//! Overlay client (Slint + layer-shika), driven over the daemon's Unix socket.
//!
//! Protocol to the daemon: see `touchveil_common::{ToOverlay, ToDaemon}`.
//!
//! Widgets, actions and appearance come from config.toml ([overlay], [theme], [grid],
//! [[widget]]). The file is reloaded on every open if it has changed.

mod app;
mod apps;
mod config;
mod config_update;
mod contrast;
mod dmabuf;
mod editor;
mod exec;
mod fog;
mod gestures;
mod graphs;
mod hypr;
mod icon;
mod keyrepeat;
mod layout;
mod link;
mod log;
mod mirror;
mod motion;
mod open_config;
mod outputs;
mod pointer;
mod scratchpad;
mod screenshot;
mod sensors;
mod shm;
mod streams;
mod ticker;
mod touchscreen;
mod tray;
mod upright;
mod viewport;
mod volume;
mod warnings;
mod widget_form;
mod workspaces;

use app::{Msg, Overlay};
use config::Config;
use layer_shika::calloop::channel;
use layer_shika::prelude::*;
use layer_shika::slint::ComponentHandle;
use link::{spawn_reader, Writer};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub const SURFACE: &str = "Overlay";

fn main() -> layer_shika::Result<()> {
    let mut monitor: Option<String> = None;
    // Only from `restart`: the monitor taken as a guess before.
    let mut guessed: Option<String> = None;
    let mut socket: Option<PathBuf> = None;
    let mut cfg_path: Option<PathBuf> = None;
    // `--screenshot [MONITOR]`: ask the running overlay for a screenshot, then quit.
    let mut screenshot: Option<Option<String>> = None;
    let mut update_config = false;
    let mut logging = false;
    let mut args = std::env::args().skip(1).peekable();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--monitor" => monitor = args.next(),
            GUESSED_MONITOR => guessed = args.next(),
            "--socket" => socket = args.next().map(PathBuf::from),
            "--config" => cfg_path = args.next().map(PathBuf::from),
            "--screenshot" => {
                let output = args.next_if(|n| !n.starts_with("--"));
                screenshot = Some(output);
            }
            log::LOGGING => logging = true,
            log::WRITE_LOG => {
                if let Err(e) = log::write() {
                    eprintln!("Log: {e}");
                    std::process::exit(1);
                }
                return Ok(());
            }
            // Bring the explanations in config.toml up to date, then quit.
            "--update-config" => update_config = true,
            _ => eprintln!("unknown argument: {a}"),
        }
    }

    let cfg_path = cfg_path.or_else(config::find);
    if update_config {
        match config_update::run(cfg_path.as_deref()) {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("Config not updated: {e}");
                std::process::exit(1);
            }
        }
    }
    match &cfg_path {
        Some(p) => eprintln!("Config: {}", p.display()),
        None => eprintln!("No config.toml found, overlay stays empty."),
    }
    let mut watched = config::Watched::new(cfg_path);
    // The socket path is only read at startup.
    let first = watched.poll().unwrap_or_else(|| Ok(Config::default()));
    let sock = socket.unwrap_or_else(|| {
        first
            .as_ref()
            .map_or_else(|_| touchveil_common::default_socket(), Config::socket_path)
    });

    if let Some(output) = screenshot {
        let cmd = screenshot::Command::Screenshot(output);
        match screenshot::send(&screenshot::control_path(&sock), &cmd) {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("Screenshot: {e}");
                std::process::exit(1);
            }
        }
    }

    // Only one overlay at a time: two would keep displacing each other at the daemon.
    let _lock = match touchveil_common::lock_instance(&sock.with_extension("overlay.lock")) {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            // Started again from the app menu, where nobody sees the terminal.
            open_config::notify(
                "Touchveil is already running.",
                "Open it with its tray icon or its gesture at the edge of the touchscreen.",
            );
            return Ok(());
        }
        Err(e) => {
            eprintln!("Lock file: {e}");
            std::process::exit(1);
        }
    };

    if !logging {
        log::start(watched.path.as_deref());
    }

    let wanted = monitor.or_else(|| first.as_ref().ok()?.overlay.monitor.clone());
    // A monitor that is not plugged in yet is waited for (e.g. started with Hyprland before
    // the touchscreen is connected).
    // Channel into the event loop: messages from the reader, ticker and command threads
    // end up on the main thread.
    let (tx, rx) = channel::channel::<Msg>();
    // The tray icon comes first: it is what tells that the overlay runs and waits.
    let tray = tray::Tray::spawn(tx.clone(), watched.path.clone());
    let waiting = |reason: &str| {
        let apps = first.as_ref().map(|c| c.apps.clone()).unwrap_or_default();
        let w = tray::Waiting {
            reason: format!("{reason}. Waiting for it."),
            terminal: apps.terminal,
            prefix: apps.prefix,
        };
        tray.update(move |t| t.waiting = Some(w));
    };
    let still_guessed = wanted.is_none() && guessed.is_some();
    let (mut choice, watch) = match outputs::wait_for(wanted.or(guessed).as_deref(), waiting) {
        Ok(found) => found,
        Err(e) => {
            open_config::notify("Touchveil could not start.", &e);
            std::process::exit(2);
        }
    };
    tray.update(|t| t.waiting = None);
    choice.guessed |= still_guessed;
    let monitor = choice.name.clone();
    eprintln!("Monitor: {monitor}");

    // Needs the output name fix in layer-shika (see Cargo.toml).
    let want = monitor.clone();
    let policy = OutputPolicy::custom(move |info| info.name() == Some(want.as_str()));

    let mut shell = Shell::from_source(include_str!("../ui/overlay.slint"))
        .surface(SURFACE)
        .layer(Layer::Overlay)
        .anchor(AnchorEdges::all())
        .exclusive_zone(-1)
        .keyboard_interactivity(KeyboardInteractivity::None)
        .namespace("touchveil")
        .output_policy(policy)
        .build()
        .map_err(|e| {
            open_config::notify(
                "Touchveil could not start.",
                &format!(
                    "No overlay on monitor {monitor}: {e}. The desktop has to support \
                     layer-shell, as Hyprland and Sway do; GNOME does not."
                ),
            );
            e
        })?;

    // Empty input region: the overlay gets its touches from the daemon over the socket.
    // Without this the (invisible) fullscreen surface would catch all touches and mouse
    // clicks on this monitor instead of passing them to the windows below.
    shell
        .control()
        .surface(SURFACE)
        .set_input_region(0, 0, 0, 0)?;

    // Grab the component instance before the event loop runs
    let ui = shell.with_surface(SURFACE, |c| c.clone_strong())?;

    let writer: Writer = Arc::new(Mutex::new(None));

    let mut overlay = Overlay::new(
        ui,
        writer.clone(),
        tx.clone(),
        watched,
        first,
        choice.clone(),
        tray,
    );
    overlay.set_shell(shell.control());

    shell
        .event_loop_handle()
        .insert_source(rx, move |ev, (), _state| {
            if let channel::Event::Msg(msg) = ev {
                overlay.handle(msg);
            }
        })?;

    // Unplugged: start over and wait for the monitor to come back. Normally the event
    // loop does that. But a frame that was being drawn when the monitor went away can
    // block the event loop for good (the compositor never answers its swap), so this
    // thread starts over itself if the event loop has not done it after a while.
    let gone = tx.clone();
    outputs::on_removal(watch, monitor, move || {
        let _ = gone.send(Msg::MonitorGone);
        std::thread::sleep(STUCK_AFTER_GONE);
        eprintln!(
            "Monitor {} is gone, starting over (the event loop was stuck).",
            choice.name
        );
        restart(&choice);
    });

    // `touchveil-overlay --screenshot` (hotkey) reaches this overlay through it.
    screenshot::listen(screenshot::control_path(&sock), tx.clone());
    spawn_reader(sock, tx, writer);

    shell.run()
}

/// How long the event loop gets to start over after the monitor went away.
const STUCK_AFTER_GONE: std::time::Duration = std::time::Duration::from_secs(3);

/// Like `--monitor`, but the name was only a guess (the config wins over it).
const GUESSED_MONITOR: &str = "--guessed-monitor";

/// Start this program over with the same arguments (same process, so the tray icon and
/// the daemon connection go away and come back; the log goes on). The new start waits for `monitor`: it is
/// passed on explicitly, so the overlay does not move to another monitor that happens to
/// be the only one left (e.g. laptop lid closed at an external screen).
pub fn restart(monitor: &outputs::Choice) -> ! {
    use std::os::unix::process::CommandExt;
    std::thread::sleep(outputs::RESTART_DELAY);
    let exe = std::env::current_exe()
        .map(|p| {
            // After an update the running binary was replaced: use the new one.
            let s = p.to_string_lossy();
            match s.strip_suffix(" (deleted)") {
                Some(path) => PathBuf::from(path),
                None => p,
            }
        })
        .unwrap_or_else(|_| PathBuf::from("touchveil-overlay"));
    let err = std::process::Command::new(&exe)
        .args(restart_args(std::env::args_os().skip(1), monitor))
        .exec();
    eprintln!("Restart of {} failed: {err}", exe.display());
    std::process::exit(1);
}

/// The arguments for the restart: the old ones, with the monitor set to `monitor`.
fn restart_args(
    args: impl IntoIterator<Item = std::ffi::OsString>,
    monitor: &outputs::Choice,
) -> Vec<std::ffi::OsString> {
    let mut out = Vec::new();
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        if a == "--monitor" || a == GUESSED_MONITOR {
            args.next();
        } else if a != log::LOGGING {
            out.push(a);
        }
    }
    let flag = if monitor.guessed {
        GUESSED_MONITOR
    } else {
        "--monitor"
    };
    out.push(flag.into());
    out.push((&monitor.name).into());
    out.push(log::LOGGING.into());
    out
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    #[test]
    fn restart_keeps_the_chosen_monitor() {
        let args = |v: &[&str]| {
            v.iter()
                .map(Into::into)
                .collect::<Vec<std::ffi::OsString>>()
        };
        let on = |name: &str, guessed| crate::outputs::Choice {
            name: name.into(),
            guessed,
        };
        assert_eq!(
            super::restart_args(args(&["--socket", "/s"]), &on("eDP-1", false)),
            args(&["--socket", "/s", "--monitor", "eDP-1", "--logging"])
        );
        assert_eq!(
            super::restart_args(
                args(&["--monitor", "DP-3", "--config", "c.toml"]),
                &on("DP-3", false)
            ),
            args(&["--config", "c.toml", "--monitor", "DP-3", "--logging"])
        );
        // A guess stays one, also after several restarts.
        assert_eq!(
            super::restart_args(
                args(&["--guessed-monitor", "DP-1", "--logging"]),
                &on("DP-1", true)
            ),
            args(&["--guessed-monitor", "DP-1", "--logging"])
        );
    }

    #[test]
    fn slint_ui_compiles() {
        let compiler = layer_shika::slint_interpreter::Compiler::default();
        let r = spin_on(compiler.build_from_source(
            include_str!("../ui/overlay.slint").into(),
            PathBuf::from("overlay.slint"),
        ));
        let errors: Vec<String> = r.diagnostics().map(|d| d.to_string()).collect();
        assert!(r.component("Overlay").is_some(), "{errors:#?}");
    }

    /// Minimal executor: build_from_source does not wait on anything external.
    fn spin_on<F: std::future::Future>(f: F) -> F::Output {
        let mut f = std::pin::pin!(f);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }
}
