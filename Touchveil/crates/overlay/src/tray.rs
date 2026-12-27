//! Tray icon (StatusNotifierItem, e.g. in the Waybar tray): open the overlay, edit the
//! config, quit. Actions go to the event loop as messages.
//!
//! Everything that talks to the bar runs in its own thread: a bar that does not answer
//! must not hold up the overlay. If the icon cannot be registered (no session bus yet, the
//! bar goes away in the middle of it), that thread tries again.

use crate::app::View;
use crate::open_config::{self, What};
use crate::Msg;
use ksni::blocking::TrayMethods;
use ksni::menu::{MenuItem, StandardItem};
use ksni::OfflineReason;
use layer_shika::calloop::channel::Sender;
use std::path::PathBuf;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

/// Time until the next try to register the icon; doubles up to the longest.
const RETRY: Duration = Duration::from_secs(1);
const RETRY_MAX: Duration = Duration::from_secs(30);

/// The overlay has no monitor yet, so nothing can be opened.
#[derive(Clone)]
pub struct Waiting {
    /// What it waits for.
    pub reason: String,
    /// `[apps] terminal` and `prefix`, for "Edit config" and "Show log".
    pub terminal: String,
    pub prefix: String,
}

#[derive(Clone)]
pub struct Tray {
    tx: Sender<Msg>,
    jobs: mpsc::Sender<Job>,
    config: Option<PathBuf>,
    pub waiting: Option<Waiting>,
    /// Connected to the daemon.
    pub connected: bool,
    /// "Open streams" is in the menu ([streams] tray).
    pub streams: bool,
    /// "Open touch apps" is in the menu ([streams] touchapps_tray and app_mode).
    pub touchapps: bool,
    /// "Volume" is in the menu ([volume] tray).
    pub volume: bool,
    /// "Open scratchpad" is shown (`[scratchpad] tray`).
    pub pad: bool,
    /// "Screenshot to scratchpad" is shown (`[scratchpad] screenshot_tray`).
    pub screenshot: bool,
}

enum Job {
    Update(Box<dyn FnOnce(&mut Tray) + Send>),
    /// The running icon could not be registered again and ended.
    Lost,
}

/// Changes the icon and its menu; never blocks.
#[derive(Clone)]
pub struct Handle(mpsc::Sender<Job>);

impl Handle {
    pub fn update(&self, f: impl FnOnce(&mut Tray) + Send + 'static) {
        let _ = self.0.send(Job::Update(Box::new(f)));
    }
}

impl Tray {
    /// Starts the tray icon. If there is no tray (yet), it appears as soon as one starts;
    /// the overlay also works entirely without it via the edge gesture.
    pub fn spawn(tx: Sender<Msg>, config: Option<PathBuf>) -> Handle {
        let (jobs, rx) = mpsc::channel();
        let tray = Tray {
            tx,
            jobs: jobs.clone(),
            config,
            waiting: None,
            connected: false,
            streams: false,
            touchapps: false,
            volume: false,
            pad: true,
            screenshot: true,
        };
        std::thread::spawn(move || tray.keep(&rx));
        Handle(jobs)
    }

    /// Keeps the icon registered. `self` is what a new registration starts with.
    fn keep(mut self, jobs: &mpsc::Receiver<Job>) {
        let mut delay = RETRY;
        let mut said = String::new();
        loop {
            match self.clone().assume_sni_available(true).spawn() {
                Ok(icon) => {
                    if !said.is_empty() {
                        eprintln!("Tray icon registered.");
                        said.clear();
                    }
                    delay = RETRY;
                    loop {
                        match jobs.recv() {
                            Ok(Job::Update(f)) => {
                                f(&mut self);
                                let now = self.clone();
                                icon.update(|t| *t = now);
                            }
                            Ok(Job::Lost) => break,
                            Err(_) => return,
                        }
                    }
                }
                Err(e) => {
                    let e = e.to_string();
                    if e != said {
                        eprintln!("Tray icon not available: {e}. Trying again.");
                        said = e;
                    }
                }
            }
            let next = Instant::now() + delay;
            delay = (delay * 2).min(RETRY_MAX);
            loop {
                match jobs.recv_timeout(next.saturating_duration_since(Instant::now())) {
                    Ok(Job::Update(f)) => f(&mut self),
                    Ok(Job::Lost) => {}
                    Err(RecvTimeoutError::Timeout) => break,
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
        }
    }
}

/// Nobody owns the bar's name.
fn is_unknown(e: &zbus::fdo::Error) -> bool {
    matches!(e, zbus::fdo::Error::ServiceUnknown(_))
}

impl Waiting {
    /// How to start an editor.
    fn settings(&self) -> open_config::Settings {
        open_config::Settings {
            terminal: self.terminal.clone(),
            prefix: self.prefix.clone(),
        }
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "touchveil".into()
    }

    fn title(&self) -> String {
        "Touchveil".into()
    }

    // Own pixmap instead of a theme icon name, so the icon looks the same in every theme.
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        crate::icon::SIZES
            .iter()
            .map(|&n| ksni::Icon {
                width: n as i32,
                height: n as i32,
                data: crate::icon::argb(n),
            })
            .collect()
    }

    /// Without a bar (yet), wait for one. After any other error, register anew: ksni would
    /// only try again when the next bar starts.
    fn watcher_offline(&self, reason: OfflineReason) -> bool {
        match reason {
            OfflineReason::Error(ksni::Error::Watcher(e)) if is_unknown(&e) => true,
            OfflineReason::Error(e) => {
                eprintln!("Tray icon lost: {e}");
                let _ = self.jobs.send(Job::Lost);
                false
            }
            _ => true,
        }
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::Hardware
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        let description = if let Some(w) = &self.waiting {
            w.reason.clone()
        } else if self.connected {
            "Tap to open the overlay".into()
        } else {
            "Service not reachable: systemctl --user status touchveil-daemon".into()
        };
        ksni::ToolTip {
            title: "Touchveil".into(),
            description,
            ..Default::default()
        }
    }

    /// Left click on the icon.
    fn activate(&mut self, _x: i32, _y: i32) {
        // A message would open the overlay whenever the monitor is plugged in.
        if let Some(w) = &self.waiting {
            let reason = w.reason.clone();
            std::thread::spawn(move || {
                open_config::notify("Touchveil could not open.", &reason);
            });
            return;
        }
        let _ = self.tx.send(Msg::Tray(View::Panel));
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items = Vec::new();
        if let Some(w) = &self.waiting {
            items.push(
                StandardItem {
                    // Underscores mark access keys in menus.
                    label: w.reason.replace('_', "__"),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
            );
            items.push(MenuItem::Separator);
        }
        items.extend([
            StandardItem {
                label: "Open overlay".into(),
                enabled: self.connected,
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(Msg::Tray(View::Panel));
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Open mirror".into(),
                // Without a monitor to mirror, the overlay asks for one.
                enabled: self.connected,
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(Msg::Tray(View::Mirror));
                }),
                ..Default::default()
            }
            .into(),
        ]);
        if self.streams {
            items.push(
                StandardItem {
                    label: "Open streams".into(),
                    enabled: self.connected,
                    activate: Box::new(|t: &mut Self| {
                        let _ = t.tx.send(Msg::Tray(View::Streams));
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }
        if self.touchapps {
            items.push(
                StandardItem {
                    label: "Open touch apps".into(),
                    enabled: self.connected,
                    activate: Box::new(|t: &mut Self| {
                        let _ = t.tx.send(Msg::Tray(View::TouchApps));
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }
        if self.volume {
            items.push(
                StandardItem {
                    label: "Volume".into(),
                    enabled: self.connected,
                    activate: Box::new(|t: &mut Self| {
                        let _ = t.tx.send(Msg::Tray(View::Volume));
                    }),
                    ..Default::default()
                }
                .into(),
            );
        }
        items.extend([
            StandardItem {
                label: "Open scratchpad".into(),
                enabled: self.connected,
                visible: self.pad,
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(Msg::Tray(View::Pad));
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Screenshot to scratchpad".into(),
                enabled: self.waiting.is_none(),
                visible: self.screenshot,
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(Msg::Screenshot(None));
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Edit layout".into(),
                enabled: self.connected && self.config.is_some(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(Msg::Tray(View::Editor));
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Edit config".into(),
                enabled: self.config.is_some(),
                activate: Box::new(|t: &mut Self| match (&t.waiting, &t.config) {
                    // The event loop does not run yet, and the config may be what is wrong.
                    (Some(w), Some(path)) => {
                        open_config::open(What::Config, path.clone(), w.settings(), |res| {
                            if let Err(e) = res {
                                open_config::notify("Touchveil", &e);
                            }
                        });
                    }
                    _ => {
                        let _ = t.tx.send(Msg::OpenConfig);
                    }
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Show log".into(),
                activate: Box::new(|t: &mut Self| match &t.waiting {
                    // The event loop does not run yet.
                    Some(w) => open_config::show_log(w.settings()),
                    None => {
                        let _ = t.tx.send(Msg::ShowLog);
                    }
                }),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|_| std::process::exit(0)),
                ..Default::default()
            }
            .into(),
        ]);
        items
    }
}
