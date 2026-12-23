//! What the layout editor knows about each widget type: its fields (for the properties
//! form), a default size, a fresh widget and ready-made templates, and how to check an
//! edited widget. Widgets are edited as plain TOML tables, so keys the form does not know
//! stay as they are.

use crate::config::{Config, Widget};
use crate::editor::Place;
use toml::{Table, Value};

/// How a field is edited.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FieldKind {
    /// One line of text.
    Text,
    /// A shell command (shown in a monospace box of two lines).
    Command,
    /// A whole number; `seed` is where − / + start when it is unset.
    Int {
        min: i64,
        max: i64,
        step: i64,
        seed: i64,
    },
    /// A number with decimals.
    Float { step: f64, seed: f64 },
    /// Yes or no; `default` when the key is missing.
    Bool { default: bool },
    /// Yes, no, or unset (`close` of a button: unset follows `[overlay]`).
    Tri,
    /// A color from the palette, or unset.
    Color,
}

#[derive(Clone, Copy, Debug)]
pub struct Field {
    pub key: &'static str,
    pub label: &'static str,
    pub kind: FieldKind,
    /// Must be set (and not empty).
    pub required: bool,
    /// Ready values shown as chips under a text field.
    pub suggest: &'static [&'static str],
    /// A short hint under the field.
    pub hint: &'static str,
}

const fn f(key: &'static str, label: &'static str, kind: FieldKind) -> Field {
    Field {
        key,
        label,
        kind,
        required: false,
        suggest: &[],
        hint: "",
    }
}

const fn req(key: &'static str, label: &'static str, kind: FieldKind) -> Field {
    Field {
        required: true,
        ..f(key, label, kind)
    }
}

/// A list of tables inside a widget (`series` of a graph, `cases` of a switch).
#[derive(Clone, Copy, Debug)]
pub struct List {
    pub key: &'static str,
    /// Name of one entry ("Line", "Case").
    pub item: &'static str,
    pub fields: &'static [Field],
    pub min: usize,
    pub max: usize,
    /// A new entry, as TOML.
    pub new: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub struct TypeInfo {
    /// `type = "..."`.
    pub name: &'static str,
    pub title: &'static str,
    pub icon: &'static str,
    /// Size of a new widget in cells.
    pub size: (u32, u32),
    /// Fields besides label, icon, icon_color, font_size, accent, confirm and timeout_ms.
    pub fields: &'static [Field],
    pub list: Option<List>,
    /// It runs commands: show `timeout_ms`.
    pub timeout: bool,
    /// `confirm = true` is allowed.
    pub confirm: bool,
    /// `icon`, `icon_color` and `font_size` are allowed (see `Widget::icon_allowed`).
    pub picture: bool,
    /// A fresh widget of this type, as TOML (without its place).
    pub new: &'static str,
}

use FieldKind::*;

const INTERVAL: FieldKind = Int {
    min: 100,
    max: 3_600_000,
    step: 500,
    seed: 1000,
};

/// Built-in sources of graph lines (see `sensors::Source`).
pub const SOURCES: &[&str] = &[
    "cpu",
    "mem",
    "swap",
    "temp",
    "gpu",
    "gpu-mem",
    "net:rx",
    "net:tx",
    "disk:read",
    "disk:write",
];

const SERIES: List = List {
    key: "series",
    item: "Line",
    fields: &[
        Field {
            suggest: SOURCES,
            hint: "built in; or leave empty and give a command",
            ..f("source", "Source", Text)
        },
        Field {
            hint: "prints a number",
            ..f("exec", "Command", Command)
        },
        f("label", "Label", Text),
        f("color", "Color", Color),
        f(
            "field",
            "Which number of the output",
            Int {
                min: 1,
                max: 64,
                step: 1,
                seed: 1,
            },
        ),
        Field {
            hint: "run the command while the overlay is closed too",
            ..f("always", "Always", Bool { default: false })
        },
    ],
    min: 1,
    max: crate::config::MAX_SERIES,
    new: "source = \"cpu\"\nlabel = \"CPU\"\n",
};

const CASES: List = List {
    key: "cases",
    item: "Case",
    fields: &[
        req("label", "Label", Text),
        Field {
            hint: "compared with the output of state; * and ? allowed; empty: the label",
            ..f("value", "Value", Text)
        },
        Field {
            hint: "runs when the segment is tapped",
            ..f("exec", "Command", Command)
        },
        f("accent", "Color", Color),
        Field {
            hint: "marked when no other case matches",
            ..f("default", "Default", Bool { default: false })
        },
    ],
    min: 2,
    max: 8,
    new: "label = \"New\"\nexec = \"\"\n",
};

pub const TYPES: &[TypeInfo] = &[
    TypeInfo {
        name: "button",
        title: "Button",
        icon: "▢",
        size: (1, 1),
        fields: &[
            req("exec", "Command", Command),
            Field {
                hint: "close the overlay afterwards; unset: [overlay] close_after_action",
                ..f("close", "Close after", Tri)
            },
        ],
        list: None,
        timeout: false,
        confirm: true,
        picture: true,
        new: "type = \"button\"\nlabel = \"Button\"\nexec = \"\"\n",
    },
    TypeInfo {
        name: "toggle",
        title: "Toggle",
        icon: "◐",
        size: (2, 1),
        fields: &[
            req("on", "Command for on", Command),
            req("off", "Command for off", Command),
            Field {
                hint: "prints true/false or answers by its exit code",
                ..f("state", "State", Command)
            },
            f("indicator", "Small switch", Bool { default: true }),
        ],
        list: None,
        timeout: true,
        confirm: true,
        picture: true,
        new: "type = \"toggle\"\nlabel = \"Toggle\"\non = \"\"\noff = \"\"\n",
    },
    TypeInfo {
        name: "switch",
        title: "Switch",
        icon: "☰",
        size: (4, 1),
        fields: &[
            Field {
                hint: "prints the current case",
                ..f("state", "State", Command)
            },
            Field {
                hint: "case marked at first when there is no state",
                ..f("initial", "Initial", Text)
            },
        ],
        list: Some(CASES),
        timeout: true,
        confirm: true,
        picture: false,
        new: "type = \"switch\"\nlabel = \"Switch\"\ncases = [\n  { label = \"A\", exec = \"\" },\n  { label = \"B\", exec = \"\" },\n]\n",
    },
    TypeInfo {
        name: "slider",
        title: "Slider",
        icon: "━",
        size: (4, 1),
        fields: &[
            Field {
                hint: "{value} becomes the value",
                ..req("exec", "Command", Command)
            },
            Field {
                hint: "prints the value to start with",
                ..f("value", "Read value", Command)
            },
            f("min", "Minimum", Float { step: 1.0, seed: 0.0 }),
            f("max", "Maximum", Float { step: 1.0, seed: 100.0 }),
            f("step", "Step", Float { step: 0.5, seed: 1.0 }),
            f("unit", "Unit", Text),
        ],
        list: None,
        timeout: true,
        confirm: false,
        picture: false,
        new: "type = \"slider\"\nlabel = \"Slider\"\nexec = \"\"\n",
    },
    TypeInfo {
        name: "display",
        title: "Display",
        icon: "Aa",
        size: (2, 1),
        fields: &[
            Field {
                hint: "its output is shown",
                ..req("exec", "Command", Command)
            },
            f("interval_ms", "Every (ms)", INTERVAL),
        ],
        list: None,
        timeout: true,
        confirm: false,
        picture: false,
        new: "type = \"display\"\nlabel = \"Display\"\nexec = \"\"\n",
    },
    TypeInfo {
        name: "graph",
        title: "Graph",
        icon: "📈",
        size: (4, 2),
        fields: &[
            f("interval_ms", "Sample every (ms)", INTERVAL),
            f(
                "history",
                "Seconds shown",
                Int {
                    min: 5,
                    max: 3600,
                    step: 10,
                    seed: 60,
                },
            ),
            f("min", "Bottom of the scale", Float { step: 10.0, seed: 0.0 }),
            Field {
                hint: "unset: automatic",
                ..f("max", "Top of the scale", Float { step: 10.0, seed: 100.0 })
            },
            f("unit", "Unit", Text),
        ],
        list: Some(SERIES),
        timeout: true,
        confirm: false,
        picture: false,
        new: "type = \"graph\"\nlabel = \"CPU\"\nseries = [\n  { source = \"cpu\", label = \"CPU\" },\n]\n",
    },
    TypeInfo {
        name: "mirror",
        title: "Mirror",
        icon: "🔍",
        size: (2, 1),
        fields: &[Field {
            hint: "monitor (hyprctl monitors); empty: [mirror] output",
            ..f("output", "Monitor", Text)
        }],
        list: None,
        timeout: false,
        confirm: false,
        picture: true,
        new: "type = \"mirror\"\nlabel = \"Mirror\"\n",
    },
    TypeInfo {
        name: "workspaces",
        title: "Workspaces",
        icon: "▦",
        size: (2, 1),
        fields: &[],
        list: None,
        timeout: false,
        confirm: false,
        picture: true,
        new: "type = \"workspaces\"\nlabel = \"Workspaces\"\n",
    },
    TypeInfo {
        name: "windows",
        title: "Windows",
        icon: "⧉",
        size: (2, 1),
        fields: &[],
        list: None,
        timeout: false,
        confirm: false,
        picture: true,
        new: "type = \"windows\"\nlabel = \"Windows\"\n",
    },
    TypeInfo {
        name: "scratchpad",
        title: "Scratchpad",
        icon: "✎",
        size: (2, 1),
        fields: &[],
        list: None,
        timeout: false,
        confirm: false,
        picture: true,
        new: "type = \"scratchpad\"\nlabel = \"Scratchpad\"\n",
    },
    TypeInfo {
        name: "apps",
        title: "Apps",
        icon: "⊞",
        size: (2, 1),
        fields: &[],
        list: None,
        timeout: false,
        confirm: false,
        picture: true,
        new: "type = \"apps\"\nlabel = \"Apps\"\n",
    },
    TypeInfo {
        name: "streams",
        title: "Streams",
        icon: "▶",
        size: (2, 1),
        fields: &[],
        list: None,
        timeout: false,
        confirm: false,
        picture: true,
        new: "type = \"streams\"\nlabel = \"Streams\"\n",
    },
    TypeInfo {
        name: "touchapps",
        title: "Touch apps",
        icon: "☝",
        size: (2, 1),
        fields: &[],
        list: None,
        timeout: false,
        confirm: false,
        picture: true,
        new: "type = \"touchapps\"\nlabel = \"Touch apps\"\n",
    },
    TypeInfo {
        name: "stream",
        title: "Stream",
        icon: "◉",
        size: (2, 2),
        fields: &[Field {
            hint: "title or name of the stream; * and ? allowed",
            ..req("source", "Stream", Text)
        }],
        list: None,
        timeout: false,
        confirm: false,
        picture: false,
        new: "type = \"stream\"\nlabel = \"Stream\"\nsource = \"\"\n",
    },
    TypeInfo {
        name: "volume",
        title: "Volume",
        icon: "♪",
        size: (2, 1),
        fields: &[Field {
            suggest: &["panel", "master"],
            hint: "panel: opens every app's volume; master: slider of the default output",
            ..f("mode", "Mode", Text)
        }],
        list: None,
        timeout: false,
        confirm: false,
        picture: true,
        new: "type = \"volume\"\nlabel = \"Volume\"\n",
    },
];

/// Ready-made widgets: name and TOML (without the place).
pub const TEMPLATES: &[(&str, &str)] = &[
    (
        "Clock",
        "type = \"display\"\nlabel = \"Time\"\nexec = \"date +%H:%M\"\ninterval_ms = 5000\nw = 2\n",
    ),
    (
        "Battery",
        "type = \"display\"\nlabel = \"Battery\"\nexec = \"cat /sys/class/power_supply/BAT*/capacity 2>/dev/null | head -1 | sed 's/$/ %/'\"\ninterval_ms = 30000\nw = 2\n",
    ),
    (
        "Volume",
        "type = \"slider\"\nlabel = \"Volume\"\nexec = \"wpctl set-volume @DEFAULT_AUDIO_SINK@ {value}%\"\nvalue = \"wpctl get-volume @DEFAULT_AUDIO_SINK@ | awk '{print $2 * 100}'\"\nunit = \"%\"\nw = 4\n",
    ),
    (
        "Brightness",
        "type = \"slider\"\nlabel = \"Brightness\"\nexec = \"brightnessctl -q set {value}%\"\nvalue = \"brightnessctl -m | cut -d, -f4\"\nmin = 1\nunit = \"%\"\nw = 4\n",
    ),
    (
        "Mic mute",
        "type = \"toggle\"\nlabel = \"Mic off\"\non = \"wpctl set-mute @DEFAULT_AUDIO_SOURCE@ 1\"\noff = \"wpctl set-mute @DEFAULT_AUDIO_SOURCE@ 0\"\nstate = \"wpctl get-volume @DEFAULT_AUDIO_SOURCE@ | grep -q MUTED\"\naccent = \"#e5534b\"\nw = 2\n",
    ),
    (
        "Do not disturb",
        "type = \"toggle\"\nlabel = \"Do not disturb\"\non = \"makoctl mode -a do-not-disturb\"\noff = \"makoctl mode -r do-not-disturb\"\nstate = \"makoctl mode | grep -q do-not-disturb\"\nw = 2\n",
    ),
    (
        "Play / pause",
        "type = \"button\"\nlabel = \"⏯\"\nexec = \"playerctl play-pause\"\n",
    ),
    (
        "Power profile",
        "type = \"switch\"\nlabel = \"Power profile\"\nstate = \"powerprofilesctl get\"\ncases = [\n  { value = \"power-saver\", label = \"Saver\", exec = \"powerprofilesctl set power-saver\" },\n  { value = \"balanced\", label = \"Balanced\", exec = \"powerprofilesctl set balanced\" },\n  { value = \"performance\", label = \"Max\", exec = \"powerprofilesctl set performance\" },\n]\nw = 4\n",
    ),
    (
        "CPU graph",
        "type = \"graph\"\nlabel = \"CPU\"\nseries = [\n  { source = \"cpu\", label = \"CPU\" },\n]\nw = 4\nh = 2\n",
    ),
    (
        "Temperatures",
        "type = \"graph\"\nlabel = \"Temperatures\"\nseries = [\n  { source = \"temp\", label = \"CPU\" },\n  { source = \"temp:amdgpu\", label = \"GPU\" },\n]\nw = 4\nh = 2\n",
    ),
    (
        "Lock",
        "type = \"button\"\nlabel = \"Lock\"\nexec = \"loginctl lock-session\"\nclose = true\nconfirm = true\nw = 2\n",
    ),
];

pub fn info(name: &str) -> Option<&'static TypeInfo> {
    TYPES.iter().find(|t| t.name == name)
}

/// `type` of a widget table.
pub fn type_of(t: &Table) -> &str {
    t.get("type").and_then(Value::as_str).unwrap_or("")
}

/// The keys of the place; the editor owns them.
pub const PLACE_KEYS: [&str; 4] = ["col", "row", "w", "h"];

fn parse(text: &str) -> Table {
    toml::from_str(text).unwrap_or_default()
}

/// A fresh widget of a type, and its size in cells.
pub fn new_widget(name: &str) -> Option<(Table, (u32, u32))> {
    let t = info(name)?;
    Some((parse(t.new), t.size))
}

/// A template: the widget (its place keys taken out) and its size in cells.
pub fn template(k: usize) -> Option<(Table, (u32, u32))> {
    let (_, text) = TEMPLATES.get(k)?;
    let mut t = parse(text);
    let size = |t: &mut Table, key: &str| {
        t.remove(key)
            .and_then(|v| v.as_integer())
            .map_or(1, |v| v.clamp(1, 32) as u32)
    };
    let (w, h) = (size(&mut t, "w"), size(&mut t, "h"));
    Some((t, (w, h)))
}

/// A new entry of a widget's list.
pub fn new_item(list: &List) -> Table {
    parse(list.new)
}

/// The widget a table describes at `place`, checked like the config file is, in the
/// rest of the config `ctx` (a mirror widget needs `[mirror] output`, for example).
pub fn check(t: &Table, place: Place, ctx: &Config) -> Result<Widget, String> {
    let mut t = t.clone();
    for (k, v) in PLACE_KEYS
        .iter()
        .zip([place.col, place.row, place.w, place.h])
    {
        t.insert((*k).into(), Value::Integer(v.into()));
    }
    // Required fields left empty: say which, not what serde makes of it.
    if let Some(info) = info(type_of(&t)) {
        for f in info.fields.iter().filter(|f| f.required) {
            if t.get(f.key)
                .and_then(Value::as_str)
                .is_none_or(str::is_empty)
            {
                return Err(format!("{} is empty", f.label));
            }
        }
        if let Some(list) = info.list {
            let n = t
                .get(list.key)
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            if n < list.min {
                return Err(format!("needs at least {} × {}", list.min, list.item));
            }
        }
    }
    if let Some(series) = t.get("series").and_then(Value::as_array) {
        for (k, s) in series.iter().enumerate() {
            let has = |key| {
                s.get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|v| !v.trim().is_empty())
            };
            if !has("source") && !has("exec") {
                return Err(format!("Line {}: give a source or a command", k + 1));
            }
        }
    }
    let w: Widget = Value::Table(t)
        .try_into()
        .map_err(|e: toml::de::Error| e.message().to_string())?;
    // The rest of the rules (switch cases, graph sources, timeouts …) as in the config.
    let mut c = ctx.clone();
    c.grid.columns = 32;
    c.grid.rows = 32;
    c.widget = vec![w.clone()];
    c.check().map_err(|e| {
        // "Widget 1: ..." / "\"Label\": ..." -> the part after the name.
        e.split_once(": ").map_or(e.clone(), |(_, r)| r.to_string())
    })?;
    Ok(w)
}

/// What the ▶ Test button runs for a widget: a command that only reads where there is
/// one (state, value, display), else the widget's own command.
pub fn test_command(t: &Table) -> Option<String> {
    let s = |k: &str| {
        t.get(k)
            .and_then(Value::as_str)
            .filter(|v| !v.trim().is_empty())
            .map(str::to_string)
    };
    match type_of(t) {
        "button" | "display" => s("exec"),
        "toggle" | "switch" => s("state"),
        "slider" => s("value"),
        "graph" => t
            .get("series")
            .and_then(Value::as_array)
            .and_then(|a| {
                a.iter()
                    .find_map(|v| v.get("exec").and_then(Value::as_str).map(str::to_string))
            })
            .filter(|c| !c.trim().is_empty()),
        _ => None,
    }
}

/// Where a field lives: in the widget, or in entry `item` of its list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FieldRef {
    pub item: Option<usize>,
    pub field: Field,
}

impl PartialEq for Field {
    fn eq(&self, o: &Self) -> bool {
        self.key == o.key && self.kind == o.kind
    }
}

/// The table a field is in.
pub fn table_of<'a>(t: &'a Table, r: &FieldRef) -> Option<&'a Table> {
    match r.item {
        None => Some(t),
        Some(k) => {
            let list = info(type_of(t))?.list?;
            t.get(list.key)?.as_array()?.get(k)?.as_table()
        }
    }
}

fn table_of_mut<'a>(t: &'a mut Table, r: &FieldRef) -> Option<&'a mut Table> {
    match r.item {
        None => Some(t),
        Some(k) => {
            let list = info(type_of(t))?.list?;
            t.get_mut(list.key)?
                .as_array_mut()?
                .get_mut(k)?
                .as_table_mut()
        }
    }
}

pub fn get<'a>(t: &'a Table, r: &FieldRef) -> Option<&'a Value> {
    table_of(t, r)?.get(r.field.key)
}

/// Sets a field (`None` removes the key).
pub fn set(t: &mut Table, r: &FieldRef, v: Option<Value>) {
    if let Some(t) = table_of_mut(t, r) {
        match v {
            Some(v) => {
                t.insert(r.field.key.into(), v);
            }
            None => {
                t.remove(r.field.key);
            }
        }
    }
}

/// Text of a text or command field ("" if unset).
pub fn text(t: &Table, r: &FieldRef) -> String {
    get(t, r)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// Sets a text field; an empty optional one is removed.
pub fn set_text(t: &mut Table, r: &FieldRef, s: &str) {
    let keep = r.field.required || !s.is_empty();
    set(t, r, keep.then(|| Value::String(s.into())));
}

/// A number field as f64 (`None`: unset).
pub fn number(t: &Table, r: &FieldRef) -> Option<f64> {
    match get(t, r)? {
        Value::Integer(i) => Some(*i as f64),
        Value::Float(f) => Some(*f),
        _ => None,
    }
}

/// − / + on a number field.
pub fn step(t: &mut Table, r: &FieldRef, dir: i64) {
    let v = match r.field.kind {
        Int {
            min,
            max,
            step,
            seed,
        } => {
            let v = match number(t, r) {
                Some(v) => (v as i64 + dir * step).clamp(min, max),
                None => seed,
            };
            Value::Integer(v)
        }
        Float { step, seed } => {
            let v = match number(t, r) {
                Some(v) => ((v + dir as f64 * step) / step).round() * step,
                None => seed,
            };
            // Whole numbers stay whole in the file (min = 1, not 1.0).
            if v.fract() == 0.0 && v.abs() < 1e15 {
                Value::Integer(v as i64)
            } else {
                Value::Float(v)
            }
        }
        _ => return,
    };
    set(t, r, Some(v));
}

/// Number shown in a field ("auto" when unset).
pub fn number_text(t: &Table, r: &FieldRef) -> String {
    match number(t, r) {
        Some(v) if v.fract() == 0.0 => format!("{v:.0}"),
        Some(v) => format!("{v}"),
        None => "auto".into(),
    }
}

/// A yes/no field with its default.
pub fn flag(t: &Table, r: &FieldRef) -> Option<bool> {
    get(t, r).and_then(Value::as_bool).or(match r.field.kind {
        Bool { default } => Some(default),
        _ => None,
    })
}

/// Toggles a yes/no field; its default is written by leaving the key out.
pub fn toggle(t: &mut Table, r: &FieldRef) {
    let Bool { default } = r.field.kind else {
        return;
    };
    let now = flag(t, r).unwrap_or(default);
    set(t, r, (!now != default).then_some(Value::Boolean(!now)));
}

/// The entries of the widget's list.
pub fn items(t: &Table) -> usize {
    info(type_of(t))
        .and_then(|i| i.list)
        .and_then(|l| t.get(l.key))
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
}

/// Adds, removes or moves an entry of the widget's list.
pub fn edit_list(t: &mut Table, f: impl FnOnce(&mut Vec<Value>, &List)) {
    let Some(list) = info(type_of(t)).and_then(|i| i.list) else {
        return;
    };
    let v = t
        .entry(list.key)
        .or_insert_with(|| Value::Array(Vec::new()));
    if let Some(a) = v.as_array_mut() {
        f(a, &list);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> Config {
        Config::parse("[mirror]\noutput = \"DP-1\"\n").unwrap()
    }

    const AT: Place = Place {
        col: 1,
        row: 1,
        w: 4,
        h: 2,
    };

    #[test]
    fn fresh_widgets_and_templates() {
        // Fresh widgets with commands are incomplete until a command is given.
        for t in TYPES {
            let (w, size) = new_widget(t.name).unwrap();
            assert_eq!(type_of(&w), t.name);
            assert_eq!(size, t.size);
            let needs = t.fields.iter().any(|f| f.required);
            assert_eq!(check(&w, AT, &ctx()).is_err(), needs, "{}", t.name);
        }
        // The form offers an icon where the config takes one.
        for t in TYPES {
            let (mut w, _) = new_widget(t.name).unwrap();
            for f in t.fields.iter().filter(|f| f.required) {
                w.insert(f.key.into(), "true".into());
            }
            w.insert("icon".into(), "firefox".into());
            w.insert("font_size".into(), Value::Integer(16));
            assert_eq!(check(&w, AT, &ctx()).is_ok(), t.picture, "{}", t.name);
        }
        for (k, (name, _)) in TEMPLATES.iter().enumerate() {
            let (w, (cw, ch)) = template(k).unwrap();
            assert!(!w.contains_key("w") && !w.contains_key("h"));
            check(
                &w,
                Place {
                    col: 1,
                    row: 1,
                    w: cw,
                    h: ch,
                },
                &ctx(),
            )
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        }
        assert_eq!(template(8).unwrap().1, (4, 2));
    }

    #[test]
    fn checks_name_the_problem() {
        let (mut w, _) = new_widget("button").unwrap();
        assert_eq!(check(&w, AT, &ctx()).unwrap_err(), "Command is empty");
        w.insert("exec".into(), "true".into());
        assert!(check(&w, AT, &ctx()).is_ok());
        w.insert("confirm".into(), true.into());
        assert!(check(&w, AT, &ctx()).is_ok());
        let (mut d, _) = new_widget("display").unwrap();
        d.insert("exec".into(), "date".into());
        d.insert("confirm".into(), true.into());
        assert!(check(&d, AT, &ctx()).unwrap_err().contains("confirm"));
        let (mut g, _) = new_widget("graph").unwrap();
        assert!(check(&g, AT, &ctx()).is_ok());
        edit_list(&mut g, |a, _| a.push(Value::Table(Table::new())));
        assert_eq!(
            check(&g, AT, &ctx()).unwrap_err(),
            "Line 2: give a source or a command"
        );
        let (mut s, _) = new_widget("switch").unwrap();
        assert!(check(&s, AT, &ctx()).is_ok());
        edit_list(&mut s, |a, _| {
            a.pop();
        });
        assert!(check(&s, AT, &ctx()).unwrap_err().contains("at least 2"));
    }

    #[test]
    fn fields_are_read_and_written() {
        let (mut g, _) = new_widget("graph").unwrap();
        let info = info("graph").unwrap();
        let field = |key| *info.fields.iter().find(|f| f.key == key).unwrap();
        let max = FieldRef {
            item: None,
            field: field("max"),
        };
        assert_eq!(number_text(&g, &max), "auto");
        step(&mut g, &max, 1);
        assert_eq!(g["max"], Value::Integer(100));
        step(&mut g, &max, 1);
        assert_eq!(number(&g, &max), Some(110.0));
        set(&mut g, &max, None);
        assert!(!g.contains_key("max"));
        // A field of the second line.
        edit_list(&mut g, |a, l| a.push(Value::Table(new_item(l))));
        let label = FieldRef {
            item: Some(1),
            field: SERIES.fields[2],
        };
        set_text(&mut g, &label, "Two");
        assert_eq!(text(&g, &label), "Two");
        assert_eq!(items(&g), 2);
        // Yes/no: the default is written by leaving the key out.
        let always = FieldRef {
            item: Some(0),
            field: SERIES.fields[5],
        };
        assert_eq!(flag(&g, &always), Some(false));
        toggle(&mut g, &always);
        assert_eq!(get(&g, &always), Some(&Value::Boolean(true)));
        toggle(&mut g, &always);
        assert_eq!(get(&g, &always), None);
        // An optional text set to "" goes away, a required one stays.
        let unit = FieldRef {
            item: None,
            field: field("unit"),
        };
        set_text(&mut g, &unit, "°C");
        set_text(&mut g, &unit, "");
        assert!(!g.contains_key("unit"));
        // Steps of decimals keep whole numbers whole.
        let (mut sl, _) = new_widget("slider").unwrap();
        let st = FieldRef {
            item: None,
            field: info_field("slider", "step"),
        };
        step(&mut sl, &st, 1);
        assert_eq!(sl["step"], Value::Integer(1));
        step(&mut sl, &st, 1);
        assert_eq!(sl["step"], Value::Float(1.5));
    }

    fn info_field(t: &str, key: &str) -> Field {
        *info(t)
            .unwrap()
            .fields
            .iter()
            .find(|f| f.key == key)
            .unwrap()
    }

    #[test]
    fn test_command_reads_where_it_can() {
        let (mut t, _) = template(4).unwrap(); // Mic mute
        assert!(test_command(&t).unwrap().contains("get-volume"));
        t.remove("state");
        assert_eq!(test_command(&t), None);
        assert_eq!(
            test_command(&template(0).unwrap().0).unwrap(),
            "date +%H:%M"
        );
    }
}
