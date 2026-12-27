//! Line-based protocol over the Unix socket between daemon and overlay.

use std::fmt;
use std::str::FromStr;

/// Daemon -> overlay, one message per line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ToOverlay {
    /// Progress of the gesture, 0..1.
    Progress(f32),
    /// Progress of the mirror gesture, 0..1 (`0` also means it was cancelled).
    MirrorProgress(f32),
    Open,
    /// Open straight into the mirror of another monitor (mirror gesture or tray).
    OpenMirror,
    /// Progress of the scratchpad gesture, 0..1 (`0` also means it was cancelled).
    PadProgress(f32),
    /// Open straight into the scratchpad (scratchpad gesture or tray).
    OpenPad,
    /// Progress of the switcher's gesture, 0..1 (`0` also means it was cancelled).
    SwitcherProgress(f32),
    /// Open straight into the switcher (the bar with the touch apps).
    OpenSwitcher,
    Close,
    Down {
        slot: u32,
        x: f32,
        y: f32,
    },
    Move {
        slot: u32,
        x: f32,
        y: f32,
    },
    Up {
        slot: u32,
    },
    /// A finger rests in the start zone of the gesture (position of the first one) while
    /// the overlay is closed. Only serves as a hint of where the gesture starts.
    Hint {
        x: f32,
        y: f32,
    },
    /// No finger left in the start zone.
    HintOff,
    /// Pointer mode of the mirror: a finger on the picture, as a position on the mirrored
    /// monitor (normalized). The overlay moves a virtual pointer there and presses.
    PointerDown {
        x: f32,
        y: f32,
    },
    PointerMove {
        x: f32,
        y: f32,
    },
    /// Releases the virtual pointer's button.
    PointerUp,
    /// Single touches on the shown mirror cannot reach its monitor: there is no mirror
    /// device for it. Sent when the overlay shows that monitor.
    MirrorNoTouch,
    /// Custom gesture `index` (of the last `ToDaemon::Gestures`) was recognized; `step`
    /// counts the repeats of one that fires again while it goes on (0 = first).
    Gesture {
        index: u32,
        step: u32,
    },
}

/// Overlay -> daemon, one message per line.
#[derive(Clone, Debug, PartialEq)]
pub enum ToDaemon {
    /// Open the overlay without a gesture (e.g. from the tray).
    Open,
    /// Open straight into the mirror (tray).
    OpenMirror,
    /// Open straight into the scratchpad (tray).
    OpenPad,
    /// Close the overlay and release the touchscreen again.
    Close,
    /// Where the mirror's picture is and what it shows; `None`: the mirror is not shown.
    /// Single touches on the picture go to the mirrored monitor with this.
    MirrorMap(Option<MirrorMap>),
    /// The custom gestures to recognize (replaces the ones sent before).
    Gestures(crate::gesture::Gestures),
    /// The config file may have changed: read it again.
    Reload,
}

/// Rectangles as x, y, width, height, all normalized (0..1).
#[derive(Clone, Debug, PartialEq)]
pub struct MirrorMap {
    /// The mirrored monitor (connector name, e.g. "DP-1"); its touches go to the mirror
    /// device of that monitor.
    pub output: String,
    /// The picture on the touchscreen.
    pub screen: [f32; 4],
    /// What it shows, on the mirrored monitor.
    pub target: [f32; 4],
    /// The mirror's buttons on the touchscreen; touches there stay with the overlay.
    pub button: [f32; 4],
    /// Single touches move a virtual pointer and click (sent to the overlay as
    /// `pointer …`) instead of touching through the mirror device.
    pub pointer: bool,
}

/// Name of the daemon's virtual touchscreen that passes normal touches on.
pub const TOUCHSCREEN_DEVICE_NAME: &str = "Touchveil virtual touchscreen";

/// Start of the mirror devices' names.
pub const MIRROR_DEVICE_PREFIX: &str = "Touchveil mirror";

/// Name of the mirror device for monitor `output`, e.g. "Touchveil mirror DP-1".
pub fn mirror_device_name(output: &str) -> String {
    format!("{MIRROR_DEVICE_PREFIX} {output}")
}

/// The mirror device's name the way Hyprland writes it, e.g. "touchveil-mirror-dp-1".
pub fn mirror_device_hypr_name(output: &str) -> String {
    hypr_device_name(&mirror_device_name(output))
}

/// A device name the way Hyprland writes it (lower case, spaces and commas as `-`).
/// Device rules in Hyprland's config use this name.
pub fn hypr_device_name(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            ' ' | '\n' | ',' => '-',
            c => c.to_ascii_lowercase(),
        })
        .collect()
}

impl MirrorMap {
    /// Touchscreen point -> point on the mirrored monitor (clamped to the picture).
    pub fn to_target(&self, x: f32, y: f32) -> (f32, f32) {
        let [sx, sy, sw, sh] = self.screen;
        let [tx, ty, tw, th] = self.target;
        let fx = ((x - sx) / sw.max(1e-6)).clamp(0.0, 1.0);
        let fy = ((y - sy) / sh.max(1e-6)).clamp(0.0, 1.0);
        (
            (tx + fx * tw).clamp(0.0, 1.0),
            (ty + fy * th).clamp(0.0, 1.0),
        )
    }

    /// The point lies on the picture and not on the ✕ button.
    pub fn takes(&self, x: f32, y: f32) -> bool {
        let inside =
            |[rx, ry, rw, rh]: [f32; 4]| x >= rx && x <= rx + rw && y >= ry && y <= ry + rh;
        inside(self.screen) && !inside(self.button)
    }
}

impl fmt::Display for ToOverlay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ToOverlay::Progress(p) => write!(f, "progress {p:.3}"),
            ToOverlay::MirrorProgress(p) => write!(f, "mirror-progress {p:.3}"),
            ToOverlay::Open => f.write_str("open"),
            ToOverlay::OpenMirror => f.write_str("open mirror"),
            ToOverlay::PadProgress(p) => write!(f, "scratchpad-progress {p:.3}"),
            ToOverlay::OpenPad => f.write_str("open scratchpad"),
            ToOverlay::SwitcherProgress(p) => write!(f, "switcher-progress {p:.3}"),
            ToOverlay::OpenSwitcher => f.write_str("open switcher"),
            ToOverlay::Close => f.write_str("close"),
            ToOverlay::Down { slot, x, y } => write!(f, "down {slot} {x:.4} {y:.4}"),
            ToOverlay::Move { slot, x, y } => write!(f, "move {slot} {x:.4} {y:.4}"),
            ToOverlay::Up { slot } => write!(f, "up {slot}"),
            ToOverlay::Hint { x, y } => write!(f, "hint {x:.4} {y:.4}"),
            ToOverlay::HintOff => f.write_str("hint off"),
            ToOverlay::PointerDown { x, y } => write!(f, "pointer down {x:.5} {y:.5}"),
            ToOverlay::PointerMove { x, y } => write!(f, "pointer move {x:.5} {y:.5}"),
            ToOverlay::PointerUp => f.write_str("pointer up"),
            ToOverlay::MirrorNoTouch => f.write_str("mirror-touch off"),
            ToOverlay::Gesture { index, step } => write!(f, "gesture {index} {step}"),
        }
    }
}

impl FromStr for ToOverlay {
    type Err = String;

    fn from_str(line: &str) -> Result<Self, String> {
        let bad = || format!("invalid message: {line:?}");
        let mut it = line.split_whitespace();
        let mut next = || it.next().ok_or_else(bad);
        let msg = match next()? {
            "progress" => ToOverlay::Progress(next()?.parse().map_err(|_| bad())?),
            "mirror-progress" => ToOverlay::MirrorProgress(next()?.parse().map_err(|_| bad())?),
            "scratchpad-progress" => ToOverlay::PadProgress(next()?.parse().map_err(|_| bad())?),
            "switcher-progress" => ToOverlay::SwitcherProgress(next()?.parse().map_err(|_| bad())?),
            "open" => match it.next() {
                None => ToOverlay::Open,
                Some("mirror") => ToOverlay::OpenMirror,
                Some("scratchpad") => ToOverlay::OpenPad,
                Some("switcher") => ToOverlay::OpenSwitcher,
                Some(_) => return Err(bad()),
            },
            "close" => ToOverlay::Close,
            cmd @ ("down" | "move") => {
                let slot = next()?.parse().map_err(|_| bad())?;
                let x = next()?.parse().map_err(|_| bad())?;
                let y = next()?.parse().map_err(|_| bad())?;
                if cmd == "down" {
                    ToOverlay::Down { slot, x, y }
                } else {
                    ToOverlay::Move { slot, x, y }
                }
            }
            "up" => ToOverlay::Up {
                slot: next()?.parse().map_err(|_| bad())?,
            },
            "pointer" => match next()? {
                "up" => ToOverlay::PointerUp,
                cmd @ ("down" | "move") => {
                    let x = next()?.parse().map_err(|_| bad())?;
                    let y = next()?.parse().map_err(|_| bad())?;
                    if cmd == "down" {
                        ToOverlay::PointerDown { x, y }
                    } else {
                        ToOverlay::PointerMove { x, y }
                    }
                }
                _ => return Err(bad()),
            },
            "mirror-touch" => match next()? {
                "off" => ToOverlay::MirrorNoTouch,
                _ => return Err(bad()),
            },
            "gesture" => ToOverlay::Gesture {
                index: next()?.parse().map_err(|_| bad())?,
                step: next()?.parse().map_err(|_| bad())?,
            },
            "hint" => match next()? {
                "off" => ToOverlay::HintOff,
                x => ToOverlay::Hint {
                    x: x.parse().map_err(|_| bad())?,
                    y: next()?.parse().map_err(|_| bad())?,
                },
            },
            _ => return Err(bad()),
        };
        Ok(msg)
    }
}

impl fmt::Display for ToDaemon {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ToDaemon::Open => f.write_str("open"),
            ToDaemon::OpenMirror => f.write_str("open mirror"),
            ToDaemon::OpenPad => f.write_str("open scratchpad"),
            ToDaemon::Close => f.write_str("close"),
            ToDaemon::Reload => f.write_str("reload"),
            ToDaemon::MirrorMap(None) => f.write_str("mirror-map off"),
            ToDaemon::MirrorMap(Some(m)) => {
                let mode = if m.pointer { "pointer" } else { "touch" };
                write!(f, "mirror-map {} {mode}", m.output)?;
                for v in m.screen.iter().chain(&m.target).chain(&m.button) {
                    write!(f, " {v:.5}")?;
                }
                Ok(())
            }
            ToDaemon::Gestures(g) => {
                write!(f, "gestures {}", g.gather_ms)?;
                for s in &g.shapes {
                    write!(f, " {}", s.encode())?;
                }
                Ok(())
            }
        }
    }
}

impl FromStr for ToDaemon {
    type Err = String;

    fn from_str(line: &str) -> Result<Self, String> {
        let bad = || format!("invalid message: {line:?}");
        match line.trim() {
            "open" => Ok(ToDaemon::Open),
            "open mirror" => Ok(ToDaemon::OpenMirror),
            "open scratchpad" => Ok(ToDaemon::OpenPad),
            "close" => Ok(ToDaemon::Close),
            "reload" => Ok(ToDaemon::Reload),
            "mirror-map off" => Ok(ToDaemon::MirrorMap(None)),
            l if l.starts_with("gestures ") || l == "gestures" => {
                let mut words = l.split_whitespace().skip(1);
                let gather_ms = words.next().ok_or_else(bad)?.parse().map_err(|_| bad())?;
                let shapes = words
                    .map(crate::gesture::Shape::decode)
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(bad)?;
                if shapes.len() > crate::gesture::MAX_GESTURES {
                    return Err(bad());
                }
                Ok(ToDaemon::Gestures(crate::gesture::Gestures {
                    gather_ms,
                    shapes,
                }))
            }
            l => {
                let mut words = l
                    .strip_prefix("mirror-map ")
                    .ok_or_else(bad)?
                    .split_whitespace();
                let output = words.next().ok_or_else(bad)?.to_string();
                let pointer = match words.next() {
                    Some("pointer") => true,
                    Some("touch") => false,
                    _ => return Err(bad()),
                };
                let v: Vec<f32> = words
                    .map(|t| t.parse::<f32>().ok().filter(|v| v.is_finite()))
                    .collect::<Option<_>>()
                    .ok_or_else(bad)?;
                let rect = |i: usize| [v[i], v[i + 1], v[i + 2], v[i + 3]];
                if v.len() != 12 {
                    return Err(bad());
                }
                Ok(ToDaemon::MirrorMap(Some(MirrorMap {
                    output,
                    screen: rect(0),
                    target: rect(4),
                    button: rect(8),
                    pointer,
                })))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protocol_roundtrip() {
        for m in [
            ToOverlay::Progress(0.5),
            ToOverlay::MirrorProgress(0.25),
            ToOverlay::Open,
            ToOverlay::OpenMirror,
            ToOverlay::PadProgress(0.75),
            ToOverlay::OpenPad,
            ToOverlay::SwitcherProgress(0.125),
            ToOverlay::OpenSwitcher,
            ToOverlay::Close,
            ToOverlay::Down {
                slot: 3,
                x: 0.25,
                y: 0.75,
            },
            ToOverlay::Move {
                slot: 0,
                x: 1.0,
                y: 0.0,
            },
            ToOverlay::Up { slot: 9 },
            ToOverlay::Hint { x: 1.0, y: 0.5 },
            ToOverlay::HintOff,
            ToOverlay::PointerDown { x: 0.5, y: 0.25 },
            ToOverlay::PointerMove { x: 1.0, y: 0.0 },
            ToOverlay::PointerUp,
            ToOverlay::MirrorNoTouch,
            ToOverlay::Gesture { index: 3, step: 2 },
        ] {
            assert_eq!(m.to_string().parse::<ToOverlay>(), Ok(m));
        }
        let g = crate::gesture::Gestures {
            gather_ms: 60,
            shapes: vec![
                crate::gesture::Shape::decode("swipe,3,left,right,0.1500,500,0.0000").unwrap(),
                crate::gesture::Shape::decode("edge,1,down,top-left,0.1000,500,0.0500").unwrap(),
            ],
        };
        for m in [
            ToDaemon::Gestures(g),
            ToDaemon::Gestures(crate::gesture::Gestures::default()),
        ] {
            assert_eq!(m.to_string().parse(), Ok(m));
        }
        assert!("gestures 60 swipe,3".parse::<ToDaemon>().is_err());
        assert!("gestures".parse::<ToDaemon>().is_err());
        assert_eq!("close\n".parse::<ToDaemon>(), Ok(ToDaemon::Close));
        assert_eq!(ToDaemon::Reload.to_string().parse(), Ok(ToDaemon::Reload));
        assert_eq!(ToDaemon::Open.to_string().parse(), Ok(ToDaemon::Open));
        assert_eq!(
            ToDaemon::OpenMirror.to_string().parse(),
            Ok(ToDaemon::OpenMirror)
        );
        assert_eq!(ToDaemon::OpenPad.to_string().parse(), Ok(ToDaemon::OpenPad));
        assert!("open panel".parse::<ToOverlay>().is_err());
        assert!("down 1 x 2".parse::<ToOverlay>().is_err());
        assert!("progress".parse::<ToOverlay>().is_err());
        assert!("hint 0.5".parse::<ToOverlay>().is_err());

        let map = MirrorMap {
            output: "DP-1".into(),
            screen: [0.25, 0.0, 0.5, 1.0],
            target: [0.5, 0.5, 0.25, 0.5],
            button: [0.9, 0.0, 0.1, 0.2],
            pointer: true,
        };
        for m in [ToDaemon::MirrorMap(Some(map)), ToDaemon::MirrorMap(None)] {
            assert_eq!(m.to_string().parse(), Ok(m));
        }
        assert!("mirror-map DP-1 touch 1 2 3".parse::<ToDaemon>().is_err());
        assert!("mirror-map DP-1 0 0 1 1 0 0 1 1 0 0 1 1"
            .parse::<ToDaemon>()
            .is_err());
        assert!("mirror-map 0 0 1 1 0 0 1 1 0 0 1 1"
            .parse::<ToDaemon>()
            .is_err());
        assert!("mirror-map DP-1 touch 0 0 1 1 0 0 1 1 0 0 1 NaN"
            .parse::<ToDaemon>()
            .is_err());
    }

    #[test]
    fn mirror_device_names() {
        assert_eq!(mirror_device_name("DP-1"), "Touchveil mirror DP-1");
        assert_eq!(
            mirror_device_hypr_name("HDMI-A-1"),
            "touchveil-mirror-hdmi-a-1"
        );
        assert_eq!(
            hypr_device_name(TOUCHSCREEN_DEVICE_NAME),
            "touchveil-virtual-touchscreen"
        );
    }

    #[test]
    fn mirror_map() {
        let m = MirrorMap {
            output: "DP-1".into(),
            screen: [0.25, 0.0, 0.5, 1.0],
            target: [0.5, 0.5, 0.25, 0.5],
            button: [0.6, 0.0, 0.1, 0.2],
            pointer: false,
        };
        assert_eq!(m.to_target(0.25, 0.0), (0.5, 0.5));
        assert_eq!(m.to_target(0.5, 0.5), (0.625, 0.75));
        // Outside the picture: clamped to its border.
        assert_eq!(m.to_target(0.0, 2.0), (0.5, 1.0));
        assert!(m.takes(0.3, 0.5));
        assert!(!m.takes(0.1, 0.5)); // in the bar beside the picture
        assert!(!m.takes(0.65, 0.1)); // on the ✕ button
    }
}
