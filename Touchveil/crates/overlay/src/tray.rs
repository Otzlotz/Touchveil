//! Tray icon (StatusNotifierItem, e.g. in the Waybar tray): open the overlay, edit the
//! config, quit. Runs in its own thread; actions go to the event loop as messages.

use crate::Msg;
use ksni::blocking::TrayMethods;
use ksni::menu::{MenuItem, StandardItem};
use layer_shika::calloop::channel::Sender;
use std::path::PathBuf;

pub struct Tray {
    tx: Sender<Msg>,
    config: Option<PathBuf>,
    /// Connected to the daemon.
    pub connected: bool,
    /// A monitor to mirror is configured.
    pub mirror: bool,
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

pub type Handle = ksni::blocking::Handle<Tray>;

impl Tray {
    /// Starts the tray icon. If there is no tray (yet), it appears as soon as one starts;
    /// the overlay also works entirely without it via the edge gesture.
    pub fn spawn(tx: Sender<Msg>, config: Option<PathBuf>) -> Option<Handle> {
        let tray = Tray {
            tx,
            config,
            connected: false,
            mirror: false,
            streams: false,
            touchapps: false,
            volume: false,
            pad: true,
            screenshot: true,
        };
        match tray.assume_sni_available(true).spawn() {
            Ok(handle) => Some(handle),
            Err(e) => {
                eprintln!("Tray icon not available: {e}");
                None
            }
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

    fn category(&self) -> ksni::Category {
        ksni::Category::Hardware
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        let description = if self.connected {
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
        let _ = self.tx.send(Msg::TrayOpen);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let mut items = vec![
            StandardItem {
                label: "Open overlay".into(),
                enabled: self.connected,
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(Msg::TrayOpen);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Open mirror".into(),
                enabled: self.connected && self.mirror,
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(Msg::TrayOpenMirror);
                }),
                ..Default::default()
            }
            .into(),
        ];
        if self.streams {
            items.push(
                StandardItem {
                    label: "Open streams".into(),
                    enabled: self.connected,
                    activate: Box::new(|t: &mut Self| {
                        let _ = t.tx.send(Msg::TrayOpenStreams);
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
                        let _ = t.tx.send(Msg::TrayOpenTouchApps);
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
                        let _ = t.tx.send(Msg::TrayOpenVolume);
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
                    let _ = t.tx.send(Msg::TrayOpenPad);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Screenshot to scratchpad".into(),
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
                    let _ = t.tx.send(Msg::TrayEdit);
                }),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: "Edit config".into(),
                enabled: self.config.is_some(),
                activate: Box::new(|t: &mut Self| {
                    if let Some(p) = &t.config {
                        crate::exec::spawn_args("xdg-open", &[p.as_os_str()]);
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
