//! What the tray's entries do: open one of the overlay's views, also while another one is
//! open, and edit the config.

use super::{Msg, Overlay};
use crate::link::send_to_daemon;
use crate::open_config::{self, Settings, What};
use crate::touchscreen;
use std::time::Duration;
use touchveil_common::ToDaemon;

/// Warning while the layout editor keeps the tray from opening something else.
pub(super) const TRAY_WARNING: &str = "tray";
/// Warning when the config file could not be opened.
const OPEN_WARNING: &str = "open-config";
/// The daemon answers at once, unless a gesture is running (it then drops the request).
const ANSWER: Duration = Duration::from_secs(2);

/// A view the tray can open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Panel,
    Mirror,
    Streams,
    TouchApps,
    Volume,
    Pad,
    Editor,
}

/// The view asked for while the overlay was closed, until the daemon opens it.
#[derive(Default)]
pub(super) struct Asked {
    view: Option<View>,
    serial: u64,
}

impl Asked {
    pub(super) fn clear(&mut self) {
        self.view = None;
    }
}

/// Without the daemon the overlay cannot open, so a notification says why.
fn not_reachable() {
    std::thread::spawn(|| {
        open_config::notify(
            "Touchveil's service is not reachable.",
            // It ends when it may not use the devices.
            &touchscreen::problem().unwrap_or_else(|| {
                "Start it with: systemctl --user enable --now touchveil-daemon\n\
                 If it ends again: journalctl --user -u touchveil-daemon"
                    .into()
            }),
        );
    });
}

impl Overlay {
    /// Opens `view` for the tray, or the scratchpad for a new screenshot. If the overlay
    /// cannot open, a notification says so.
    pub(super) fn tray_open(&mut self, view: View) {
        if self.open {
            return self.tray_show(view, false);
        }
        let request = match view {
            View::Mirror => ToDaemon::OpenMirror,
            View::Pad => ToDaemon::OpenPad,
            _ => ToDaemon::Open,
        };
        if !send_to_daemon(&self.writer, request) {
            self.asked.clear();
            return not_reachable();
        }
        self.asked.view = Some(view);
        self.asked.serial += 1;
        let (tx, serial) = (self.tx.clone(), self.asked.serial);
        std::thread::spawn(move || {
            std::thread::sleep(ANSWER);
            let _ = tx.send(Msg::TrayUnanswered(serial));
        });
    }

    /// The connection to the daemon is gone. If the tray was waiting for an answer, none
    /// will come.
    pub(super) fn tray_offline(&mut self) {
        if self.asked.view.take().is_some() {
            not_reachable();
        }
    }

    /// The daemon did not open the overlay: forget the view, otherwise the next gesture
    /// would open it instead of the panel.
    pub(super) fn tray_unanswered(&mut self, serial: u64) {
        if self.asked.serial != serial || self.asked.view.take().is_none() {
            return;
        }
        std::thread::spawn(|| {
            open_config::notify(
                "Touchveil could not open.",
                &touchscreen::problem().unwrap_or_else(|| {
                    "The touchscreen was busy with a gesture, or device in config.toml names \
                     another one."
                        .into()
                }),
            );
        });
    }

    /// The daemon opened the overlay: show what the tray asked for.
    pub(super) fn tray_opened(&mut self) {
        if let Some(view) = self.asked.view.take() {
            self.tray_show(view, true);
        }
    }

    /// Shows `view` in the open overlay. `direct`: ✕ then closes the overlay instead of
    /// leading back to the panel.
    fn tray_show(&mut self, view: View, direct: bool) {
        if self.editing() {
            if view != View::Editor {
                self.warn(TRAY_WARNING, "Finish editing the layout first.");
            }
            return;
        }
        let stream = self.mirror_on && self.st.live.is_some();
        let app = self.st_app_shown();
        // The panel comes over a touch app, as with its gesture.
        if view == View::Panel
            && self.panel_over_apps()
            && !self.tapps.asking()
            && !self.config_box.shown()
        {
            self.sw_close();
            self.open_app_panel();
            return;
        }
        let there = !self.tapps.asking()
            && !self.config_box.shown()
            && !self.mirror_box.shown()
            && !self.sw.on()
            && match view {
                View::Panel => !self.panel_covered(),
                View::Mirror => self.mirror_on && !stream && self.ws.live.is_none(),
                View::Streams => self.st.on && !self.st.apps,
                View::TouchApps => self.st.on && self.st.apps,
                View::Volume => self.vol.on,
                View::Pad => self.pad.on,
                View::Editor => false,
            };
        if there {
            return;
        }
        self.tray_to_panel(direct);
        match view {
            View::Panel => {}
            View::Mirror if self.cfg.mirror.output.is_none() => self.mirror_box_open(direct),
            View::Mirror => self.open_mirror(direct, None),
            View::Streams => {
                self.st.apps = false;
                // From a stream shown fullscreen to the list, else to the one shown last.
                self.open_streams(direct, !stream || app);
            }
            View::TouchApps => {
                self.st.apps = true;
                self.open_streams(direct, false);
            }
            View::Volume => self.open_volume(direct),
            View::Pad => self.open_pad(direct),
            View::Editor => self.edit_start(),
        }
    }

    /// Leaves whatever covers the panel (a touch app hears that it is hidden).
    fn tray_to_panel(&mut self, just_opened: bool) {
        self.release_all();
        self.disarm_all();
        // Like "Not now", if a touch app is asking. Just opened, none does yet: one may be
        // waiting for exactly that.
        if !just_opened {
            self.tapp_closed();
            self.config_box_closed();
        }
        self.mirror_box_close();
        self.sw_leave();
        self.close_overview();
        self.close_streams();
        self.close_volume();
        self.close_pad();
        self.close_mirror();
        self.mirror_direct = false;
        self.st_want();
    }

    /// How to start an editor.
    pub(super) fn open_settings(&self) -> Settings {
        Settings {
            terminal: self.cfg.apps.terminal.clone(),
            prefix: self.cfg.apps.prefix.clone(),
        }
    }

    /// "Edit config" in the tray, "Text editor" in the layout editor.
    pub(super) fn open_config(&mut self) {
        let Some(path) = self.watched.path.clone() else {
            return;
        };
        let tx = self.tx.clone();
        open_config::open(What::Config, path, self.open_settings(), move |res| {
            if let Err(e) = &res {
                open_config::notify("Touchveil", e);
            }
            let _ = tx.send(Msg::ConfigOpened(res));
        });
    }

    pub(super) fn config_opened(&mut self, res: Result<(), String>) {
        match res {
            Ok(()) => self.unwarn(OPEN_WARNING),
            Err(e) => self.warn(OPEN_WARNING, &e),
        }
    }
}
