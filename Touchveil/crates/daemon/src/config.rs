use serde::Deserialize;
use std::path::PathBuf;
pub use touchveil_common::{Edge, Trigger};

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Gesture {
    /// Edge or corner in screen coordinates (after `rotate`).
    pub edge: Edge,
    /// Width of the edge strip as a fraction of the screen size (0.01..0.25).
    pub strip_width: f32,
    /// Number of fingers required (1..=slots of the device).
    pub fingers: usize,
    /// Time window in which the finger at the edge waits for the others. 0: no timeout,
    /// the finger waits as long as it rests in the edge strip.
    pub arm_window_ms: u64,
    /// Distance for 100 % progress as a fraction of the screen size.
    pub travel: f32,
    /// From this progress (0..1) on, lifting the fingers opens the overlay.
    pub open_threshold: f32,
    /// A quick flick opens even below `open_threshold`, a quick flick back
    /// cancels.
    pub fling: bool,
}

impl Default for Gesture {
    fn default() -> Self {
        Self {
            edge: Edge::Right,
            strip_width: 0.04,
            fingers: 2,
            arm_window_ms: 0,
            travel: 0.35,
            open_threshold: 0.5,
            fling: true,
        }
    }
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Actions {
    /// Started on open/close, e.g. ["hyprctl","dispatch","workspace","9"].
    pub on_open: Vec<String>,
    pub on_close: Vec<String>,
}

/// From [mirror] the daemon only needs what opens it; the rest belongs to the overlay.
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Mirror {
    /// Monitor to mirror; without any there is no mirror and no mirror gesture.
    pub output: Option<String>,
    /// More monitors the mirror can switch to.
    pub outputs: Vec<String>,
    pub trigger: Trigger,
    /// Edge of the mirror gesture; default: across from [gesture] edge.
    pub edge: Option<Edge>,
    /// Fingers for the mirror gesture; default: [gesture] fingers.
    pub fingers: Option<usize>,
}

/// From [scratchpad] the daemon only needs its gesture; the rest belongs to the overlay.
#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Scratchpad {
    /// Its own edge gesture opens the scratchpad.
    pub gesture: bool,
    /// Edge of the scratchpad gesture; default: the first free one of top, bottom, left,
    /// right.
    pub edge: Option<Edge>,
    /// Fingers for the scratchpad gesture; default: [gesture] fingers.
    pub fingers: Option<usize>,
}

impl Default for Scratchpad {
    fn default() -> Self {
        Self {
            gesture: true,
            edge: None,
            fingers: None,
        }
    }
}

/// [switcher]: the bar with the screen and the touch apps. Its fingers over a touch app
/// belong to the overlay.
#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Switcher {
    /// Its own edge gesture opens the bar.
    pub gesture: bool,
    /// Edge of that gesture; default: bottom, or the first free one.
    pub edge: Option<Edge>,
    /// Fingers for that gesture; default: [gesture] fingers.
    pub fingers: Option<usize>,
}

impl Default for Switcher {
    fn default() -> Self {
        Self {
            gesture: true,
            edge: None,
            fingers: None,
        }
    }
}

/// From [streams] the daemon only needs whether there are touch apps.
#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Streams {
    pub app_mode: bool,
}

impl Default for Streams {
    fn default() -> Self {
        Self { app_mode: true }
    }
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Config {
    /// Part of the touch device's name (see `libinput list-devices`). If not set, the
    /// first touchscreen is picked automatically.
    pub device: Option<String>,
    /// Path of the Unix socket; default: $XDG_RUNTIME_DIR/touchveil.sock
    pub socket: Option<PathBuf>,
    /// Rotation of the touchscreen relative to the screen image (0, 90, 180, 270).
    pub rotate: u16,
    pub gesture: Gesture,
    pub actions: Actions,
    pub mirror: Mirror,
    pub scratchpad: Scratchpad,
    pub switcher: Switcher,
    pub streams: Streams,
    /// Only mirror widgets matter here (their monitors).
    pub widget: Vec<WidgetRef>,
}

/// What the daemon reads of a widget: whether it is a mirror widget with its own monitor.
#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct WidgetRef {
    #[serde(rename = "type")]
    pub kind: String,
    pub output: Option<String>,
}

impl Config {
    /// All monitors the mirror can show: `[mirror] output`, `outputs`, then those of
    /// mirror widgets, without duplicates. Each gets its own mirror device.
    pub fn mirror_outputs(&self) -> Vec<String> {
        let m = &self.mirror;
        let widgets = self
            .widget
            .iter()
            .filter(|w| w.kind == "mirror")
            .filter_map(|w| w.output.clone());
        let mut all: Vec<String> = Vec::new();
        for o in m
            .output
            .iter()
            .cloned()
            .chain(m.outputs.iter().cloned())
            .chain(widgets)
        {
            if !o.is_empty() && !all.contains(&o) {
                all.push(o);
            }
        }
        all
    }

    /// Reads the text of a config file and checks it.
    fn parse(text: &str) -> Result<Self, String> {
        let mut cfg: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        let g = &mut cfg.gesture;
        g.strip_width = g.strip_width.clamp(0.01, 0.25);
        g.travel = g.travel.clamp(0.05, 1.0);
        g.open_threshold = g.open_threshold.clamp(0.05, 1.0);
        g.fingers = g.fingers.max(1);
        if g.arm_window_ms > 0 {
            g.arm_window_ms = g.arm_window_ms.clamp(10, 5000);
        }
        touchveil_common::check_rotation(cfg.rotate)?;
        if let Some(e) = cfg.mirror_gesture_conflict() {
            // Not fatal: the panel keeps working, the overlay shows the same error.
            eprintln!("[mirror] {e}; the mirror gesture is off.");
            cfg.mirror.trigger = Trigger::Button;
        }
        if let Err(e) = cfg.pad_edge() {
            eprintln!("[scratchpad] {e}; the scratchpad gesture is off.");
            cfg.scratchpad.gesture = false;
        }
        if let (true, Err(e)) = (cfg.switcher.gesture, cfg.switcher_edge()) {
            eprintln!("[switcher] {e}; the switcher's gesture is off.");
            cfg.switcher.gesture = false;
        }
        Ok(cfg)
    }

    /// Edge and number of fingers of the mirror gesture, if it is on.
    pub fn mirror_gesture(&self) -> Option<(Edge, usize)> {
        let m = &self.mirror;
        if self.mirror_outputs().is_empty() || m.trigger != Trigger::Edge {
            return None;
        }
        let edge = m.edge.unwrap_or(self.gesture.edge.opposite());
        Some((edge, m.fingers.unwrap_or(self.gesture.fingers).max(1)))
    }

    /// Edge of the scratchpad gesture: its own, or the first free one.
    fn pad_edge(&self) -> Result<Edge, String> {
        let mut taken = vec![self.gesture.edge];
        taken.extend(self.mirror_gesture().map(|(e, _)| e));
        Edge::free(self.scratchpad.edge, &taken)
    }

    /// Edge and number of fingers of the scratchpad gesture, if it is on.
    pub fn pad_gesture(&self) -> Option<(Edge, usize)> {
        let p = &self.scratchpad;
        if !p.gesture {
            return None;
        }
        let edge = self.pad_edge().ok()?;
        Some((edge, p.fingers.unwrap_or(self.gesture.fingers).max(1)))
    }

    fn switcher_edge(&self) -> Result<Edge, String> {
        let mut taken = vec![self.gesture.edge];
        taken.extend(self.mirror_gesture().map(|(e, _)| e));
        taken.extend(self.pad_gesture().map(|(e, _)| e));
        Edge::switcher(self.switcher.edge, &taken)
    }

    /// Edge and number of fingers of the switcher's gesture, if it is on.
    pub fn switcher_gesture(&self) -> Option<(Edge, usize)> {
        let s = &self.switcher;
        if !s.gesture || !self.streams.app_mode {
            return None;
        }
        let edge = self.switcher_edge().ok()?;
        Some((edge, s.fingers.unwrap_or(self.gesture.fingers).max(1)))
    }

    /// The mirror gesture must start at another edge than the panel gesture. Where a
    /// corner and an edge overlap, the corner wins (see the router).
    fn mirror_gesture_conflict(&self) -> Option<String> {
        let (edge, _) = self.mirror_gesture()?;
        (edge == self.gesture.edge)
            .then(|| format!("edge {edge:?} is already the edge of [gesture]; choose another one"))
    }

    pub fn socket_path(&self) -> PathBuf {
        self.socket
            .clone()
            .unwrap_or_else(touchveil_common::default_socket)
    }
}

/// The config file and what was last read from it.
pub struct ConfigFile {
    /// From `--config`; otherwise the usual places are searched.
    path: Option<PathBuf>,
    /// Content that was last read, good or bad (`None`: there was no file).
    text: Option<String>,
    pub cfg: Config,
}

impl ConfigFile {
    pub fn load(path: Option<PathBuf>) -> Result<Self, String> {
        let mut file = Self {
            path,
            text: None,
            cfg: Config::default(),
        };
        match file.find() {
            Some(p) => {
                if !p.is_file() {
                    return Err(format!("{}: file not found", p.display()));
                }
                eprintln!("Config: {}", p.display());
                let err = |e: String| format!("{}: {e}", p.display());
                let text = std::fs::read_to_string(&p).map_err(|e| err(e.to_string()))?;
                file.cfg = Config::parse(&text).map_err(err)?;
                file.text = Some(text);
            }
            None => {
                eprintln!(
                    "No config.toml found (working directory: {}), searched in:",
                    std::env::current_dir()
                        .map(|d| d.display().to_string())
                        .unwrap_or_default()
                );
                for p in touchveil_common::config_candidates() {
                    eprintln!("  {}", p.display());
                }
            }
        }
        Ok(file)
    }

    fn find(&self) -> Option<PathBuf> {
        self.path.clone().or_else(touchveil_common::find_config)
    }

    /// Reads the file again if its content changed; returns whether `cfg` is new. `device`,
    /// `socket` and `rotate` stay as they were at the start. With a mistake in the file (or
    /// without the file) the previous settings stay.
    pub fn refresh(&mut self) -> bool {
        let Some(path) = self.find() else {
            return false;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            return false;
        };
        if self.text.as_ref() == Some(&text) {
            return false;
        }
        let res = Config::parse(&text);
        self.text = Some(text);
        match res {
            Ok(new) => {
                self.cfg = Config {
                    device: self.cfg.device.take(),
                    socket: self.cfg.socket.take(),
                    rotate: self.cfg.rotate,
                    ..new
                };
                eprintln!("Config read again: {}", path.display());
                true
            }
            Err(e) => {
                eprintln!(
                    "{}: {e}; the previous settings stay active.",
                    path.display()
                );
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_example_config_parses() {
        // The example config also contains the overlay sections; they must be ignored.
        let cfg: Config = toml::from_str(include_str!("../../../config.example.toml")).unwrap();
        assert_eq!(cfg.gesture.fingers, 2);
    }

    #[test]
    fn mirror_gesture_defaults_and_conflicts() {
        let parse = |s: &str| toml::from_str::<Config>(s).unwrap();
        // Without a monitor there is no mirror gesture.
        assert_eq!(parse("").mirror_gesture(), None);
        let cfg = parse("[mirror]\noutput = \"DP-1\"\n");
        assert_eq!(cfg.mirror_gesture(), Some((Edge::Left, 2)));
        let cfg = parse("[mirror]\noutput = \"DP-1\"\ntrigger = \"button\"\n");
        assert_eq!(cfg.mirror_gesture(), None);
        let cfg = parse("[mirror]\noutput = \"DP-1\"\nedge = \"top\"\nfingers = 3\n");
        assert_eq!(cfg.mirror_gesture(), Some((Edge::Top, 3)));
        assert!(cfg.mirror_gesture_conflict().is_none());
        let cfg = parse("[mirror]\noutput = \"DP-1\"\nedge = \"right\"\n");
        assert!(cfg.mirror_gesture_conflict().is_some());
        let cfg = parse("[mirror]\noutput = \"DP-1\"\nedge = \"bottom-right\"\n");
        assert!(cfg.mirror_gesture_conflict().is_none());
    }

    #[test]
    fn pad_gesture_takes_a_free_edge() {
        let parse = |s: &str| toml::from_str::<Config>(s).unwrap();
        assert_eq!(parse("").pad_gesture(), Some((Edge::Top, 2)));
        let cfg = parse("[gesture]\nedge = \"top\"\n");
        assert_eq!(cfg.pad_gesture(), Some((Edge::Bottom, 2)));
        let cfg = parse("[mirror]\noutput = \"DP-1\"\nedge = \"top\"\n");
        assert_eq!(cfg.pad_gesture(), Some((Edge::Bottom, 2)));
        let cfg = parse("[scratchpad]\ngesture = false\n");
        assert_eq!(cfg.pad_gesture(), None);
        let cfg = parse("[scratchpad]\nedge = \"bottom-left\"\nfingers = 3\n");
        assert_eq!(cfg.pad_gesture(), Some((Edge::BottomLeft, 3)));
        // Its own edge on the panel's edge: off.
        let cfg = parse("[scratchpad]\nedge = \"right\"\n");
        assert_eq!(cfg.pad_gesture(), None);
    }

    #[test]
    fn switcher_gesture_takes_the_bottom_or_a_free_edge() {
        let parse = |s: &str| toml::from_str::<Config>(s).unwrap();
        assert_eq!(parse("").switcher_gesture(), Some((Edge::Bottom, 2)));
        let bottom = "[gesture]\nedge = \"bottom\"\nfingers = 3\n";
        assert_eq!(parse(bottom).switcher_gesture(), Some((Edge::Left, 3)));
        let cfg = parse("[switcher]\nedge = \"left\"\nfingers = 1\n");
        assert_eq!(cfg.switcher_gesture(), Some((Edge::Left, 1)));
        // The scratchpad has the top; without touch apps there is nothing to switch to.
        for off in [
            "[switcher]\nedge = \"top\"\n",
            "[switcher]\ngesture = false\n",
            "[streams]\napp_mode = false\n",
        ] {
            assert_eq!(parse(off).switcher_gesture(), None, "{off}");
        }
    }

    #[test]
    fn mirror_outputs_from_all_places() {
        let parse = |s: &str| toml::from_str::<Config>(s).unwrap();
        assert!(parse("").mirror_outputs().is_empty());
        let cfg = parse(
            "[mirror]\noutput = \"DP-1\"\noutputs = [\"HDMI-A-1\", \"DP-1\"]\n\
             [[widget]]\ntype = \"mirror\"\noutput = \"DP-2\"\ncol = 1\nrow = 1\n\
             [[widget]]\ntype = \"button\"\nexec = \"x\"\ncol = 2\nrow = 1\n",
        );
        assert_eq!(cfg.mirror_outputs(), ["DP-1", "HDMI-A-1", "DP-2"]);
        // A mirror widget with its own monitor is enough for the gesture.
        let cfg = parse("[[widget]]\ntype = \"mirror\"\noutput = \"DP-2\"\ncol = 1\nrow = 1\n");
        assert_eq!(cfg.mirror_gesture(), Some((Edge::Left, 2)));
    }

    #[test]
    fn config_file_is_read_again() {
        let path =
            std::env::temp_dir().join(format!("touchveil-reload-{}.toml", std::process::id()));
        std::fs::write(&path, "rotate = 90\n").unwrap();
        let mut f = ConfigFile::load(Some(path.clone())).unwrap();
        f.cfg.device = Some("--device".into());
        assert!(!f.refresh(), "nothing changed");

        std::fs::write(&path, "rotate = 180\n[mirror]\noutput = \"DP-1\"\n").unwrap();
        assert!(f.refresh());
        assert_eq!(f.cfg.mirror_gesture(), Some((Edge::Left, 2)));
        // These need a restart.
        assert_eq!(f.cfg.rotate, 90);
        assert_eq!(f.cfg.device.as_deref(), Some("--device"));

        // A mistake or a missing file changes nothing.
        std::fs::write(&path, "[mirror\n").unwrap();
        assert!(!f.refresh());
        std::fs::remove_file(&path).unwrap();
        assert!(!f.refresh());
        assert_eq!(f.cfg.mirror_outputs(), ["DP-1"]);
        assert!(ConfigFile::load(Some(path)).is_err());
    }
}
