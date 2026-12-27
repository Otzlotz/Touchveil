//! Overlay part of the shared config.toml: [overlay], [theme], [grid], [[widget]].
//! Unknown sections (e.g. [gesture] of the daemon) are ignored.

pub use crate::scratchpad::export::Format;
pub use crate::scratchpad::render::Pattern;
use serde::{Deserialize, Deserializer};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
pub use touchveil_common::{Edge, Trigger};

/// Color from "#rgb", "#rgba", "#rrggbb" or "#rrggbbaa".
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color(pub [u8; 4]);

impl Color {
    pub fn parse(s: &str) -> Result<Self, String> {
        let hex = s
            .trim()
            .strip_prefix('#')
            .ok_or_else(|| format!("color \"{s}\": must start with #"))?;
        let digits: Vec<u8> = hex
            .chars()
            .map(|c| c.to_digit(16).map(|d| d as u8))
            .collect::<Option<_>>()
            .ok_or_else(|| format!("color \"{s}\": not a hex number"))?;
        let pair = |i: usize| digits[i] * 16 + digits[i + 1];
        match digits.len() {
            3 | 4 => {
                let a = if digits.len() == 4 {
                    digits[3] * 17
                } else {
                    255
                };
                Ok(Color([digits[0] * 17, digits[1] * 17, digits[2] * 17, a]))
            }
            6 => Ok(Color([pair(0), pair(2), pair(4), 255])),
            8 => Ok(Color([pair(0), pair(2), pair(4), pair(6)])),
            _ => Err(format!(
                "color \"{s}\": expected #rgb, #rrggbb or #rrggbbaa"
            )),
        }
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Color::parse(&s).map_err(serde::de::Error::custom)
    }
}

/// How the edge hint looks while a finger is in the start zone of the gesture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HintStyle {
    /// No hint.
    Off,
    /// Glowing strip in the accent color.
    Glow,
    /// Fog wall that bulges next to the finger and follows the panel.
    #[default]
    Fog,
}

impl<'de> Deserialize<'de> for HintStyle {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // `true`/`false` from before the styles existed stay valid.
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Raw {
            Bool(bool),
            Name(String),
        }
        match Raw::deserialize(d)? {
            Raw::Bool(true) => Ok(HintStyle::Fog),
            Raw::Bool(false) => Ok(HintStyle::Off),
            Raw::Name(n) => match n.as_str() {
                "fog" => Ok(HintStyle::Fog),
                "glow" => Ok(HintStyle::Glow),
                "off" => Ok(HintStyle::Off),
                _ => Err(serde::de::Error::custom(format!(
                    "edge_hint = \"{n}\": expected \"fog\", \"glow\" or \"off\""
                ))),
            },
        }
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Panel {
    /// Monitor (connector name from `hyprctl monitors`). Only needed with several monitors;
    /// read at startup.
    pub monitor: Option<String>,
    /// Heading in the panel ("" hides it, provided close_button = false as well).
    pub title: String,
    /// Size of the panel as a fraction of the screen (1.0 = fullscreen): width when it
    /// comes from the left/right, height for top/bottom.
    #[serde(alias = "width")]
    pub size: f32,
    /// Close button in the header.
    pub close_button: bool,
    /// Button in the header (left of the close button) that opens the layout editor.
    pub edit_button: bool,
    /// A tap next to the panel closes the overlay.
    pub tap_outside_closes: bool,
    /// Show touch points (for testing).
    pub show_touches: bool,
    /// Hint at the edge while a finger is in the start zone of the gesture.
    pub edge_hint: HintStyle,
    /// Bind Touchveil's virtual touchscreen to the touchscreen's monitor (Hyprland), so
    /// passed-on touches land there with several monitors.
    pub bind_touchscreen: bool,
    /// Blur the desktop behind the open overlay (Hyprland layer rule, set at runtime).
    pub veil_blur: bool,
    /// How far (fraction of the panel size) the panel has to be pushed towards the edge
    /// to close (0.05 to 0.9).
    pub swipe_close: f32,
    /// Close after this many seconds without a touch (0 = never).
    pub auto_close_s: u32,
    /// Buttons close the overlay after a tap (can be changed per button with `close`).
    pub close_after_action: bool,
}

impl Default for Panel {
    fn default() -> Self {
        Self {
            monitor: None,
            title: "Touchveil".into(),
            size: 0.45,
            close_button: true,
            edit_button: true,
            tap_outside_closes: true,
            show_touches: false,
            edge_hint: HintStyle::Fog,
            bind_touchscreen: true,
            veil_blur: true,
            swipe_close: 0.25,
            auto_close_s: 0,
            close_after_action: false,
        }
    }
}

#[derive(Deserialize, Clone, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    pub panel: Color,
    /// Dimming behind the panel, 0 to 1.
    pub dim: f32,
    pub text: Color,
    /// Secondary color for the labels of displays and sliders.
    pub muted: Color,
    pub widget: Color,
    pub pressed: Color,
    pub accent: Color,
    pub border: Color,
    pub border_width: f32,
    pub radius: f32,
    pub font_size: f32,
    /// Spacing between widgets.
    pub gap: f32,
    /// Inner padding of the panel.
    pub padding: f32,
    /// Duration of opening, closing and snapping back in ms; 0 turns animations off.
    pub animation_ms: u32,
    /// Color of the dimming behind the panel (its alpha is ignored, `dim` sets it).
    pub dim_color: Color,
    /// Color of the fog wall (`edge_hint = "fog"`).
    pub fog: Color,
    /// Opacity of the fog, 0.3 to 1.4.
    pub fog_density: f32,
    /// Shadow under raised buttons (its alpha sets how strong); fully transparent: none.
    pub shadow: Color,
    /// How far raised buttons stand out, in pixels (0 to 12).
    pub raised: f32,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            panel: Color([0x17, 0x1a, 0x21, 0xf5]),
            dim: 0.55,
            text: Color([0xf2, 0xf2, 0xf7, 0xff]),
            muted: Color([0x9a, 0xa0, 0xad, 0xff]),
            widget: Color([0x25, 0x2a, 0x35, 0xff]),
            pressed: Color([0x3a, 0x41, 0x50, 0xff]),
            accent: Color([0x4d, 0x9f, 0xff, 0xff]),
            border: Color([0xff, 0xff, 0xff, 0x14]),
            border_width: 1.0,
            radius: 14.0,
            font_size: 22.0,
            gap: 12.0,
            padding: 24.0,
            animation_ms: 220,
            dim_color: Color([0, 0, 0, 0xff]),
            fog: Color([0xdf, 0xe6, 0xef, 0xff]),
            fog_density: 0.85,
            shadow: Color([0, 0, 0, 0x40]),
            raised: 3.0,
        }
    }
}

#[derive(Deserialize, Clone, Copy, Debug)]
#[serde(default, deny_unknown_fields)]
pub struct Grid {
    pub columns: u32,
    pub rows: u32,
}

impl Default for Grid {
    fn default() -> Self {
        Self {
            columns: 4,
            rows: 6,
        }
    }
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum Kind {
    /// A tap runs `exec`. Over a touch app (`[[streams.overlay]]`) it can instead press
    /// the app's button `send` (the app hears `button <send> down` / `up`).
    Button {
        #[serde(default)]
        exec: String,
        #[serde(default)]
        send: Option<u32>,
        /// Close the overlay afterwards; if unset, `overlay.close_after_action` applies.
        #[serde(default)]
        close: Option<bool>,
    },
    /// On/off. `state` prints the state (true/1/on/yes) or reports it via exit code 0.
    Toggle {
        on: String,
        off: String,
        #[serde(default)]
        state: Option<String>,
    },
    /// Dragging sets a value, `exec` gets it as {value}. `value` reads the initial value.
    Slider {
        exec: String,
        #[serde(default)]
        value: Option<String>,
        #[serde(default)]
        min: f64,
        #[serde(default = "default_max")]
        max: f64,
        #[serde(default = "default_step")]
        step: f64,
        #[serde(default)]
        unit: String,
    },
    /// Shows the output of `exec`, only updated while the overlay is open.
    Display {
        exec: String,
        #[serde(default = "default_interval")]
        interval_ms: u64,
    },
    /// A bar of segments, one per case; the active case is marked. `state` prints the
    /// current case; tapping a segment runs its `exec`.
    Switch {
        cases: Vec<Case>,
        #[serde(default)]
        state: Option<String>,
        /// Case shown at first when there is no `state` (its value or label).
        #[serde(default)]
        initial: Option<String>,
    },
    /// One or more line graphs of measured values (CPU, temperatures, commands …).
    Graph {
        /// The lines, at least one.
        #[serde(default)]
        series: Vec<Series>,
        /// Time between two samples.
        #[serde(default = "default_interval")]
        interval_ms: u64,
        /// Seconds shown, the newest sample at the right edge.
        #[serde(default = "default_history")]
        history: u32,
        /// Bottom of the scale.
        #[serde(default)]
        min: f64,
        /// Top of the scale; unset: 100 if all lines are percentages, else the largest
        /// value shown.
        #[serde(default)]
        max: Option<f64>,
        /// Unit after the values; empty: that of the first built-in source.
        #[serde(default)]
        unit: String,
    },
    /// Opens the mirror of another monitor (see [mirror]): `output`, or the first one.
    Mirror {
        #[serde(default)]
        output: Option<String>,
    },
    /// Opens the overview of all workspaces (see [workspaces]).
    Workspaces {},
    /// Opens the overview of all windows, most recently used first (see [windows]).
    Windows {},
    /// Opens the list of streams (see [streams]).
    Streams {},
    /// Opens the list of touch apps: programs that show a picture through the Touchveil
    /// SDK and take every finger (see [streams]).
    Touchapps {},
    /// One stream as a live tile; a tap shows it fullscreen. `source` is matched against
    /// the stream's title and name (`*` and `?` allowed); the first match is shown.
    Stream { source: String },
    /// Opens the scratchpad (see [scratchpad]).
    Scratchpad {},
    /// Opens the gallery of the installed apps (see [apps]).
    Apps {},
    /// The volume of the apps through PipeWire (see [volume]): a button that opens the
    /// volume panel, or a live slider of the default output.
    Volume {
        #[serde(default)]
        mode: VolumeMode,
    },
}

/// What a `volume` widget is.
#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum VolumeMode {
    /// A button that opens the volume panel.
    #[default]
    Panel,
    /// A slider of the default output that follows changes made elsewhere.
    Master,
}

/// A line of a graph widget: a built-in `source` or a command that prints a number.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Series {
    /// Built-in source, see `sensors::Source::parse`.
    #[serde(default)]
    pub source: Option<String>,
    /// Command whose output holds the value.
    #[serde(default)]
    pub exec: Option<String>,
    /// Which number of the command's output (1 = the first).
    #[serde(default = "one")]
    pub field: u32,
    #[serde(default)]
    pub label: String,
    /// Color of the line; default: theme.accent for the first, then a fixed palette.
    #[serde(default)]
    pub color: Option<Color>,
    /// Run the command while the overlay is closed too (built-in sources always run).
    #[serde(default)]
    pub always: bool,
}

/// Most lines in one graph.
pub const MAX_SERIES: usize = 6;

fn default_history() -> u32 {
    60
}

fn default_max() -> f64 {
    100.0
}
fn default_step() -> f64 {
    1.0
}
fn default_interval() -> u64 {
    1000
}
fn one() -> u32 {
    1
}

#[derive(Deserialize, Clone, Debug, PartialEq)]
pub struct Widget {
    #[serde(flatten)]
    pub kind: Kind,
    #[serde(default)]
    pub label: String,
    /// Column and row, counted from 1.
    pub col: u32,
    pub row: u32,
    /// Width and height in grid cells.
    #[serde(default = "one")]
    pub w: u32,
    #[serde(default = "one")]
    pub h: u32,
    /// Own accent color instead of theme.accent.
    #[serde(default)]
    pub accent: Option<Color>,
    /// Timeout of this widget's commands in ms (buttons have none).
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    /// Only a second tap within [`CONFIRM_WINDOW`] triggers (button, toggle, switch).
    #[serde(default)]
    pub confirm: bool,
    /// Toggle: the small switch on the right (the tile's color shows the state anyway).
    #[serde(default = "yes")]
    pub indicator: bool,
    /// Picture on the tile: a name in the icon themes, or the path of a PNG or SVG
    /// (toggles and tiles that look like buttons, see [`Widget::icon_allowed`]).
    #[serde(default)]
    pub icon: Option<String>,
    /// Draws the icon as a silhouette in this color (default: its own colors).
    #[serde(default)]
    pub icon_color: Option<Color>,
    /// Own size of the label instead of theme.font_size (the same tiles as `icon`).
    #[serde(default)]
    pub font_size: Option<f32>,
}

/// Smallest and largest `font_size` of a widget.
pub const WIDGET_FONT: (f32, f32) = (8.0, 96.0);

impl Kind {
    /// A tap on it opens another view instead of the panel.
    pub fn opens_view(&self) -> bool {
        matches!(
            self,
            Kind::Mirror { .. }
                | Kind::Workspaces {}
                | Kind::Windows {}
                | Kind::Scratchpad {}
                | Kind::Apps {}
                | Kind::Streams {}
                | Kind::Touchapps {}
                | Kind::Stream { .. }
                | Kind::Volume {
                    mode: VolumeMode::Panel
                }
        )
    }
}

impl Widget {
    /// Toggles and everything drawn like a button take `icon`, `icon_color` and
    /// `font_size`.
    pub fn icon_allowed(&self) -> bool {
        match self.kind {
            Kind::Button { .. }
            | Kind::Toggle { .. }
            | Kind::Mirror { .. }
            | Kind::Workspaces { .. }
            | Kind::Windows { .. }
            | Kind::Scratchpad { .. }
            | Kind::Apps { .. }
            | Kind::Streams { .. }
            | Kind::Touchapps { .. }
            | Kind::Volume {
                mode: VolumeMode::Panel,
            } => true,
            Kind::Volume {
                mode: VolumeMode::Master,
            }
            | Kind::Slider { .. }
            | Kind::Display { .. }
            | Kind::Graph { .. }
            | Kind::Switch { .. }
            | Kind::Stream { .. } => false,
        }
    }

    /// Size of the label; values out of range are limited.
    pub fn label_size(&self, theme: &Theme) -> f32 {
        self.font_size
            .filter(|s| s.is_finite())
            .map_or(theme.font_size, |s| s.clamp(WIDGET_FONT.0, WIDGET_FONT.1))
    }
}

fn yes() -> bool {
    true
}

/// A case of a switch widget: one segment of its bar.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Case {
    /// Compared with the output of `state` (`*` and `?` allowed); default: the label.
    #[serde(default)]
    pub value: Option<String>,
    #[serde(default)]
    pub label: String,
    /// Run when the segment is tapped.
    #[serde(default)]
    pub exec: Option<String>,
    /// Own color of the segment when it is active.
    #[serde(default)]
    pub accent: Option<Color>,
    /// Active when no other case matches (like `default:` of a switch statement).
    #[serde(default)]
    pub default: bool,
}

impl Case {
    /// What `state` is compared with.
    pub fn pattern(&self) -> &str {
        self.value.as_deref().unwrap_or(&self.label)
    }
}

/// The case of a switch that `state` printed: the first whose value matches (exactly
/// or as a pattern with `*` and `?`, ignoring case and surrounding space), else the
/// default case. A default case without its own value is only taken as the default.
pub fn match_case(cases: &[Case], state: &str) -> Option<usize> {
    let state = state.trim();
    cases
        .iter()
        .position(|c| {
            (!c.default || c.value.is_some()) && crate::streams::glob(c.pattern().trim(), state)
        })
        .or_else(|| cases.iter().position(|c| c.default))
}

/// Fewest and most cases of a switch.
pub const SWITCH_CASES: std::ops::RangeInclusive<usize> = 2..=8;

/// How long a widget with `confirm = true` waits for the second tap.
pub const CONFIRM_WINDOW: Duration = Duration::from_secs(3);

/// What a command runs for; determines the default timeout.
#[derive(Clone, Copy, Debug)]
pub enum Purpose {
    /// `state`, `value`: should answer immediately.
    Read,
    /// Command of a display, may e.g. briefly go to the network.
    Display,
    /// `on`/`off` of a toggle.
    Toggle,
    /// `exec` of a slider.
    Slider,
}

impl Widget {
    /// Timeout for a command: the widget's `timeout_ms` or the default.
    pub fn timeout(&self, purpose: Purpose) -> Duration {
        let default_ms = match purpose {
            Purpose::Read | Purpose::Slider => 2_000,
            Purpose::Display | Purpose::Toggle => 5_000,
        };
        Duration::from_millis(self.timeout_ms.unwrap_or(default_ms))
    }
}

/// From [gesture] the overlay needs the edge and strip width (for the edge hint), the
/// fingers (default of custom edge gestures) and `gather_ms` (sent to the daemon with
/// the custom gestures); the rest belongs to the daemon.
#[derive(Deserialize, Clone, Copy, Debug)]
#[serde(default)]
pub struct Gesture {
    pub edge: Edge,
    pub strip_width: f32,
    pub fingers: u32,
    /// How long a new finger waits for more, while `[[gestures]]` away from the edges
    /// are set (milliseconds).
    pub gather_ms: u32,
}

impl Default for Gesture {
    fn default() -> Self {
        Self {
            edge: Edge::default(),
            strip_width: 0.04, // as in the daemon
            fingers: 2,
            gather_ms: 60,
        }
    }
}

/// [mirror]: mirror of (a part of) another monitor, shown fullscreen on the touchscreen.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Mirror {
    /// Monitor to mirror (connector name from `hyprctl monitors`).
    pub output: Option<String>,
    /// Part of that monitor: [x, y, width, height] in its logical pixels; unset = all of it.
    pub region: Option<[i32; 4]>,
    /// Upper limit for frames per second (1 to 240).
    pub fps: u32,
    /// Show the mouse cursor in the mirror.
    pub cursor: bool,
    /// "edge": its own edge gesture opens it (and the widget); "button": only the widget
    /// and the tray menu.
    pub trigger: Trigger,
    /// Edge of the mirror gesture; default: across from [gesture] edge.
    pub edge: Option<Edge>,
    /// Fingers for the mirror gesture; default: [gesture] fingers (read by the daemon).
    pub fingers: Option<u32>,
    /// Largest zoom of the pinch gesture (1 = no zoom, up to 32).
    pub max_zoom: f32,
    /// Zoom of a two-finger double tap (at most `max_zoom`); 0 = off.
    pub double_tap_zoom: f32,
    /// The picture can be pulled past its limits and springs back.
    pub rubber_band: bool,
    /// Panning glides on after the fingers lift.
    pub fling: bool,
    /// Bind the mirror devices to their monitors in Hyprland automatically.
    pub bind: bool,
    /// More monitors to switch between in the mirror. After loading, this holds all of
    /// them (`output` first, then these, then those of mirror widgets).
    pub outputs: Vec<String>,
    /// Ways to switch the mirrored monitor (only with more than one).
    pub switch: Vec<Switch>,
    /// Fingers of the swipe that switches the monitor (3 or more; 2 pinch).
    pub switch_fingers: u32,
    /// How a single finger on the picture reaches the mirrored monitor.
    pub input: Input,
    /// Capture into GPU buffers and draw them as textures (experimental).
    pub dmabuf: bool,
    /// How frames of rotated or flipped monitors are turned upright.
    pub transform: crate::upright::Mode,
}

/// How a single finger on the mirror reaches the mirrored monitor.
#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Input {
    /// As a touch, through the monitor's mirror device.
    #[default]
    Touch,
    /// As a virtual mouse pointer that holds its left button (for apps without touch).
    Pointer,
}

/// A way to switch the mirrored monitor.
#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Switch {
    /// Swipe sideways with `switch_fingers` fingers.
    Swipe,
    /// A button with the monitor's name next to ✕.
    Button,
}

impl Default for Mirror {
    fn default() -> Self {
        Self {
            output: None,
            region: None,
            fps: 30,
            cursor: false,
            trigger: Trigger::Edge,
            edge: None,
            fingers: None,
            max_zoom: 8.0,
            double_tap_zoom: 2.5,
            rubber_band: true,
            fling: true,
            bind: true,
            outputs: Vec::new(),
            switch: vec![Switch::Swipe, Switch::Button],
            switch_fingers: 3,
            input: Input::Touch,
            dmabuf: false,
            transform: crate::upright::Mode::Auto,
        }
    }
}

/// [workspaces]: overview of all workspaces as tiles (needs ext-workspace-v1; pictures of
/// hidden workspaces need Hyprland).
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Workspaces {
    /// Tiles per row (1 to 8).
    pub columns: u32,
    /// Previews per second of each visible tile (0 = only when the overview opens).
    pub refresh: f32,
    /// What a preview shows.
    pub mode: WsMode,
    /// Also list special workspaces (Hyprland's scratchpads).
    pub special: bool,
    /// A button in the mirror view opens the overview.
    pub button: bool,
}

/// What a workspace picture shows.
#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum WsMode {
    /// Windows with wallpaper, panels and other surfaces of the monitor.
    #[default]
    Everything,
    /// Only the workspace's windows.
    Windows,
}

impl Default for Workspaces {
    fn default() -> Self {
        Self {
            columns: 3,
            refresh: 2.0,
            mode: WsMode::Everything,
            special: false,
            button: true,
        }
    }
}

impl Workspaces {
    /// Time between two previews of a tile; `None` = only once.
    pub fn refresh_every(&self) -> Option<Duration> {
        refresh_every(self.refresh)
    }
}

fn refresh_every(per_second: f32) -> Option<Duration> {
    (per_second > 0.0).then(|| Duration::from_secs_f32(1.0 / per_second))
}

/// [windows]: overview of all windows as tiles, like Alt+Tab (needs ext-foreign-toplevel-list-v1;
/// previews need the toplevel image capture source, the order and switching need Hyprland).
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Windows {
    /// Tiles per row (1 to 8).
    pub columns: u32,
    /// Previews per second of each visible tile (0 = only when the overview opens).
    pub refresh: f32,
    /// Order of the tiles.
    pub order: WinOrder,
    /// What a tap on a tile does.
    pub tap: WinTap,
}

/// Order of the window tiles.
#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum WinOrder {
    /// Most recently used first, like Alt+Tab.
    #[default]
    Recent,
    /// By monitor and workspace.
    Workspace,
}

/// What a tap on a window tile does.
#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum WinTap {
    /// Show the window live first; "Switch" then focuses it or moves it to a monitor.
    #[default]
    Preview,
    /// Focus the window right away (Hyprland shows its workspace), like Alt+Tab.
    Switch,
}

impl Default for Windows {
    fn default() -> Self {
        Self {
            columns: 3,
            refresh: 2.0,
            order: WinOrder::Recent,
            tap: WinTap::Preview,
        }
    }
}

impl Windows {
    /// Time between two previews of a tile; `None` = only once.
    pub fn refresh_every(&self) -> Option<Duration> {
        refresh_every(self.refresh)
    }
}

/// [scratchpad]: one note that always stays, drawn with the fingers, exported on demand.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Scratchpad {
    /// Folder for the exports; "" = `<Documents>/Touchveil` (`XDG_DOCUMENTS_DIR`).
    pub dir: String,
    /// The export popup's choice until another is picked there, by its first format (the
    /// pick is kept in `scratchpad.export.json` next to the note).
    pub export: Vec<Format>,
    /// Color of the canvas (also the background of the exports).
    pub background: Color,
    /// Pattern on the canvas (only on screen).
    pub pattern: Pattern,
    /// Colors to pick from for pen, marker and shapes.
    pub colors: Vec<Color>,
    /// A freehand line held still at its end for a moment becomes a clean shape.
    pub snap_shapes: bool,
    /// Warning when the note no longer fits well into the picked export: Markdown (every
    /// issue) or PDF (size only). Never for PNG.
    pub md_warning: bool,
    /// "Open scratchpad" in the tray menu.
    pub tray: bool,
    /// Its own edge gesture opens it (read by the daemon too).
    pub gesture: bool,
    /// Edge of that gesture; default: the first free one of top, bottom, left, right.
    pub edge: Option<Edge>,
    /// Fingers for that gesture; default: [gesture] fingers (read by the daemon).
    pub fingers: Option<u32>,
    /// Font family of text boxes; "" = the system's sans-serif font (fontconfig).
    pub font: String,
    /// Folders the file picker shows (pictures and text files to insert).
    pub pick_dirs: Vec<String>,
    /// Swiping sideways with `page_fingers` fingers turns pages.
    pub page_swipe: bool,
    /// Fingers for turning pages (3 or more; two fingers move and zoom).
    pub page_fingers: u32,
    /// Monitor a screenshot is taken of: "focused" (Hyprland's focused monitor), "touch"
    /// (the overlay's own) or a connector name.
    pub screenshot_output: String,
    /// Draw the mouse pointer into screenshots.
    pub screenshot_cursor: bool,
    /// "Screenshot" in the picture popup.
    pub screenshot_button: bool,
    /// "Screenshot to scratchpad" in the tray menu.
    pub screenshot_tray: bool,
    /// Also keep every screenshot as PNG in this folder; "" = no.
    pub screenshot_dir: String,
}

impl Default for Scratchpad {
    fn default() -> Self {
        let c = |s: &str| Color::parse(s).unwrap_or(Color([255; 4]));
        Self {
            dir: String::new(),
            export: vec![Format::Md, Format::Svg],
            background: c("#1e1f24"),
            pattern: Pattern::Dots,
            colors: [
                "#f2f2f7", "#ff6b6b", "#ffd166", "#06d6a0", "#4dabf7", "#b197fc",
            ]
            .into_iter()
            .map(c)
            .collect(),
            snap_shapes: true,
            md_warning: true,
            tray: true,
            gesture: true,
            edge: None,
            fingers: None,
            font: String::new(),
            pick_dirs: ["~/Pictures", "~/Downloads", "~/Documents"]
                .map(String::from)
                .to_vec(),
            page_swipe: true,
            page_fingers: 3,
            screenshot_output: "focused".into(),
            screenshot_cursor: false,
            screenshot_button: true,
            screenshot_tray: true,
            screenshot_dir: String::new(),
        }
    }
}

/// [apps]: gallery of the installed apps (their desktop entries), started with a double tap.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Apps {
    /// Rows of icons (2 to 5); + and - change it while the gallery is open.
    pub rows: u32,
    /// Before starting, ask on which workspace (needs Hyprland).
    pub ask_workspace: bool,
    /// Close the overlay once an app is started.
    pub close_after_launch: bool,
    /// Runs `Terminal=true` apps; the app's command is appended. Empty: `xdg-terminal-exec`
    /// if installed, else `$TERMINAL -e`, else a terminal that is installed. Also for
    /// "Edit config" in the tray.
    pub terminal: String,
    /// Put in front of every command, e.g. `uwsm app --`.
    pub prefix: String,
    /// Desktop file ids (`firefox` or `firefox.desktop`) shown first and under ★.
    pub favorites: Vec<String>,
    /// Desktop file ids to leave out.
    pub hide: Vec<String>,
    /// A bar with the main categories to filter by.
    pub categories: bool,
    /// Small icons on a folder tile: 4 (two by two) or 9 (three by three).
    pub folder_preview: u32,
    /// How strongly the accent color tints the gallery's background while editing the
    /// folders (0 = not at all, up to 0.5).
    pub edit_tint: f32,
    /// Folders of apps (`[[apps.folder]]`), shown as tiles in "All". Dragging an app onto
    /// another in the gallery creates and fills them; the overlay writes them back here.
    pub folder: Vec<Folder>,
}

/// A folder of the app gallery.
#[derive(Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Folder {
    pub name: String,
    /// Desktop file ids, in this order.
    pub apps: Vec<String>,
}

impl Default for Apps {
    fn default() -> Self {
        Self {
            rows: 3,
            ask_workspace: true,
            close_after_launch: true,
            terminal: String::new(),
            prefix: String::new(),
            favorites: Vec::new(),
            hide: Vec::new(),
            categories: true,
            folder_preview: 9,
            edit_tint: 0.12,
            folder: Vec::new(),
        }
    }
}

/// `name` (or "Folder" if empty), with " 2", " 3", ... if it is taken.
pub fn unique_name(name: &str, taken: &[String]) -> String {
    let base = if name.is_empty() { "Folder" } else { name };
    if !taken.iter().any(|t| t == base) {
        return base.to_string();
    }
    (2..)
        .map(|i| format!("{base} {i}"))
        .find(|n| !taken.contains(n))
        .unwrap_or_default()
}

/// Writes the gallery's folders into the config file as `[[apps.folder]]`, leaving the
/// rest of the file (comments included) as it is.
pub fn save_folders(path: &Path, folders: &[Folder]) -> Result<(), String> {
    use toml_edit::{value, Array, ArrayOfTables, Item, Table};
    edit_apps(path, |apps| {
        if folders.is_empty() {
            apps.remove("folder");
        } else {
            let mut aot = ArrayOfTables::new();
            for f in folders {
                let mut t = Table::new();
                t.insert("name", value(f.name.as_str()));
                let ids: Array = f.apps.iter().map(String::as_str).collect();
                t.insert("apps", value(ids));
                aot.push(t);
            }
            apps.insert("folder", Item::ArrayOfTables(aot));
        }
    })
}

/// Writes `[streams] always_show` (touch apps shown without asking) into the config file,
/// keeping a comment behind the old value and the rest of the file as it is.
pub fn save_always_show(path: &Path, patterns: &[String]) -> Result<(), String> {
    edit_doc(path, None, false, |doc| {
        let streams = section(doc, "streams")?;
        let list: toml_edit::Array = patterns.iter().map(String::as_str).collect();
        set_keeping_comment(streams, "always_show", toml_edit::Value::Array(list));
        Ok(())
    })
}

/// Writes `[mirror] output` into the config file. The line that is commented out in the
/// example (`# output = "DP-1"`) becomes the setting; the rest of the file stays as it is.
pub fn save_mirror_output(path: &Path, output: &str) -> Result<(), String> {
    edit_doc(path, None, false, |doc| {
        if let Some(text) = uncomment_mirror_output(&doc.to_string(), output) {
            if let Ok(new) = text.parse() {
                *doc = new;
            }
        }
        set_keeping_comment(section(doc, "mirror")?, "output", output.into());
        Ok(())
    })
}

/// `text` with the commented out `output` of `[mirror]` set to `output`; without such a
/// line, it is added below the header. `None` if there is no `[mirror]`, or it is set already.
fn uncomment_mirror_output(text: &str, output: &str) -> Option<String> {
    let is_output = |l: &str| {
        let rest = l.trim_start().strip_prefix("output");
        rest.is_some_and(|r| r.trim_start().starts_with('='))
    };
    let mut lines: Vec<String> = text.split('\n').map(String::from).collect();
    let head = lines.iter().position(|l| {
        l.trim_start()
            .strip_prefix("[mirror]")
            .is_some_and(|r| r.trim().is_empty() || r.trim_start().starts_with('#'))
    })?;
    let len = lines[head + 1..]
        .iter()
        .position(|l| l.trim_start().starts_with('['))
        .unwrap_or(lines.len() - head - 1);
    let body = head + 1..head + 1 + len;
    if lines[body.clone()].iter().any(|l| is_output(l)) {
        return None;
    }
    let new = format!("output = {}", toml_edit::Value::from(output));
    let commented = body.clone().find(|&i| {
        let l = lines[i].trim_start().strip_prefix('#');
        l.is_some_and(is_output)
    });
    match commented {
        Some(i) => {
            // The explanation behind it stays in its column.
            let old = lines[i].clone();
            let after = old.find('=').map_or("", |at| &old[at + 1..]);
            lines[i] = match after.find('#') {
                Some(at) => {
                    let column = old.len() - after.len() + at;
                    format!("{new:<w$} {}", &after[at..], w = column.saturating_sub(1))
                }
                None => new,
            };
        }
        None => lines.insert(head + 1, new),
    }
    Some(lines.join("\n"))
}

/// Writes the gallery's number of rows into the config file as `[apps] rows`, keeping a
/// comment behind the old value and the rest of the file as it is.
pub fn save_rows(path: &Path, rows: u32) -> Result<(), String> {
    edit_apps(path, |apps| {
        set_keeping_comment(apps, "rows", toml_edit::Value::from(i64::from(rows)))
    })
}

/// Changes the `[apps]` table of the config file (created if missing), checks that the
/// result is still a valid config and replaces the file with it.
fn edit_apps(path: &Path, edit: impl FnOnce(&mut toml_edit::Table)) -> Result<(), String> {
    edit_doc(path, None, false, |doc| {
        let apps = section(doc, "apps")?;
        edit(apps);
        Ok(())
    })
}

/// `[name]` of the document, created (without a header of its own while empty) if missing.
fn section<'a>(
    doc: &'a mut toml_edit::DocumentMut,
    name: &str,
) -> Result<&'a mut toml_edit::Table, String> {
    use toml_edit::{Item, Table};
    doc.entry(name)
        .or_insert_with(|| {
            let mut t = Table::new();
            t.set_implicit(true);
            Item::Table(t)
        })
        .as_table_mut()
        .ok_or_else(|| format!("[{name}] is not a table"))
}

/// Sets `key` of `table` to `new`, keeping the spacing and a comment behind the old value.
fn set_keeping_comment(table: &mut toml_edit::Table, key: &str, new: toml_edit::Value) {
    match table.get_mut(key).and_then(|i| i.as_value_mut()) {
        Some(v) => {
            let decor = v.decor().clone();
            *v = new;
            *v.decor_mut() = decor;
        }
        None => {
            table.insert(key, toml_edit::Item::Value(new));
        }
    }
}

/// Edits the config file as a TOML document, checks that the result is still a valid
/// config and replaces the file with it. With `base`, the file must still read exactly
/// like that (else nothing is written); with `backup`, the old file is kept as
/// `config.toml.bak`.
fn edit_doc(
    path: &Path,
    base: Option<&str>,
    backup: bool,
    edit: impl FnOnce(&mut toml_edit::DocumentMut) -> Result<(), String>,
) -> Result<(), String> {
    use toml_edit::DocumentMut;
    let err = |e: String| format!("{}: {e}", path.display());
    // A link (dotfiles) stays one.
    let path = &path.canonicalize().map_err(|e| err(e.to_string()))?;
    let text = std::fs::read_to_string(path).map_err(|e| err(e.to_string()))?;
    if base.is_some_and(|b| b != text) {
        return Err(err("changed by something else in the meantime".into()));
    }
    let mut doc: DocumentMut = text
        .parse()
        .map_err(|e: toml_edit::TomlError| err(e.to_string()))?;
    edit(&mut doc).map_err(err)?;
    let out = doc.to_string();
    if out == text {
        return Ok(());
    }
    Config::parse(&out).map_err(err)?;
    if backup {
        std::fs::copy(path, path.with_extension("toml.bak")).map_err(|e| err(e.to_string()))?;
    }
    // Copying keeps the permissions; renaming never shows a reader half a file.
    let tmp = path.with_extension("toml.tmp");
    std::fs::copy(path, &tmp)
        .and_then(|_| std::fs::write(&tmp, out))
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| err(e.to_string()))
}

/// Writes the result of the layout editor into the config file: the place of every
/// `[[widget]]` (deleted ones are removed), `[grid]` and `[overlay] size` where they
/// changed from `old`. Everything else, comments included, stays as it is. `base` is the
/// file as it was when the editor opened; if it has changed since, nothing is written.
pub fn save_layout(
    path: &Path,
    base: &str,
    old: &crate::editor::State,
    new: &crate::editor::State,
) -> Result<(), String> {
    use toml_edit::{ArrayOfTables, Item, Value};
    let int = |v: u32| Value::from(i64::from(v));
    // The widgets as the file had them, to see which keys the editor changed.
    let orig: Vec<toml::Table> = toml::from_str::<toml::Table>(base)
        .ok()
        .and_then(|t| t.get("widget").and_then(|w| w.as_array()).cloned())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|v| v.as_table().cloned())
        .collect();
    let first = old.places.len();
    edit_doc(path, Some(base), true, |doc| {
        if !new.places.is_empty() {
            let place_keys = |t: &mut toml_edit::Table, p: &crate::editor::Place| {
                set_keeping_comment(t, "col", int(p.col));
                set_keeping_comment(t, "row", int(p.row));
                for (key, v) in [("w", p.w), ("h", p.h)] {
                    if v != 1 || t.contains_key(key) {
                        set_keeping_comment(t, key, int(v));
                    }
                }
            };
            let widgets = doc
                .entry("widget")
                .or_insert(Item::ArrayOfTables(ArrayOfTables::new()))
                .as_array_of_tables_mut()
                .ok_or("widget is not [[widget]]")?;
            if widgets.len() != first || orig.len() != first {
                return Err("the widgets changed in the meantime".into());
            }
            for (i, was) in orig.iter().enumerate() {
                let (Some(p), Some(t)) = (&new.places[i], widgets.get_mut(i)) else {
                    continue;
                };
                if let Some(Some(data)) = new.data.get(i) {
                    let keys: std::collections::BTreeSet<&String> =
                        was.keys().chain(data.keys()).collect();
                    for k in keys {
                        if crate::widget_form::PLACE_KEYS.contains(&k.as_str())
                            || was.get(k) == data.get(k)
                        {
                            continue;
                        }
                        match data.get(k) {
                            Some(v) => set_keeping_comment(t, k, to_edit(v, true)),
                            None => {
                                t.remove(k);
                            }
                        }
                    }
                }
                place_keys(t, p);
            }
            // New widgets go to the end.
            for i in first..new.places.len() {
                let (Some(p), Some(Some(data))) = (&new.places[i], new.data.get(i)) else {
                    continue;
                };
                let mut t = toml_edit::Table::new();
                for k in widget_key_order(data) {
                    if let Some(v) = data.get(&k) {
                        t.insert(&k, Item::Value(to_edit(v, true)));
                    }
                }
                place_keys(&mut t, p);
                t.decor_mut().set_prefix("\n");
                widgets.push(t);
            }
            let removed: Vec<usize> = (0..first).filter(|&i| new.places[i].is_none()).collect();
            let mut trailing = String::new();
            for &i in removed.iter().rev() {
                // Comments right above a widget belong to it; a paragraph before them
                // (separated by a blank line) stays, in front of the next widget.
                let prefix = widgets
                    .get(i)
                    .and_then(|t| t.decor().prefix())
                    .and_then(|p| p.as_str())
                    .unwrap_or("")
                    .to_string();
                let keep = kept_paragraphs(&prefix);
                widgets.remove(i);
                if keep.is_empty() {
                    continue;
                }
                match widgets.get_mut(i) {
                    Some(next) => {
                        let own = next
                            .decor()
                            .prefix()
                            .and_then(|p| p.as_str())
                            .unwrap_or("")
                            .to_string();
                        // One blank line between them is enough.
                        let own = own.trim_start_matches('\n');
                        next.decor_mut().set_prefix(format!("{keep}{own}"));
                    }
                    None => trailing = format!("{keep}{trailing}"),
                }
            }
            if widgets.is_empty() {
                doc.remove("widget");
            }
            if !trailing.is_empty() {
                let rest = doc.trailing().as_str().unwrap_or("").to_string();
                doc.set_trailing(format!("{trailing}{rest}"));
            }
        }
        if (new.columns, new.rows) != (old.columns, old.rows) {
            let grid = section(doc, "grid")?;
            set_keeping_comment(grid, "columns", int(new.columns));
            set_keeping_comment(grid, "rows", int(new.rows));
        }
        if new.size != old.size {
            let overlay = section(doc, "overlay")?;
            // `width` is the old name of `size`.
            let key = if !overlay.contains_key("size") && overlay.contains_key("width") {
                "width"
            } else {
                "size"
            };
            let size = (f64::from(new.size) * 100.0).round() / 100.0;
            set_keeping_comment(overlay, key, Value::from(size));
        }
        Ok(())
    })
}

/// Keys of a new widget in a readable order: type, label, the fields in the order of
/// the form, its list, then anything else.
fn widget_key_order(t: &toml::Table) -> Vec<String> {
    let mut keys: Vec<String> = vec!["type".into(), "label".into()];
    if let Some(info) = crate::widget_form::info(crate::widget_form::type_of(t)) {
        keys.extend(info.fields.iter().map(|f| f.key.to_string()));
        keys.extend(info.list.map(|l| l.key.to_string()));
    }
    let mut rest: Vec<String> = t.keys().filter(|k| !keys.contains(k)).cloned().collect();
    rest.retain(|k| !crate::widget_form::PLACE_KEYS.contains(&k.as_str()));
    keys.extend(rest);
    keys.retain(|k| t.contains_key(k));
    keys
}

/// A value for `toml_edit`. With `lines`, an array of tables is written one table per
/// line, like `cases = [\n  { ... },\n]`.
fn to_edit(v: &toml::Value, lines: bool) -> toml_edit::Value {
    use toml_edit::{Array, InlineTable, Value};
    match v {
        toml::Value::String(s) => Value::from(s.as_str()),
        toml::Value::Integer(i) => Value::from(*i),
        toml::Value::Float(f) => Value::from(*f),
        toml::Value::Boolean(b) => Value::from(*b),
        toml::Value::Datetime(d) => d
            .to_string()
            .parse()
            .unwrap_or_else(|_| Value::from(d.to_string())),
        toml::Value::Array(a) => {
            let tables = !a.is_empty() && a.iter().all(toml::Value::is_table);
            let mut out: Array = a.iter().map(|v| to_edit(v, false)).collect();
            out.fmt();
            if lines && tables {
                for v in out.iter_mut() {
                    v.decor_mut().set_prefix("\n  ");
                    v.decor_mut().set_suffix("");
                }
                out.set_trailing_comma(true);
                out.set_trailing("\n");
            }
            Value::Array(out)
        }
        toml::Value::Table(t) => {
            let mut out = InlineTable::new();
            for (k, v) in t {
                out.insert(k, to_edit(v, false));
            }
            out.fmt();
            Value::InlineTable(out)
        }
    }
}

/// What stays of the text above a deleted widget's header: everything up to the last
/// blank line; the comment lines directly above the header go with the widget.
fn kept_paragraphs(prefix: &str) -> &str {
    let lines: Vec<&str> = prefix.split_inclusive('\n').collect();
    let mut cut = lines.len();
    while cut > 0 && lines[cut - 1].trim_start().starts_with('#') {
        cut -= 1;
    }
    let end: usize = lines[..cut].iter().map(|l| l.len()).sum();
    let kept = &prefix[..end];
    if kept.trim().is_empty() {
        ""
    } else {
        kept
    }
}

fn clamp_refresh(r: f32) -> f32 {
    if r.is_finite() {
        r.clamp(0.0, 30.0)
    } else {
        2.0
    }
}

/// [streams]: live pictures that other programs send through PipeWire.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Streams {
    /// "Open streams" in the tray menu.
    pub tray: bool,
    /// Only list streams whose title or name matches one of these patterns (`*`, `?`);
    /// empty = all.
    pub include: Vec<String>,
    /// Never list streams whose title or name matches one of these patterns.
    pub exclude: Vec<String>,
    /// Also list webcams (their light goes on while a tile or the stream is shown).
    pub cameras: bool,
    /// Tiles per row in the list (1 to 8).
    pub columns: u32,
    /// Frames per second of the previews in the list and of stream widgets (1 to 30).
    pub tile_fps: f32,
    /// Upper limit for frames per second of a stream shown fullscreen (1 to 240).
    pub fps: u32,
    /// Also take GPU buffers (DMA-BUF) and import them on the GPU (experimental). Needed
    /// for senders that only offer DMA-BUF.
    pub dmabuf: bool,
    /// Streams that call themselves touch apps (`touchveil.mode = app`) are listed under
    /// "Touch apps" and take every finger directly. Off: they are plain streams.
    pub app_mode: bool,
    /// A touch app that asks to be shown (`touchveil.show = ask`) gets a dialog box.
    pub ask: bool,
    /// Touch apps (title or name patterns) shown without asking.
    pub always_show: Vec<String>,
    /// "Open touch apps" in the tray menu.
    pub touchapps_tray: bool,
    /// What the panel gesture does over a touch app.
    pub panel: AppPanel,
    /// What a finger next to the panel does while it lies over a touch app.
    pub panel_outside: AppOutside,
    /// Widgets over touch apps, per app (`[[streams.overlay]]`).
    pub overlay: Vec<StreamOverlay>,
}

/// What the panel gesture does over a touch app.
#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AppPanel {
    /// The panel lies over the app, which stays shown and running.
    #[default]
    Over,
    /// The app is left for the panel (and told that it is hidden).
    Leave,
}

/// What a finger next to the panel does while the panel lies over a touch app.
#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AppOutside {
    /// A tap closes the panel.
    #[default]
    Close,
    /// It goes to the app, and the panel stays.
    App,
}

/// `[[streams.overlay]]`: widgets that lie over a touch app shown fullscreen, on a grid of
/// their own over the whole touchscreen. The app does not know about them; its fingers
/// do not reach the picture where they are.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct StreamOverlay {
    /// Title or name pattern of the touch app (`*` and `?`, case ignored); the first
    /// overlay that matches is used.
    #[serde(rename = "match")]
    pub pattern: String,
    /// Grid over the whole touchscreen (1 to 32 each).
    pub columns: u32,
    pub rows: u32,
    /// Opacity of the widgets (0.2 to 1), so that the picture shows through.
    pub opacity: f32,
    pub widget: Vec<Widget>,
}

impl Default for StreamOverlay {
    fn default() -> Self {
        Self {
            pattern: String::new(),
            columns: 8,
            rows: 5,
            opacity: 0.85,
            widget: Vec::new(),
        }
    }
}

/// Widget numbers from here on are widgets of `[[streams.overlay]]`, all overlays one
/// after the other (`Config::widget_at`); below are the panel's.
pub const OVERLAY_WIDGETS: usize = 1 << 20;

impl Default for Streams {
    fn default() -> Self {
        Self {
            tray: true,
            include: Vec::new(),
            exclude: Vec::new(),
            cameras: false,
            columns: 3,
            tile_fps: 5.0,
            fps: 60,
            dmabuf: false,
            app_mode: true,
            ask: true,
            always_show: Vec::new(),
            touchapps_tray: true,
            panel: AppPanel::default(),
            panel_outside: AppOutside::default(),
            overlay: Vec::new(),
        }
    }
}

/// [switcher]: the bar with the screen and the touch apps.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Switcher {
    /// Its own edge gesture opens it, over a touch app and with the overlay closed.
    pub gesture: bool,
    /// Edge of that gesture; default: bottom, or the first free one if another gesture
    /// has the bottom.
    pub edge: Option<Edge>,
    /// Fingers with the overlay closed; default: [gesture] fingers (read by the daemon).
    pub fingers: Option<u32>,
    /// Fingers over a touch app (1 to 10).
    pub app_fingers: u32,
}

impl Default for Switcher {
    fn default() -> Self {
        Self {
            gesture: true,
            edge: None,
            fingers: None,
            app_fingers: 1,
        }
    }
}

/// [volume]: the volume panel (every app's volume through PipeWire).
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Volume {
    /// "Volume" in the tray menu.
    pub tray: bool,
    /// Top of the sliders in percent (100 to 150; above 100 boosts).
    pub max: u32,
    /// Also show the output devices besides the default one.
    pub outputs: bool,
    /// Also show microphones and the apps that record.
    pub inputs: bool,
    /// Never list apps or devices whose name matches one of these patterns (`*`, `?`).
    pub exclude: Vec<String>,
}

impl Default for Volume {
    fn default() -> Self {
        Self {
            tray: true,
            max: 100,
            outputs: true,
            inputs: false,
            exclude: Vec::new(),
        }
    }
}

/// [keyboard]: typing into text boxes with the real keyboard.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Keyboard {
    /// Held keys repeat in text boxes (scratchpad text, editor fields).
    pub repeat: bool,
    /// Repeats per second; 0: Hyprland's `input:repeat_rate`.
    pub repeat_rate: u32,
    /// Milliseconds before the first repeat; 0: Hyprland's `input:repeat_delay`.
    pub repeat_delay: u32,
}

impl Default for Keyboard {
    fn default() -> Self {
        Self {
            repeat: true,
            repeat_rate: 0,
            repeat_delay: 0,
        }
    }
}

/// [warnings]: how warning cards (config errors and the like) go away.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Warnings {
    /// How a warning goes away.
    pub dismiss: Dismiss,
    /// Seconds until a warning fades out by itself (`dismiss = "fade"`).
    pub fade_after: f32,
    /// Leave a small yellow "!" in the bottom corner on the overlay's side that brings
    /// dismissed warnings back.
    pub badge: bool,
}

/// How a warning card goes away.
#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Dismiss {
    /// Only by pushing it away with a finger.
    Swipe,
    /// It fades out by itself after `fade_after` seconds, or earlier when pushed away.
    #[default]
    Fade,
}

impl Default for Warnings {
    fn default() -> Self {
        Self {
            dismiss: Dismiss::Fade,
            fade_after: 6.0,
            badge: true,
        }
    }
}

impl Streams {
    /// Whether a stream is a touch app (listed under "Touch apps", not under "Streams").
    pub fn is_app(&self, s: &crate::streams::Source) -> bool {
        self.app_mode && s.touch_app
    }

    /// Whether a touch app is listed under "Touch apps".
    pub fn shows_app(&self, s: &crate::streams::Source) -> bool {
        self.is_app(s) && !self.exclude.iter().any(|p| s.matches(p))
    }

    /// Whether a touch app is shown without asking.
    pub fn always(&self, s: &crate::streams::Source) -> bool {
        self.always_show.iter().any(|p| s.matches(p))
    }

    /// The overlay (`[[streams.overlay]]`) of a touch app: its index.
    pub fn overlay_for(&self, s: &crate::streams::Source) -> Option<usize> {
        self.overlay.iter().position(|o| s.matches(&o.pattern))
    }

    /// Numbers of the widgets of overlay `k` (see [`OVERLAY_WIDGETS`]).
    pub fn overlay_widgets(&self, k: usize) -> std::ops::Range<usize> {
        let start: usize = self.overlay.iter().take(k).map(|o| o.widget.len()).sum();
        let n = self.overlay.get(k).map_or(0, |o| o.widget.len());
        OVERLAY_WIDGETS + start..OVERLAY_WIDGETS + start + n
    }

    /// Whether a stream is listed under "Streams".
    pub fn shows(&self, s: &crate::streams::Source) -> bool {
        !self.is_app(s)
            && (self.cameras || !s.camera)
            && (self.include.is_empty() || self.include.iter().any(|p| s.matches(p)))
            && !self.exclude.iter().any(|p| s.matches(p))
    }
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Config {
    pub socket: Option<PathBuf>,
    pub gesture: Gesture,
    pub overlay: Panel,
    pub theme: Theme,
    pub grid: Grid,
    pub mirror: Mirror,
    pub workspaces: Workspaces,
    pub windows: Windows,
    pub streams: Streams,
    pub scratchpad: Scratchpad,
    pub switcher: Switcher,
    pub warnings: Warnings,
    pub keyboard: Keyboard,
    pub volume: Volume,
    pub apps: Apps,
    pub widget: Vec<Widget>,
    /// Custom gestures; checked separately (a bad one only turns itself off).
    pub gestures: Vec<crate::gestures::CustomGesture>,
}

impl Config {
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut cfg: Config = toml::from_str(text).map_err(|e| e.to_string())?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// Checks and clamps the values like reading the file does.
    pub fn check(&mut self) -> Result<(), String> {
        self.validate()
    }

    /// Custom gestures that can be used, and why the others are off.
    pub fn custom_gestures(&self) -> (Vec<crate::gestures::Ready>, Vec<String>) {
        let mut taken: crate::gestures::Taken = vec![(self.gesture.edge, "[gesture]")];
        let m = &self.mirror;
        if m.output.is_some() && m.trigger == Trigger::Edge {
            taken.push((m.edge.unwrap_or(self.gesture.edge.opposite()), "[mirror]"));
        }
        let pad = &self.scratchpad;
        if pad.gesture {
            let edges: Vec<Edge> = taken.iter().map(|t| t.0).collect();
            if let Ok(e) = Edge::free(pad.edge, &edges) {
                taken.push((e, "[scratchpad]"));
            }
        }
        let fingers = u8::try_from(self.gesture.fingers).unwrap_or(2);
        crate::gestures::compile(&self.gestures, fingers, &taken)
    }

    fn validate(&mut self) -> Result<(), String> {
        let g = &mut self.grid;
        g.columns = g.columns.clamp(1, 32);
        g.rows = g.rows.clamp(1, 32);
        let p = &mut self.overlay;
        p.size = within(p.size, 0.1, 1.0, 0.45);
        p.swipe_close = within(p.swipe_close, 0.05, 0.9, 0.25);
        p.auto_close_s = p.auto_close_s.min(3600);
        // Sizes that cannot be drawn (negative, huge, nan) would end the overlay.
        let (t, d) = (&mut self.theme, Theme::default());
        t.dim = within(t.dim, 0.0, 1.0, d.dim);
        t.font_size = within(t.font_size, WIDGET_FONT.0, WIDGET_FONT.1, d.font_size);
        t.gap = within(t.gap, 0.0, 200.0, d.gap);
        t.padding = within(t.padding, 0.0, 300.0, d.padding);
        t.radius = within(t.radius, 0.0, 500.0, d.radius);
        t.border_width = within(t.border_width, 0.0, 50.0, d.border_width);
        self.theme.animation_ms = self.theme.animation_ms.min(2_000);
        self.theme.fog_density = if self.theme.fog_density.is_finite() {
            self.theme.fog_density.clamp(0.3, 1.4)
        } else {
            0.85
        };
        self.theme.raised = if self.theme.raised.is_finite() {
            self.theme.raised.clamp(0.0, 12.0)
        } else {
            3.0
        };
        self.gesture.strip_width = self.gesture.strip_width.clamp(0.01, 0.25);
        self.gesture.gather_ms = self.gesture.gather_ms.min(500);
        self.gesture.fingers = self.gesture.fingers.clamp(1, 10);
        self.volume.max = self.volume.max.clamp(100, 150);
        let k = &mut self.keyboard;
        k.repeat_rate = k.repeat_rate.min(100);
        k.repeat_delay = k.repeat_delay.min(5_000);
        let w = &mut self.warnings;
        w.fade_after = if w.fade_after.is_finite() {
            w.fade_after.clamp(1.0, 600.0)
        } else {
            6.0
        };
        let m = &mut self.mirror;
        m.fps = m.fps.clamp(1, 240);
        m.max_zoom = if m.max_zoom.is_finite() {
            m.max_zoom.clamp(1.0, 32.0)
        } else {
            8.0
        };
        m.double_tap_zoom = if m.double_tap_zoom.is_finite() && m.double_tap_zoom > 0.0 {
            m.double_tap_zoom.clamp(1.0, 32.0)
        } else {
            0.0
        };
        m.switch_fingers = m.switch_fingers.clamp(3, 10);
        let ws = &mut self.workspaces;
        ws.columns = ws.columns.clamp(1, 8);
        ws.refresh = clamp_refresh(ws.refresh);
        let win = &mut self.windows;
        win.columns = win.columns.clamp(1, 8);
        win.refresh = clamp_refresh(win.refresh);
        let st = &mut self.streams;
        st.columns = st.columns.clamp(1, 8);
        st.tile_fps = if st.tile_fps.is_finite() {
            st.tile_fps.clamp(1.0, 30.0)
        } else {
            5.0
        };
        st.fps = st.fps.clamp(1, 240);
        self.switcher.app_fingers = self.switcher.app_fingers.clamp(1, 10);
        let apps = &mut self.apps;
        apps.rows = apps.rows.clamp(2, 5);
        apps.folder_preview = if apps.folder_preview > 4 { 9 } else { 4 };
        apps.edit_tint = if apps.edit_tint.is_finite() {
            apps.edit_tint.clamp(0.0, 0.5)
        } else {
            0.12
        };
        let lists = [&mut apps.favorites, &mut apps.hide]
            .into_iter()
            .chain(apps.folder.iter_mut().map(|f| &mut f.apps));
        for list in lists {
            for id in list.iter_mut() {
                if let Some(s) = id.strip_suffix(".desktop") {
                    *id = s.to_string();
                }
            }
        }
        // An app is in one folder at most (the first that names it); names are unique.
        let mut seen: Vec<String> = Vec::new();
        let mut names: Vec<String> = Vec::new();
        for f in &mut apps.folder {
            f.apps.retain(|a| {
                let new = !seen.contains(a);
                if new {
                    seen.push(a.clone());
                }
                new
            });
            f.name = unique_name(f.name.trim(), &names);
            names.push(f.name.clone());
        }
        // All monitors in one list: `output` first, then `outputs`, then the widgets'.
        let widget_outputs = self.widget.iter().filter_map(|w| match &w.kind {
            Kind::Mirror { output } => output.clone(),
            _ => None,
        });
        let mut all: Vec<String> = Vec::new();
        for o in m
            .output
            .take()
            .into_iter()
            .chain(m.outputs.drain(..))
            .chain(widget_outputs)
        {
            if !o.is_empty() && !all.contains(&o) {
                all.push(o);
            }
        }
        m.output = all.first().cloned();
        m.outputs = all;
        let mirror_edge = m.edge.unwrap_or(self.gesture.edge.opposite());
        if m.output.is_some() && m.trigger == Trigger::Edge && mirror_edge == self.gesture.edge {
            return Err(format!(
                "[mirror] edge = {mirror_edge:?} is already the edge of [gesture]; choose another one \
                 (the mirror gesture is off until then)"
            ));
        }
        let pad = &mut self.scratchpad;
        if pad.export.is_empty() {
            return Err("[scratchpad] export: name at least one format (md, svg, pdf, png)".into());
        }
        if pad.colors.is_empty() {
            return Err("[scratchpad] colors: name at least one color".into());
        }
        pad.colors.truncate(12);
        // Two fingers move and zoom the canvas.
        pad.page_fingers = pad.page_fingers.clamp(3, 5);
        if pad.screenshot_output.trim().is_empty() {
            pad.screenshot_output = "focused".into();
        }
        if pad.gesture {
            let mut taken = vec![self.gesture.edge];
            if m.output.is_some() && m.trigger == Trigger::Edge {
                taken.push(mirror_edge);
            }
            if let Err(e) = Edge::free(pad.edge, &taken) {
                return Err(format!(
                    "[scratchpad] {e} (the scratchpad gesture is off until then)"
                ));
            }
        }
        if self.switcher.gesture {
            if let Err(e) = self.switcher_free_edge() {
                return Err(format!("[switcher] {e}"));
            }
        }
        let m = &self.mirror;
        if let Some([x, y, w, h]) = m.region {
            if x < 0 || y < 0 || w < 1 || h < 1 {
                return Err(
                    "[mirror] region = [x, y, width, height]: x, y from 0, width and height from 1"
                        .into(),
                );
            }
        }

        for (i, w) in self.widget.iter().enumerate() {
            let name = if w.label.is_empty() {
                format!("Widget {}", i + 1)
            } else {
                format!("\"{}\"", w.label)
            };
            check_widget(&name, w, self.grid, &self.mirror.output)?;
            if let Kind::Button { exec, send, .. } = &w.kind {
                if send.is_some() {
                    return Err(format!(
                        "{name}: send only works over a touch app ([[streams.overlay]])"
                    ));
                }
                if exec.trim().is_empty() {
                    return Err(format!("{name}: needs exec = \"...\""));
                }
            }
        }
        for (k, o) in self.streams.overlay.iter_mut().enumerate() {
            let over = format!("[[streams.overlay]] {}", k + 1);
            if o.pattern.trim().is_empty() {
                return Err(format!(
                    "{over}: needs match = \"...\" (title or name of the touch app)"
                ));
            }
            o.columns = o.columns.clamp(1, 32);
            o.rows = o.rows.clamp(1, 32);
            o.opacity = if o.opacity.is_finite() {
                o.opacity.clamp(0.2, 1.0)
            } else {
                0.85
            };
            let grid = Grid {
                columns: o.columns,
                rows: o.rows,
            };
            for (i, w) in o.widget.iter().enumerate() {
                let name = if w.label.is_empty() {
                    format!("{over}, widget {}", i + 1)
                } else {
                    format!("{over}, \"{}\"", w.label)
                };
                check_widget(&name, w, grid, &None)?;
                match &w.kind {
                    Kind::Button { exec, send, .. } => {
                        if exec.trim().is_empty() == send.is_none() {
                            return Err(format!(
                                "{name}: needs either exec = \"...\" or send = <button of the app>"
                            ));
                        }
                        if *send == Some(0) {
                            return Err(format!("{name}: send: the app's buttons start at 1"));
                        }
                    }
                    Kind::Toggle { .. }
                    | Kind::Slider { .. }
                    | Kind::Display { .. }
                    | Kind::Switch { .. }
                    | Kind::Graph { .. } => {}
                    _ => {
                        return Err(format!(
                            "{name}: over a touch app only button, toggle, slider, display, \
                             switch and graph work"
                        ))
                    }
                }
            }
        }
        Ok(())
    }

    /// Edge of the gesture that opens the switcher; `None`: it is off.
    pub fn switcher_edge(&self) -> Option<Edge> {
        self.switcher_free_edge()
            .ok()
            .filter(|_| self.switcher.gesture && self.streams.app_mode)
    }

    fn switcher_free_edge(&self) -> Result<Edge, String> {
        let taken: Vec<Edge> = std::iter::once(self.gesture.edge)
            .chain(self.mirror_gesture().map(|g| g.0))
            .chain(self.pad_gesture().map(|g| g.0))
            .collect();
        Edge::switcher(self.switcher.edge, &taken)
    }

    /// Edge and fingers of the mirror gesture, if it is on (as in the daemon).
    pub fn mirror_gesture(&self) -> Option<(Edge, u32)> {
        let m = &self.mirror;
        (m.output.is_some() && m.trigger == Trigger::Edge).then(|| {
            (
                m.edge.unwrap_or(self.gesture.edge.opposite()),
                m.fingers.unwrap_or(self.gesture.fingers).max(1),
            )
        })
    }

    /// Edge and fingers of the scratchpad gesture, if it is on (as in the daemon).
    pub fn pad_gesture(&self) -> Option<(Edge, u32)> {
        let p = &self.scratchpad;
        let taken: Vec<Edge> = std::iter::once(self.gesture.edge)
            .chain(self.mirror_gesture().map(|g| g.0))
            .collect();
        let edge = Edge::free(p.edge, &taken).ok().filter(|_| p.gesture)?;
        Some((edge, p.fingers.unwrap_or(self.gesture.fingers).max(1)))
    }

    /// Widget number `i`: one of the panel or, from [`OVERLAY_WIDGETS`] on, one of
    /// `[[streams.overlay]]`.
    pub fn widget_at(&self, i: usize) -> Option<&Widget> {
        if i < OVERLAY_WIDGETS {
            return self.widget.get(i);
        }
        self.streams
            .overlay
            .iter()
            .flat_map(|o| &o.widget)
            .nth(i - OVERLAY_WIDGETS)
    }

    /// Every widget with its number: the panel's, then those of `[[streams.overlay]]`.
    pub fn all_widgets(&self) -> impl Iterator<Item = (usize, &Widget)> {
        let over = self.streams.overlay.iter().flat_map(|o| &o.widget);
        self.widget
            .iter()
            .enumerate()
            .chain(over.enumerate().map(|(j, w)| (OVERLAY_WIDGETS + j, w)))
    }

    pub fn socket_path(&self) -> PathBuf {
        self.socket
            .clone()
            .unwrap_or_else(touchveil_common::default_socket)
    }
}

/// `v` within `lo` and `hi`; `default` if it is no number.
fn within(v: f32, lo: f32, hi: f32, default: f32) -> f32 {
    if v.is_nan() {
        default
    } else {
        v.clamp(lo, hi)
    }
}

/// Whether the layout editor can write the widgets of this file: they have to be
/// `[[widget]]` tables (not `widget = [{ ... }]`).
pub fn layout_editable(text: &str) -> bool {
    text.parse::<toml_edit::DocumentMut>()
        .is_ok_and(|d| d.get("widget").is_none_or(|w| w.is_array_of_tables()))
}

/// Checks one widget on a grid of `grid` cells (`mirror_output`: [mirror] output, needed
/// by mirror widgets).
fn check_widget(
    name: &str,
    w: &Widget,
    grid: Grid,
    mirror_output: &Option<String>,
) -> Result<(), String> {
    if w.col < 1 || w.row < 1 || w.w < 1 || w.h < 1 {
        return Err(format!("{name}: col, row, w and h start at 1"));
    }
    let right = w.col.saturating_add(w.w - 1);
    let bottom = w.row.saturating_add(w.h - 1);
    if right > grid.columns || bottom > grid.rows {
        return Err(format!(
            "{name}: lies outside the grid ({}x{})",
            grid.columns, grid.rows
        ));
    }
    if w.timeout_ms.is_some_and(|t| !(100..=600_000).contains(&t)) {
        return Err(format!("{name}: timeout_ms must be between 100 and 600000"));
    }
    if w.confirm
        && !matches!(
            w.kind,
            Kind::Button { .. } | Kind::Toggle { .. } | Kind::Switch { .. }
        )
    {
        return Err(format!(
            "{name}: confirm is only available for button, toggle and switch"
        ));
    }
    if !w.icon_allowed() {
        for (key, set) in [
            ("icon", w.icon.is_some()),
            ("icon_color", w.icon_color.is_some()),
            ("font_size", w.font_size.is_some()),
        ] {
            if set {
                return Err(format!(
                    "{name}: {key} is only available for toggle, button and tiles that look \
                     like a button"
                ));
            }
        }
    }
    if let Kind::Switch { cases, .. } = &w.kind {
        if !SWITCH_CASES.contains(&cases.len()) {
            return Err(format!(
                "{name}: a switch needs {} to {} cases",
                SWITCH_CASES.start(),
                SWITCH_CASES.end()
            ));
        }
        if cases.iter().filter(|c| c.default).count() > 1 {
            return Err(format!("{name}: only one case can be the default"));
        }
        if let Some(j) = cases
            .iter()
            .position(|c| !c.default && c.pattern().trim().is_empty())
        {
            return Err(format!("{name}, case {}: needs a value or a label", j + 1));
        }
    }
    if matches!(w.kind, Kind::Mirror { .. }) && mirror_output.is_none() {
        return Err(format!(
            "{name}: needs the monitor to mirror, [mirror] output = \"...\""
        ));
    }
    if matches!(&w.kind, Kind::Stream { source } if source.trim().is_empty()) {
        return Err(format!(
            "{name}: needs the stream to show, source = \"...\" (title or name)"
        ));
    }
    if let Kind::Graph {
        series,
        interval_ms,
        history,
        min,
        max,
        ..
    } = &w.kind
    {
        if series.is_empty() || series.len() > MAX_SERIES {
            return Err(format!(
                "{name}: a graph needs 1 to {MAX_SERIES} [[widget.series]]"
            ));
        }
        for (j, l) in series.iter().enumerate() {
            let line = format!("{name}, series {}", j + 1);
            match (&l.source, &l.exec) {
                (Some(src), None) => {
                    crate::sensors::Source::parse(src).map_err(|e| format!("{line}: {e}"))?;
                }
                (None, Some(c)) if !c.trim().is_empty() => {}
                _ => {
                    return Err(format!(
                        "{line}: needs either source = \"...\" or exec = \"...\""
                    ))
                }
            }
            if l.field < 1 {
                return Err(format!("{line}: field starts at 1"));
            }
        }
        if !(100..=600_000).contains(interval_ms) {
            return Err(format!(
                "{name}: interval_ms must be between 100 and 600000"
            ));
        }
        if !(5..=3600).contains(history) {
            return Err(format!("{name}: history must be 5 to 3600 seconds"));
        }
        let valid = min.is_finite() && max.is_none_or(|m| m > *min);
        if !valid {
            return Err(format!("{name}: needs max > min"));
        }
    }
    if let Kind::Slider { min, max, step, .. } = w.kind {
        // Phrased so that NaN is rejected as well.
        let valid = max > min && step > 0.0;
        if !valid {
            return Err(format!("{name}: needs max > min and step > 0"));
        }
    }
    Ok(())
}

/// First existing config.toml (same search order as the daemon).
pub fn find() -> Option<PathBuf> {
    touchveil_common::find_config()
}

/// Reloads the config when the file has changed since it was last loaded.
pub struct Watched {
    pub path: Option<PathBuf>,
    mtime: Option<SystemTime>,
    /// The file was missing at the last look (said once, not every time).
    missing: bool,
}

impl Watched {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            mtime: None,
            missing: false,
        }
    }

    /// `None`: unchanged. `Some(Ok)`: reloaded. `Some(Err)`: file broken.
    pub fn poll(&mut self) -> Option<Result<Config, String>> {
        let Some(path) = &self.path else {
            if self.mtime.is_none() {
                self.mtime = Some(SystemTime::UNIX_EPOCH);
                return Some(Ok(Config::default()));
            }
            return None;
        };
        let mtime = std::fs::metadata(path).and_then(|m| m.modified()).ok();
        let missing = mtime.is_none();
        if mtime == self.mtime && (!missing || self.missing) {
            return None;
        }
        self.mtime = mtime;
        self.missing = missing;
        Some(load(path))
    }
}

fn load(path: &Path) -> Result<Config, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    Config::parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_overlays() {
        let cfg = Config::parse(
            "[[streams.overlay]]\nmatch = \"Game*\"\nopacity = 5\ncolumns = 40\n\
             [[streams.overlay.widget]]\ntype = \"button\"\nlabel = \"Map\"\nsend = 7\ncol = 32\nrow = 1\n\
             [[streams.overlay.widget]]\ntype = \"slider\"\nexec = \"x {value}\"\ncol = 1\nrow = 5\nw = 3\n\
             [[streams.overlay]]\nmatch = \"Other\"\n\
             [[streams.overlay.widget]]\ntype = \"display\"\nexec = \"date\"\ncol = 1\nrow = 1\n\
             [[widget]]\ntype = \"button\"\nexec = \"y\"\ncol = 1\nrow = 1\n",
        )
        .unwrap();
        let o = &cfg.streams.overlay[0];
        assert_eq!((o.columns, o.rows, o.opacity), (32, 5, 1.0));
        assert!(matches!(
            o.widget[0].kind,
            Kind::Button { send: Some(7), .. }
        ));
        // Numbers: the panel's widget, then all overlays' one after the other.
        assert_eq!(
            cfg.streams.overlay_widgets(0),
            OVERLAY_WIDGETS..OVERLAY_WIDGETS + 2
        );
        assert_eq!(
            cfg.streams.overlay_widgets(1),
            OVERLAY_WIDGETS + 2..OVERLAY_WIDGETS + 3
        );
        assert_eq!(cfg.widget_at(0).unwrap().label, "");
        assert_eq!(cfg.widget_at(OVERLAY_WIDGETS).unwrap().label, "Map");
        assert!(matches!(
            cfg.widget_at(OVERLAY_WIDGETS + 2).unwrap().kind,
            Kind::Display { .. }
        ));
        assert!(cfg.widget_at(OVERLAY_WIDGETS + 3).is_none());
        let all: Vec<usize> = cfg.all_widgets().map(|(i, _)| i).collect();
        assert_eq!(
            all,
            [0, OVERLAY_WIDGETS, OVERLAY_WIDGETS + 1, OVERLAY_WIDGETS + 2]
        );

        let err = |text: &str| Config::parse(text).unwrap_err();
        let e = err("[[streams.overlay]]\n[[streams.overlay.widget]]\ntype = \"button\"\nexec = \"x\"\ncol = 1\nrow = 1\n");
        assert!(e.contains("needs match"), "{e}");
        let one = |w: &str| {
            format!("[[streams.overlay]]\nmatch = \"G\"\n[[streams.overlay.widget]]\n{w}col = 1\nrow = 1\n")
        };
        let e = err(&one("type = \"button\"\n"));
        assert!(e.contains("either exec"), "{e}");
        let e = err(&one("type = \"button\"\nexec = \"x\"\nsend = 2\n"));
        assert!(e.contains("either exec"), "{e}");
        let e = err(&one("type = \"button\"\nsend = 0\n"));
        assert!(e.contains("start at 1"), "{e}");
        let e = err(&one("type = \"scratchpad\"\n"));
        assert!(e.contains("only button, toggle"), "{e}");
        let e = err("[[streams.overlay]]\nmatch = \"G\"\ncolumns = 2\n[[streams.overlay.widget]]\ntype = \"button\"\nexec = \"x\"\ncol = 3\nrow = 1\n");
        assert!(e.contains("outside the grid (2x5)"), "{e}");
        // In the panel, send means nothing and exec is needed.
        let e = err("[[widget]]\ntype = \"button\"\nsend = 1\ncol = 1\nrow = 1\n");
        assert!(e.contains("send only works"), "{e}");
        let e = err("[[widget]]\ntype = \"button\"\ncol = 1\nrow = 1\n");
        assert!(e.contains("needs exec"), "{e}");
    }

    #[test]
    fn streams_section_and_widgets() {
        let c = Config::parse(
            "[streams]\ncolumns = 20\ntile_fps = 0\nfps = 1000\ninclude = [\"obs*\"]\n\
             [[widget]]\ntype = \"streams\"\ncol = 1\nrow = 1\n\
             [[widget]]\ntype = \"stream\"\nsource = \"OBS*\"\ncol = 2\nrow = 1\n",
        )
        .unwrap();
        assert_eq!(c.streams.columns, 8);
        assert_eq!(c.streams.tile_fps, 1.0);
        assert_eq!(c.streams.fps, 240);
        assert_eq!(c.widget[0].kind, Kind::Streams {});
        assert_eq!(
            c.widget[1].kind,
            Kind::Stream {
                source: "OBS*".into()
            }
        );
        let d = Config::default().streams;
        assert!(d.tray && !d.cameras && !d.dmabuf && d.include.is_empty());
        assert!(
            Config::parse("[streams]\ndmabuf = true\n")
                .unwrap()
                .streams
                .dmabuf
        );
        assert!(
            Config::parse("[[widget]]\ntype = \"stream\"\nsource = \" \"\ncol = 1\nrow = 1\n")
                .is_err()
        );
        assert!(Config::parse("[streams]\nwidget = true\n").is_err());

        let src = |title: &str, camera| crate::streams::Source {
            id: 1,
            name: "n".into(),
            title: title.into(),
            app: String::new(),
            camera,
            input: None,
            input_version: 1,
            touch_app: false,
            ask: false,
        };
        assert!(c.streams.shows(&src("OBS Virtual Camera", false)));
        assert!(!c.streams.shows(&src("Test", false)));
        assert!(!d.shows(&src("Webcam", true)));
        let e = Config::parse("[streams]\nexclude = [\"t*\"]\ncameras = true\n").unwrap();
        assert!(!e.streams.shows(&src("Test", false)));
        assert!(e.streams.shows(&src("Webcam", true)));

        // Touch apps have their own list, unless [streams] app_mode is off.
        let app = crate::streams::Source {
            touch_app: true,
            ..src("Game map", false)
        };
        assert!(d.is_app(&app) && d.shows_app(&app) && !d.shows(&app));
        assert!(!d.always(&app));
        let f = Config::parse(
            "[streams]\napp_mode = false\nask = false\nalways_show = [\"game*\"]\n\
             touchapps_tray = false\n",
        )
        .unwrap()
        .streams;
        assert!(!f.is_app(&app) && f.shows(&app) && !f.shows_app(&app));
        assert!(f.always(&app) && !f.ask && !f.touchapps_tray);
    }

    #[test]
    fn switcher_edge() {
        let edge = |text: &str| Config::parse(text).map(|c| c.switcher_edge());
        assert_eq!(edge(""), Ok(Some(Edge::Bottom)));
        // Panel at the bottom, scratchpad at the top (its default), and no mirror.
        let bottom = "[gesture]\nedge = \"bottom\"\n";
        assert_eq!(edge(bottom), Ok(Some(Edge::Left)));
        // With a mirror: top, and the scratchpad left.
        let mirror = format!("{bottom}[mirror]\noutput = \"DP-1\"\n");
        assert_eq!(edge(&mirror), Ok(Some(Edge::Right)));
        let c = Config::parse(&mirror).unwrap();
        assert_eq!(c.mirror_gesture(), Some((Edge::Top, 2)));
        assert_eq!(c.pad_gesture(), Some((Edge::Left, 2)));
        assert_eq!(edge("[switcher]\ngesture = false\n"), Ok(None));
        assert_eq!(edge("[switcher]\nedge = \"left\"\n"), Ok(Some(Edge::Left)));
        // The edges of the panel's and the scratchpad's gestures are taken.
        assert!(edge("[switcher]\nedge = \"top\"\n").is_err());
        assert!(edge("[switcher]\nedge = \"right\"\n").is_err());
    }

    #[test]
    fn colors() {
        assert_eq!(Color::parse("#fff").unwrap(), Color([255, 255, 255, 255]));
        assert_eq!(
            Color::parse("#10203040").unwrap(),
            Color([0x10, 0x20, 0x30, 0x40])
        );
        assert!(Color::parse("123456").is_err());
        assert!(Color::parse("#12345").is_err());
    }

    #[test]
    fn scratchpad_section_and_widget() {
        let c = Config::default();
        assert_eq!(c.scratchpad.export, [Format::Md, Format::Svg]);
        let c = Config::parse(
            "[scratchpad]\ndir = \"~/Notes\"\nexport = [\"pdf\", \"png\"]\npattern = \"grid\"\n\
             font = \"Inter\"\npick_dirs = [\"~/Shots\"]\n\
             colors = [\"#000\"]\nsnap_shapes = false\nedge = \"bottom\"\nfingers = 3\n\
             [[widget]]\ntype = \"scratchpad\"\ncol = 1\nrow = 1\n",
        )
        .unwrap();
        assert_eq!(c.widget[0].kind, Kind::Scratchpad {});
        assert_eq!(c.scratchpad.export, [Format::Pdf, Format::Png]);
        assert_eq!(c.scratchpad.pattern, Pattern::Grid);
        assert_eq!(c.scratchpad.font, "Inter");
        assert_eq!(c.scratchpad.pick_dirs, ["~/Shots"]);
        assert_eq!(Config::default().scratchpad.pick_dirs.len(), 3);
        assert_eq!(c.scratchpad.edge, Some(Edge::Bottom));
        let c = Config::parse(
            "[scratchpad]\npage_fingers = 2\nscreenshot_output = \"DP-1\"\nscreenshot_dir = \"~/Shots\"\n",
        )
        .unwrap();
        assert_eq!(c.scratchpad.page_fingers, 3, "two fingers zoom");
        assert_eq!(c.scratchpad.screenshot_output, "DP-1");
        assert_eq!(c.scratchpad.screenshot_dir, "~/Shots");
        assert_eq!(Config::default().scratchpad.screenshot_output, "focused");
        assert!(Config::parse("[scratchpad]\nexport = []\n").is_err());
        assert!(Config::parse("[scratchpad]\nexport = [\"doc\"]\n").is_err());
        // Its own edge must not be the panel's (right by default) ...
        assert!(Config::parse("[scratchpad]\nedge = \"right\"\n").is_err());
        // ... unless the gesture is off.
        assert!(Config::parse("[scratchpad]\nedge = \"right\"\ngesture = false\n").is_ok());
        // Without its own edge it takes a free one.
        assert!(Config::parse("[gesture]\nedge = \"top\"\n").is_ok());
    }

    #[test]
    fn volume_section_and_widget() {
        let d = Config::default().volume;
        assert!(d.tray && d.outputs && !d.inputs);
        assert_eq!(d.max, 100);
        let c = Config::parse(
            "[volume]\nmax = 300\ninputs = true\nexclude = [\"Peak*\"]\n\
             [[widget]]\ntype = \"volume\"\ncol = 1\nrow = 1\n\
             [[widget]]\ntype = \"volume\"\nmode = \"master\"\ncol = 2\nrow = 1\n",
        )
        .unwrap();
        assert_eq!(c.volume.max, 150);
        assert!(c.volume.inputs);
        assert_eq!(
            c.widget[0].kind,
            Kind::Volume {
                mode: VolumeMode::Panel
            }
        );
        assert_eq!(
            c.widget[1].kind,
            Kind::Volume {
                mode: VolumeMode::Master
            }
        );
        assert!(Config::parse(
            "[[widget]]\ntype = \"volume\"\nmode = \"loud\"\ncol = 1\nrow = 1\n"
        )
        .is_err());
    }

    #[test]
    fn keyboard_section() {
        let d = Config::default().keyboard;
        assert!(d.repeat);
        assert_eq!((d.repeat_rate, d.repeat_delay), (0, 0));
        let c =
            Config::parse("[keyboard]\nrepeat = false\nrepeat_rate = 500\nrepeat_delay = 9000\n")
                .unwrap();
        assert!(!c.keyboard.repeat);
        assert_eq!(
            (c.keyboard.repeat_rate, c.keyboard.repeat_delay),
            (100, 5_000)
        );
        assert!(Config::parse("[keyboard]\nrepeat_speed = 3\n").is_err());
    }

    #[test]
    fn widget_icon_and_font_size() {
        let widget = |kind: &str| {
            Config::parse(&format!(
                "[mirror]\noutput = \"DP-1\"\n[[widget]]\ncol = 1\nrow = 1\n{kind}\n"
            ))
        };
        let button = "type = \"button\"\nexec = \"true\"\n";
        let size = |c: &Config| c.widget[0].label_size(&c.theme);
        let c = widget(button).unwrap();
        assert_eq!(c.widget[0].icon, None);
        assert_eq!(size(&c), c.theme.font_size);
        let c = widget(&format!(
            "{button}icon = \"firefox\"\nicon_color = \"#fff\"\nfont_size = 16"
        ))
        .unwrap();
        assert_eq!(c.widget[0].icon.as_deref(), Some("firefox"));
        assert_eq!(c.widget[0].icon_color, Some(Color([255; 4])));
        assert_eq!(size(&c), 16.0);
        for (given, used) in [("2", 8.0), ("500", 96.0), ("17.5", 17.5), ("nan", 22.0)] {
            let c = widget(&format!("{button}font_size = {given}")).unwrap();
            assert_eq!(size(&c), used, "{given}");
        }
        for kind in ["mirror", "apps", "volume"] {
            assert!(widget(&format!("type = \"{kind}\"\nicon = \"x\"")).is_ok());
        }
        for kind in [
            "type = \"display\"\nexec = \"date\"",
            "type = \"volume\"\nmode = \"master\"",
        ] {
            for key in ["icon = \"x\"", "icon_color = \"#fff\"", "font_size = 12"] {
                let e = widget(&format!("{kind}\n{key}")).unwrap_err();
                assert!(e.contains(key.split(' ').next().unwrap()), "{e}");
            }
        }
    }

    #[test]
    fn warnings_section() {
        let d = Config::default().warnings;
        assert_eq!(d.dismiss, Dismiss::Fade);
        assert!(d.badge);
        let c = Config::parse("[warnings]\ndismiss = \"swipe\"\nfade_after = 0\nbadge = false\n")
            .unwrap();
        assert_eq!(c.warnings.dismiss, Dismiss::Swipe);
        assert_eq!(c.warnings.fade_after, 1.0);
        assert!(!c.warnings.badge);
        assert!(Config::parse("[warnings]\ndismiss = \"slide\"\n").is_err());
    }

    #[test]
    fn workspaces_section_and_widget() {
        let c = Config::parse(
            "[workspaces]\ncolumns = 20\nrefresh = 0\nmode = \"windows\"\n\
             [[widget]]\ntype = \"workspaces\"\ncol = 1\nrow = 1\n",
        )
        .unwrap();
        assert_eq!(c.workspaces.columns, 8);
        assert_eq!(c.workspaces.refresh_every(), None);
        assert_eq!(c.workspaces.mode, WsMode::Windows);
        assert_eq!(c.widget[0].kind, Kind::Workspaces {});
        // Needs no [mirror] output, unlike the mirror widget.
        assert!(c.mirror.output.is_none());
        let d = Config::default().workspaces;
        assert_eq!(d.refresh_every(), Some(Duration::from_millis(500)));
        assert!(Config::parse("[workspaces]\nmode = \"all\"\n").is_err());
    }

    #[test]
    fn windows_section_and_widget() {
        let c = Config::parse(
            "[windows]\ncolumns = 0\nrefresh = 99\norder = \"workspace\"\ntap = \"switch\"\n\
             [[widget]]\ntype = \"windows\"\ncol = 1\nrow = 1\n",
        )
        .unwrap();
        assert_eq!(c.windows.columns, 1);
        assert_eq!(c.windows.refresh, 30.0);
        assert_eq!(c.windows.order, WinOrder::Workspace);
        assert_eq!(c.windows.tap, WinTap::Switch);
        assert_eq!(c.widget[0].kind, Kind::Windows {});
        let d = Config::default().windows;
        assert_eq!((d.order, d.tap), (WinOrder::Recent, WinTap::Preview));
        assert_eq!(d.refresh_every(), Some(Duration::from_millis(500)));
        assert!(Config::parse("[windows]\ntap = \"focus\"\n").is_err());
        assert!(Config::parse("[windows]\nspecial = true\n").is_err());
    }

    #[test]
    fn apps_section_and_widget() {
        let c = Config::parse(
            "[apps]\nrows = 9\nask_workspace = false\nfavorites = [\"firefox.desktop\", \"kitty\"]\n\
             [[widget]]\ntype = \"apps\"\ncol = 1\nrow = 1\n",
        )
        .unwrap();
        assert_eq!(c.apps.rows, 5);
        assert!(!c.apps.ask_workspace);
        assert_eq!(c.apps.favorites, ["firefox", "kitty"]);
        assert_eq!(c.widget[0].kind, Kind::Apps {});
        let d = Config::default().apps;
        assert!(d.ask_workspace && d.close_after_launch && d.categories);
        assert_eq!(d.rows, 3);
        assert!(Config::parse("[apps]\ntap = \"launch\"\n").is_err());
    }

    #[test]
    fn folders_are_cleaned_and_saved() {
        let c = Config::parse(
            "[[apps.folder]]\nname = \"Games\"\napps = [\"a.desktop\", \"b\"]\n\
             [[apps.folder]]\nname = \"Games\"\napps = [\"b\", \"c\"]\n\
             [[apps.folder]]\napps = []\n",
        )
        .unwrap();
        let f = &c.apps.folder;
        assert_eq!(f[0].apps, ["a", "b"]);
        assert_eq!(
            (f[1].name.as_str(), &f[1].apps[..]),
            ("Games 2", &["c".to_string()][..])
        );
        assert_eq!(f[2].name, "Folder");

        let path =
            std::env::temp_dir().join(format!("touchveil-folders-{}.toml", std::process::id()));
        std::fs::write(
            &path,
            "# mine\n[apps]\nrows = 4 # keep\n\n[[widget]]\ntype = \"apps\"\ncol = 1\nrow = 1\n",
        )
        .unwrap();
        let folders = vec![Folder {
            name: "Office".into(),
            apps: vec!["writer".into(), "calc".into()],
        }];
        save_folders(&path, &folders).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("# mine\n[apps]\nrows = 4 # keep\n"));
        let c = Config::parse(&text).unwrap();
        assert_eq!(c.apps.folder, folders);
        assert_eq!(c.apps.rows, 4);
        assert_eq!(c.widget.len(), 1);
        save_folders(&path, &[]).unwrap();
        assert!(Config::parse(&std::fs::read_to_string(&path).unwrap())
            .unwrap()
            .apps
            .folder
            .is_empty());
        // Without an [apps] section it is added.
        std::fs::write(&path, "[grid]\ncolumns = 2\n").unwrap();
        save_folders(&path, &folders).unwrap();
        let c = Config::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(c.apps.folder, folders);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn mirror_output_is_saved() {
        let path =
            std::env::temp_dir().join(format!("touchveil-mirror-{}.toml", std::process::id()));
        let save = |before: &str, output: &str| {
            std::fs::write(&path, before).unwrap();
            save_mirror_output(&path, output).unwrap();
            let text = std::fs::read_to_string(&path).unwrap();
            let c = Config::parse(&text).unwrap();
            assert_eq!(c.mirror.output.as_deref(), Some(output), "{text}");
            text
        };
        // The example: only its commented line changes, the explanation keeps its column.
        let example = include_str!("../../../config.example.toml");
        let text = save(example, "HDMI-A-1");
        let changed: Vec<(&str, &str)> = example
            .lines()
            .zip(text.lines())
            .filter(|(a, b)| a != b)
            .collect();
        assert_eq!(example.lines().count(), text.lines().count());
        let [(old, new)] = changed[..] else {
            panic!("{changed:?}");
        };
        assert!(new.starts_with("output = \"HDMI-A-1\" "), "{new}");
        assert_eq!(old.rfind('#'), new.rfind('#'));

        // Without the commented line, without the section, and with an empty value.
        assert_eq!(
            save("[mirror]\nfps = 20\n[grid]\ncolumns = 3\n", "DP-1"),
            "[mirror]\noutput = \"DP-1\"\nfps = 20\n[grid]\ncolumns = 3\n"
        );
        save("[grid]\ncolumns = 3\n", "DP-1");
        save("", "DP-1");
        assert_eq!(
            save("[mirror]\noutput = \"\" # none\n", "DP-2"),
            "[mirror]\noutput = \"DP-2\" # none\n"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn rows_are_saved() {
        let path = std::env::temp_dir().join(format!("touchveil-rows-{}.toml", std::process::id()));
        let rows_of = |p: &Path| {
            Config::parse(&std::fs::read_to_string(p).unwrap())
                .unwrap()
                .apps
                .rows
        };
        // The comment behind the value stays.
        std::fs::write(
            &path,
            "# mine\n[apps]\nrows = 3       # rows of icons\nhide = []\n",
        )
        .unwrap();
        save_rows(&path, 2).unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "# mine\n[apps]\nrows = 2       # rows of icons\nhide = []\n"
        );
        // No rows yet: added to [apps].
        std::fs::write(&path, "[apps]\nhide = []\n").unwrap();
        save_rows(&path, 4).unwrap();
        assert_eq!(rows_of(&path), 4);
        // Only folders (no [apps] header of its own): still read back.
        std::fs::write(&path, "[[apps.folder]]\nname = \"A\"\napps = [\"x\"]\n").unwrap();
        save_rows(&path, 5).unwrap();
        assert_eq!(rows_of(&path), 5);
        assert_eq!(
            Config::parse(&std::fs::read_to_string(&path).unwrap())
                .unwrap()
                .apps
                .folder
                .len(),
            1
        );
        // No [apps] at all.
        std::fs::write(&path, "[grid]\ncolumns = 2\n").unwrap();
        save_rows(&path, 2).unwrap();
        assert_eq!(rows_of(&path), 2);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn layout_is_saved() {
        use crate::editor::{Place, State};
        let path =
            std::env::temp_dir().join(format!("touchveil-layout-{}.toml", std::process::id()));
        let base = "\
[overlay]
size = 0.45   # panel width

# Widgets
# (all of them)

# the clock
[[widget]]
type = \"display\"
exec = \"date\"
col = 1 # left
row = 1

# goes away
[[widget]]
type = \"button\"
exec = \"true\"
col = 2
row = 1

[[widget]]
type = \"button\"
exec = \"false\"
col = 3
row = 1
w = 2
";
        std::fs::write(&path, base).unwrap();
        let p = |col, row, w, h| Some(Place { col, row, w, h });
        let old = State {
            places: vec![p(1, 1, 1, 1), p(2, 1, 1, 1), p(3, 1, 2, 1)],
            data: vec![None; 3],
            columns: 4,
            rows: 6,
            size: 0.45,
        };
        let new = State {
            places: vec![p(2, 3, 2, 1), None, p(1, 6, 1, 1)],
            data: vec![None; 3],
            columns: 5,
            rows: 6,
            size: 0.6,
        };
        save_layout(&path, base, &old, &new).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            text,
            "\
[overlay]
size = 0.6   # panel width

# Widgets
# (all of them)

# the clock
[[widget]]
type = \"display\"
exec = \"date\"
col = 2 # left
row = 3
w = 2

[[widget]]
type = \"button\"
exec = \"false\"
col = 1
row = 6
w = 1

[grid]
columns = 5
rows = 6
"
        );
        assert_eq!(
            std::fs::read_to_string(path.with_extension("toml.bak")).unwrap(),
            base
        );
        let c = Config::parse(&text).unwrap();
        assert_eq!(
            (c.widget.len(), c.grid.columns, c.overlay.size),
            (2, 5, 0.6)
        );
        // Changed on disk since the editor opened: nothing is written.
        let e = save_layout(&path, base, &old, &new).unwrap_err();
        assert!(e.contains("in the meantime"), "{e}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        // Deleting the first widget keeps the paragraph above it for the next one.
        let old2 = State {
            places: vec![p(2, 3, 2, 1), p(1, 6, 1, 1)],
            data: vec![None; 2],
            columns: 5,
            rows: 6,
            size: 0.6,
        };
        let new2 = State {
            places: vec![None, p(1, 6, 1, 1)],
            data: vec![None; 2],
            ..old2.clone()
        };
        save_layout(&path, &text, &old2, &new2).unwrap();
        let text2 = std::fs::read_to_string(&path).unwrap();
        assert!(
            text2.contains("# Widgets\n# (all of them)\n\n[[widget]]"),
            "{text2}"
        );
        assert!(!text2.contains("the clock"));
        // Deleting the last one removes [[widget]] entirely.
        let new3 = State {
            places: vec![None],
            data: vec![None],
            ..old2.clone()
        };
        let old3 = State {
            places: vec![p(1, 6, 1, 1)],
            data: vec![None],
            ..old2
        };
        save_layout(&path, &text2, &old3, &new3).unwrap();
        let c = Config::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(c.widget.is_empty());
        let _ = std::fs::remove_file(path.with_extension("toml.bak"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn saving_keeps_links_and_permissions() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let dir = std::env::temp_dir().join(format!("touchveil-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (file, link) = (dir.join("dotfiles.toml"), dir.join("config.toml"));
        std::fs::write(&file, "[apps]\nrows = 3\n").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        symlink(&file, &link).unwrap();
        save_rows(&link, 4).unwrap();
        assert!(link.is_symlink());
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "[apps]\nrows = 4\n"
        );
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_missing_file_is_reported_once() {
        let path = std::env::temp_dir().join(format!("touchveil-gone-{}", std::process::id()));
        std::fs::write(&path, "").unwrap();
        let mut w = Watched::new(Some(path.clone()));
        assert!(matches!(w.poll(), Some(Ok(_))));
        assert!(w.poll().is_none());
        std::fs::remove_file(&path).unwrap();
        assert!(matches!(w.poll(), Some(Err(_))));
        assert!(w.poll().is_none());
        std::fs::write(&path, "").unwrap();
        assert!(matches!(w.poll(), Some(Ok(_))));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn sizes_that_cannot_be_drawn_are_limited() {
        let theme = |v: &str| {
            let text = format!(
                "[theme]\nfont_size = {v}\ngap = {v}\npadding = {v}\nradius = {v}\n\
                 border_width = {v}\ndim = {v}\n"
            );
            let t = Config::parse(&text).unwrap().theme;
            [
                t.font_size,
                t.gap,
                t.padding,
                t.radius,
                t.border_width,
                t.dim,
            ]
        };
        assert_eq!(theme("-5"), [8.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(theme("inf"), [96.0, 200.0, 300.0, 500.0, 50.0, 1.0]);
        assert_eq!(theme("nan"), [22.0, 12.0, 24.0, 14.0, 1.0, 0.55]);
    }

    #[test]
    fn only_widget_tables_can_be_edited() {
        assert!(layout_editable(""));
        assert!(layout_editable("[[widget]]\ntype = \"apps\"\n"));
        assert!(!layout_editable("widget = [{ type = \"apps\" }]\n"));
    }

    #[test]
    fn new_and_changed_widgets_are_saved() {
        use crate::editor::{Place, State};
        let path =
            std::env::temp_dir().join(format!("touchveil-widgets-{}.toml", std::process::id()));
        let base = "[[widget]]\ntype = \"button\"\nlabel = \"Old\"   # mine\nexec = \"true\"\nconfirm = true\ncol = 1\nrow = 1\n";
        std::fs::write(&path, base).unwrap();
        let p = |col, row, w, h| Some(Place { col, row, w, h });
        let old = State {
            places: vec![p(1, 1, 1, 1)],
            data: vec![None],
            columns: 4,
            rows: 6,
            size: 0.45,
        };
        let mut changed: toml::Table =
            toml::from_str("type = \"button\"\nlabel = \"New\"\nexec = \"true\"\nclose = true\n")
                .unwrap();
        changed.insert("col".into(), 1.into()); // place keys in the data are ignored
        let graph: toml::Table = toml::from_str(
            "series = [{ source = \"cpu\", label = \"CPU\" }, { exec = \"echo 1\" }]\nlabel = \"Load\"\ntype = \"graph\"\n",
        )
        .unwrap();
        let new = State {
            places: vec![p(1, 1, 1, 1), p(1, 2, 4, 2)],
            data: vec![Some(changed), Some(graph)],
            ..old.clone()
        };
        save_layout(&path, base, &old, &new).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            text,
            "[[widget]]\ntype = \"button\"\nlabel = \"New\"   # mine\nexec = \"true\"\ncol = 1\nrow = 1\nclose = true\n\n\
             [[widget]]\ntype = \"graph\"\nlabel = \"Load\"\nseries = [\n  { label = \"CPU\", source = \"cpu\" },\n  { exec = \"echo 1\" },\n]\n\
             col = 1\nrow = 2\nw = 4\nh = 2\n"
        );
        let c = Config::parse(&text).unwrap();
        assert_eq!(c.widget.len(), 2);
        assert!(!c.widget[0].confirm);
        let _ = std::fs::remove_file(path.with_extension("toml.bak"));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn full_example_parses() {
        let cfg = Config::parse(include_str!("../../../config.example.toml")).unwrap();
        assert!(!cfg.widget.is_empty());
    }

    #[test]
    fn example_gestures_work_when_uncommented() {
        let text = include_str!("../../../config.example.toml");
        let mut out = String::new();
        let mut on = false;
        for line in text.lines() {
            if line == "# [[gestures]]" {
                on = true;
            } else if !line.starts_with('#') {
                on = false;
            }
            out.push_str(if on {
                line.trim_start_matches("# ")
            } else {
                line
            });
            out.push('\n');
        }
        let cfg = Config::parse(&out).unwrap();
        assert_eq!(cfg.gestures.len(), 5);
        let (ready, problems) = cfg.custom_gestures();
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(ready.len(), 5);
        assert_eq!(cfg.gesture.gather_ms, 60);
    }

    #[test]
    fn example_stream_overlay_works_when_uncommented() {
        let text = include_str!("../../../config.example.toml");
        let mut out = String::new();
        let mut on = false;
        for line in text.lines() {
            if line == "# [[streams.overlay]]" {
                on = true;
            } else if !line.starts_with('#') {
                on = false;
            }
            out.push_str(if on {
                line.trim_start_matches("# ")
            } else {
                line
            });
            out.push('\n');
        }
        let cfg = Config::parse(&out).unwrap();
        let o = &cfg.streams.overlay;
        assert_eq!(o.len(), 1);
        assert_eq!(o[0].widget.len(), 3);
        assert!(matches!(
            o[0].widget[1].kind,
            Kind::Button { send: Some(1), .. }
        ));
    }

    #[test]
    fn widget_outside_grid_is_rejected() {
        let e = Config::parse(
            "[grid]\ncolumns = 2\nrows = 2\n[[widget]]\ntype = \"button\"\nexec = \"true\"\ncol = 2\nrow = 1\nw = 2\n",
        )
        .unwrap_err();
        assert!(e.contains("outside the grid"), "{e}");
    }

    #[test]
    fn unknown_widget_key_is_rejected() {
        assert!(Config::parse(
            "[[widget]]\ntype = \"button\"\nexec = \"x\"\ncol = 1\nrow = 1\nlabl = \"x\"\n"
        )
        .is_err());
    }

    #[test]
    fn timeouts_have_defaults_and_can_be_set() {
        let cfg = Config::parse(
            "[[widget]]\ntype = \"display\"\nexec = \"x\"\ncol = 1\nrow = 1\n\
             [[widget]]\ntype = \"display\"\nexec = \"x\"\ncol = 1\nrow = 2\ntimeout_ms = 15000\n",
        )
        .unwrap();
        assert_eq!(
            cfg.widget[0].timeout(Purpose::Display),
            Duration::from_secs(5)
        );
        assert_eq!(cfg.widget[0].timeout(Purpose::Read), Duration::from_secs(2));
        assert_eq!(
            cfg.widget[1].timeout(Purpose::Display),
            Duration::from_secs(15)
        );
        assert!(Config::parse(
            "[[widget]]\ntype = \"display\"\nexec = \"x\"\ncol = 1\nrow = 1\ntimeout_ms = 0\n"
        )
        .is_err());
    }

    #[test]
    fn animation_has_default_and_upper_limit() {
        assert_eq!(Config::parse("").unwrap().theme.animation_ms, 220);
        let cfg = Config::parse("[theme]\nanimation_ms = 60000\n").unwrap();
        assert_eq!(cfg.theme.animation_ms, 2_000);
    }

    #[test]
    fn edge_hint_styles() {
        let style = |v: &str| {
            Config::parse(&format!("[overlay]\nedge_hint = {v}\n")).map(|c| c.overlay.edge_hint)
        };
        assert_eq!(style("true"), Ok(HintStyle::Fog));
        assert_eq!(style("\"glow\""), Ok(HintStyle::Glow));
        assert_eq!(style("\"fog\""), Ok(HintStyle::Fog));
        assert_eq!(style("\"off\""), Ok(HintStyle::Off));
        assert!(style("\"smoke\"").is_err());
    }

    #[test]
    fn fog_theme_defaults_and_limits() {
        let t = Config::parse("").unwrap().theme;
        assert_eq!(t.fog, Color([0xdf, 0xe6, 0xef, 0xff]));
        assert!((t.fog_density - 0.85).abs() < 1e-6);
        let t = Config::parse("[theme]\nfog = \"#4d9fff\"\nfog_density = 9.0\n")
            .unwrap()
            .theme;
        assert_eq!(t.fog, Color([0x4d, 0x9f, 0xff, 0xff]));
        assert!((t.fog_density - 1.4).abs() < 1e-6);
    }

    #[test]
    fn edge_hint_defaults_and_strip_width() {
        let cfg = Config::parse("").unwrap();
        assert_eq!(cfg.overlay.edge_hint, HintStyle::Fog);
        assert!(cfg.overlay.veil_blur);
        assert!(cfg.overlay.bind_touchscreen);
        assert!((cfg.gesture.strip_width - 0.04).abs() < 1e-6);
        let cfg =
            Config::parse("[overlay]\nedge_hint = false\n[gesture]\nstrip_width = 0.9\n").unwrap();
        assert_eq!(cfg.overlay.edge_hint, HintStyle::Off);
        assert!((cfg.gesture.strip_width - 0.25).abs() < 1e-6);
    }

    #[test]
    fn usability_options() {
        let cfg = Config::parse("").unwrap();
        assert!((cfg.overlay.swipe_close - 0.25).abs() < 1e-6);
        assert_eq!(cfg.overlay.auto_close_s, 0);
        assert!(!cfg.overlay.close_after_action);

        let cfg = Config::parse(
            "[overlay]\nswipe_close = 2.0\nauto_close_s = 99999\nclose_after_action = true\n\
             [[widget]]\ntype = \"button\"\nexec = \"x\"\ncol = 1\nrow = 1\nconfirm = true\n\
             [[widget]]\ntype = \"button\"\nexec = \"x\"\ncol = 1\nrow = 2\nclose = false\n",
        )
        .unwrap();
        assert!((cfg.overlay.swipe_close - 0.9).abs() < 1e-6);
        assert_eq!(cfg.overlay.auto_close_s, 3600);
        assert!(cfg.widget[0].confirm);
        assert!(matches!(
            cfg.widget[0].kind,
            Kind::Button { close: None, .. }
        ));
        assert!(matches!(
            cfg.widget[1].kind,
            Kind::Button {
                close: Some(false),
                ..
            }
        ));

        let e = Config::parse(
            "[[widget]]\ntype = \"slider\"\nexec = \"x\"\ncol = 1\nrow = 1\nconfirm = true\n",
        )
        .unwrap_err();
        assert!(e.contains("confirm"), "{e}");
    }

    #[test]
    fn mirror_monitors() {
        let m = Config::parse("").unwrap().mirror;
        assert!(m.outputs.is_empty());
        assert_eq!(m.switch, [Switch::Swipe, Switch::Button]);
        assert_eq!(m.switch_fingers, 3);
        assert_eq!(m.input, Input::Touch);
        assert_eq!(
            Config::parse("[mirror]\ninput = \"pointer\"\n")
                .unwrap()
                .mirror
                .input,
            Input::Pointer
        );
        use crate::upright::Mode;
        assert_eq!(m.transform, Mode::Auto);
        let t = |v: &str| Config::parse(&format!("[mirror]\ntransform = \"{v}\"\n"));
        assert_eq!(t("upright").unwrap().mirror.transform, Mode::Upright);
        assert_eq!(t("output").unwrap().mirror.transform, Mode::Output);
        assert!(t("sideways").is_err());
        let cfg = Config::parse(
            "[mirror]\noutputs = [\"DP-1\", \"HDMI-A-1\", \"DP-1\"]\nswitch = [\"button\"]\n\
             switch_fingers = 2\n\
             [[widget]]\ntype = \"mirror\"\noutput = \"DP-2\"\ncol = 1\nrow = 1\n",
        )
        .unwrap();
        let m = &cfg.mirror;
        assert_eq!(m.output.as_deref(), Some("DP-1"));
        assert_eq!(m.outputs, ["DP-1", "HDMI-A-1", "DP-2"]);
        assert_eq!(m.switch, [Switch::Button]);
        assert_eq!(m.switch_fingers, 3);
        // A widget with its own monitor needs no [mirror] output.
        let cfg =
            Config::parse("[[widget]]\ntype = \"mirror\"\noutput = \"DP-2\"\ncol = 1\nrow = 1\n")
                .unwrap();
        assert_eq!(cfg.mirror.output.as_deref(), Some("DP-2"));
    }

    #[test]
    fn switch_widgets() {
        let sw = |body: &str| {
            Config::parse(&format!(
                "[[widget]]\ntype = \"switch\"\ncol = 1\nrow = 1\n{body}\n"
            ))
        };
        let cfg = sw("state = \"powerprofilesctl get\"\ncases = [\n  \
             { value = \"power-saver\", label = \"Saver\", exec = \"a\" },\n  \
             { value = \"perf*\", label = \"Max\", exec = \"b\", accent = \"#ff0000\" },\n  \
             { label = \"Balanced\" },\n  \
             { default = true, label = \"?\" },\n]")
        .unwrap();
        let Kind::Switch { cases, state, .. } = &cfg.widget[0].kind else {
            panic!("not a switch");
        };
        assert_eq!(state.as_deref(), Some("powerprofilesctl get"));
        assert_eq!(cases.len(), 4);
        assert_eq!(match_case(cases, "power-saver\n"), Some(0));
        assert_eq!(match_case(cases, "performance"), Some(1));
        assert_eq!(match_case(cases, "balanced"), Some(2));
        // "?" of the default case is no pattern.
        assert_eq!(match_case(cases, "x"), Some(3));
        assert_eq!(match_case(cases, "something else"), Some(3));
        assert_eq!(match_case(&cases[..3], "something else"), None);
        assert!(cfg.widget[0].indicator);
        for bad in [
            "cases = [ { label = \"one\" } ]",
            "cases = [ { default = true, label = \"a\" }, { default = true, label = \"b\" } ]",
            "cases = [ { label = \"\" }, { label = \"b\" } ]",
            "cases = [ { label = \"a\", run = \"x\" }, { label = \"b\" } ]",
        ] {
            assert!(sw(bad).is_err(), "{bad}");
        }
        let nine = ["{ label = \"x\" }"; 9].join(", ");
        assert!(sw(&format!("cases = [ {nine} ]")).is_err());
        assert!(sw("confirm = true\ncases = [ { label = \"a\" }, { label = \"b\" } ]").is_ok());
    }

    #[test]
    fn graph_widgets() {
        let g = |body: &str| {
            Config::parse(&format!(
                "[[widget]]\ntype = \"graph\"\ncol = 1\nrow = 1\n{body}\n"
            ))
        };
        let cfg = g("series = [ { source = \"cpu\" }, { exec = \"echo 1\", field = 2 } ]").unwrap();
        let Kind::Graph {
            series,
            interval_ms,
            history,
            max,
            ..
        } = &cfg.widget[0].kind
        else {
            panic!("not a graph");
        };
        assert_eq!(
            (series.len(), *interval_ms, *history, *max),
            (2, 1000, 60, None)
        );
        assert_eq!(series[1].field, 2);
        // The table form works as well.
        assert!(g("[[widget.series]]\nsource = \"temp:nvme\"").is_ok());
        for bad in [
            "",
            "series = [ { source = \"cpus\" } ]",
            "series = [ { source = \"cpu\", exec = \"x\" } ]",
            "series = [ { label = \"nothing\" } ]",
            "series = [ { exec = \"x\", field = 0 } ]",
            "series = [ { exec = \"x\" } ]\nhistory = 2",
            "series = [ { exec = \"x\" } ]\ninterval_ms = 10",
            "series = [ { exec = \"x\" } ]\nmin = 5\nmax = 5",
            "series = [ { exec = \"x\", colour = \"#fff\" } ]",
        ] {
            assert!(g(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn mirror_section() {
        let m = Config::parse("").unwrap().mirror;
        assert_eq!(m.output, None);
        assert_eq!(m.fps, 30);
        assert_eq!(m.max_zoom, 8.0);
        assert_eq!(m.double_tap_zoom, 2.5);
        assert!(m.rubber_band && m.fling);
        let off = Config::parse("[mirror]\ndouble_tap_zoom = -1\nrubber_band = false\n").unwrap();
        assert_eq!(off.mirror.double_tap_zoom, 0.0);
        assert!(!off.mirror.rubber_band);
        assert!(m.bind);
        assert!(!m.cursor);

        let cfg = Config::parse(
            "[mirror]\noutput = \"DP-1\"\nregion = [0, 0, 1280, 720]\nfps = 1000\n\
             [[widget]]\ntype = \"mirror\"\nlabel = \"Mirror\"\ncol = 1\nrow = 1\n",
        )
        .unwrap();
        assert_eq!(cfg.mirror.output.as_deref(), Some("DP-1"));
        assert_eq!(cfg.mirror.region, Some([0, 0, 1280, 720]));
        assert_eq!(cfg.mirror.fps, 240);
        assert_eq!(cfg.widget[0].kind, Kind::Mirror { output: None });
        assert_eq!(cfg.mirror.outputs, ["DP-1"]);

        let e = Config::parse("[[widget]]\ntype = \"mirror\"\ncol = 1\nrow = 1\n").unwrap_err();
        assert!(e.contains("[mirror] output"), "{e}");
        let e = Config::parse("[mirror]\noutput = \"DP-1\"\nregion = [0, 0, 0, 10]\n").unwrap_err();
        assert!(e.contains("region"), "{e}");
        assert!(Config::parse("[mirror]\nouput = \"DP-1\"\n").is_err());

        // Gesture options
        let m = Config::parse(
            "[mirror]\noutput = \"DP-1\"\ntrigger = \"button\"\nedge = \"top\"\nfingers = 3\n",
        )
        .unwrap()
        .mirror;
        assert_eq!(m.trigger, Trigger::Button);
        assert_eq!(m.edge, Some(Edge::Top));
        assert_eq!(m.fingers, Some(3));
        let e = Config::parse("[mirror]\noutput = \"DP-1\"\nedge = \"right\"\n").unwrap_err();
        assert!(e.contains("already the edge"), "{e}");
        // With trigger = "button" the edge does not matter.
        assert!(Config::parse(
            "[mirror]\noutput = \"DP-1\"\nedge = \"right\"\ntrigger = \"button\"\n"
        )
        .is_ok());
    }

    #[test]
    fn daemon_sections_are_ignored() {
        let cfg = Config::parse(
            "device = \"x\"\nrotate = 90\n[gesture]\nfingers = 3\nedge = \"top-left\"\n",
        )
        .unwrap();
        assert!(cfg.widget.is_empty());
        assert_eq!(cfg.gesture.edge, Edge::TopLeft);
    }
}
