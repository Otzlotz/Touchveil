//! Custom gestures (`[[gestures]]`): each one runs a Hyprland dispatcher or a shell
//! command. The daemon recognizes them (it only gets their shapes, see
//! `touchveil_common::gesture`); this module checks the config and turns it into those
//! shapes, keeping track of which config entry each sent shape belongs to.

use serde::Deserialize;
use touchveil_common::gesture::{Dir, Gestures, Kind, Shape, MAX_GESTURES};
use touchveil_common::Edge;

/// Default distance until a swipe or edge gesture fires (share of the screen).
const DISTANCE: f32 = 0.15;

/// One `[[gestures]]` entry.
#[derive(Deserialize, Clone, Debug, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct CustomGesture {
    pub kind: Kind,
    /// Fingers; default 3 (edge: the fingers of `[gesture]`).
    pub fingers: Option<u8>,
    /// swipe/edge: left, right, up, down (edge default: into the screen); pinch: in, out.
    pub direction: Option<Dir>,
    /// edge: where it starts (any edge or corner).
    pub edge: Option<Edge>,
    /// swipe/edge: distance until it fires, as a share of the screen.
    pub distance: f32,
    /// hold: how long the fingers rest.
    pub hold_ms: u32,
    /// swipe/edge: fire again every this much further (0 = once).
    pub repeat: f32,
    /// Hyprland dispatcher, the text after `hyprctl dispatch`.
    pub dispatch: Option<String>,
    /// Shell command instead of a dispatcher.
    pub exec: Option<String>,
    /// Text of the short hint when it fires; default: what it runs.
    pub label: String,
    /// Show that short hint.
    pub feedback: bool,
}

impl Default for CustomGesture {
    fn default() -> Self {
        Self {
            kind: Kind::Swipe,
            fingers: None,
            direction: None,
            edge: None,
            distance: DISTANCE,
            hold_ms: 500,
            repeat: 0.0,
            dispatch: None,
            exec: None,
            label: String::new(),
            feedback: true,
        }
    }
}

/// What a gesture runs.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Dispatch(String),
    Exec(String),
}

/// A checked gesture, ready to send and run.
#[derive(Clone, Debug, PartialEq)]
pub struct Ready {
    /// Index in `[[gestures]]` (for messages).
    pub entry: usize,
    pub shape: Shape,
    pub action: Action,
    pub label: String,
    pub feedback: bool,
}

/// The edges the overlay's own gestures use, with their section names.
pub type Taken = Vec<(Edge, &'static str)>;

/// Checks all entries: the usable ones in order, and a problem per entry that is left out.
pub fn compile(
    entries: &[CustomGesture],
    edge_fingers: u8,
    taken: &Taken,
) -> (Vec<Ready>, Vec<String>) {
    let mut ready: Vec<Ready> = Vec::new();
    let mut problems = Vec::new();
    for (i, g) in entries.iter().enumerate() {
        let name = format!("[[gestures]] #{}", i + 1);
        if ready.len() == MAX_GESTURES {
            problems.push(format!(
                "{name}: at most {MAX_GESTURES} gestures, the rest are off"
            ));
            break;
        }
        match check(g, edge_fingers, taken, &ready) {
            Ok((shape, action)) => {
                let label = if g.label.trim().is_empty() {
                    match &action {
                        Action::Dispatch(s) | Action::Exec(s) => s.trim().to_string(),
                    }
                } else {
                    g.label.trim().to_string()
                };
                ready.push(Ready {
                    entry: i,
                    shape,
                    action,
                    label,
                    feedback: g.feedback,
                });
            }
            Err(e) => problems.push(format!("{name}: {e} (this gesture is off)")),
        }
    }
    (ready, problems)
}

/// What the daemon gets.
pub fn shapes(ready: &[Ready], gather_ms: u32) -> Gestures {
    Gestures {
        gather_ms,
        shapes: ready.iter().map(|r| r.shape).collect(),
    }
}

fn check(
    g: &CustomGesture,
    edge_fingers: u8,
    taken: &Taken,
    before: &[Ready],
) -> Result<(Shape, Action), String> {
    let action = match (&g.dispatch, &g.exec) {
        (Some(d), None) if !d.trim().is_empty() => Action::Dispatch(d.trim().to_string()),
        (None, Some(e)) if !e.trim().is_empty() => Action::Exec(e.trim().to_string()),
        (Some(_), Some(_)) => return Err("set either dispatch or exec, not both".into()),
        _ => return Err("nothing to do: set dispatch = \"...\" or exec = \"...\"".into()),
    };
    let straight = |d: Option<Dir>, what: &str| match d {
        Some(d @ (Dir::Left | Dir::Right | Dir::Up | Dir::Down)) => Ok(d),
        Some(d) => Err(format!(
            "direction = {d:?} does not fit a {what}; use left, right, up or down"
        )),
        None => Err(format!(
            "a {what} needs direction = \"left\", \"right\", \"up\" or \"down\""
        )),
    };
    let mut edge = Edge::default();
    let dir = match g.kind {
        Kind::Edge => {
            edge = g.edge.ok_or("an edge gesture needs edge = \"...\"")?;
            if let Some((_, section)) = taken.iter().find(|t| t.0 == edge) {
                return Err(format!(
                    "edge {edge:?} is already used by {section}; choose another one"
                ));
            }
            if before
                .iter()
                .any(|r| r.shape.kind == Kind::Edge && r.shape.edge == edge)
            {
                return Err(format!(
                    "edge {edge:?} is already used by an earlier gesture; choose another one"
                ));
            }
            match g.direction {
                None => Dir::inward(edge),
                d => straight(d, "edge gesture")?,
            }
        }
        Kind::Swipe => straight(g.direction, "swipe")?,
        Kind::Pinch => match g.direction {
            None | Some(Dir::In) => Dir::In,
            Some(Dir::Out) => Dir::Out,
            Some(d) => {
                return Err(format!(
                    "direction = {d:?} does not fit a pinch; use in or out"
                ))
            }
        },
        Kind::Tap | Kind::Hold => Dir::Left, // unused
    };
    let fingers = match g.kind {
        Kind::Edge => {
            let f = g.fingers.unwrap_or(edge_fingers);
            if !(1..=10).contains(&f) {
                return Err("fingers: 1 to 10".into());
            }
            f
        }
        _ => {
            let f = g.fingers.unwrap_or(3);
            if !(3..=10).contains(&f) {
                // Two fingers scroll and zoom in apps.
                return Err("fingers: 3 to 10 (one and two fingers stay with the apps)".into());
            }
            f
        }
    };
    let finite = |v: f32, default: f32| if v.is_finite() { v } else { default };
    let repeat = finite(g.repeat, 0.0);
    Ok((
        Shape {
            kind: g.kind,
            fingers,
            dir,
            edge,
            distance: finite(g.distance, DISTANCE).clamp(0.02, 1.0),
            hold_ms: g.hold_ms.clamp(100, 10_000),
            repeat: if repeat > 0.0 {
                repeat.clamp(0.01, 1.0)
            } else {
                0.0
            },
        },
        action,
    ))
}

/// The arrow of the hint: a direction, or a symbol for taps and holds.
pub fn glyph(s: &Shape) -> &'static str {
    match (s.kind, s.dir) {
        (Kind::Tap, _) => "●",
        (Kind::Hold, _) => "◉",
        (Kind::Pinch, Dir::In) => "→←",
        (Kind::Pinch, _) => "←→",
        (_, Dir::Left) => "←",
        (_, Dir::Right) => "→",
        (_, Dir::Up) => "↑",
        (_, Dir::Down) => "↓",
        _ => "●",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Vec<CustomGesture> {
        #[derive(Deserialize)]
        struct T {
            gestures: Vec<CustomGesture>,
        }
        toml::from_str::<T>(text).unwrap().gestures
    }

    #[test]
    fn examples_compile() {
        let g = parse(
            r#"
            [[gestures]]
            fingers = 3
            direction = "left"
            dispatch = "workspace e+1"

            [[gestures]]
            kind = "edge"
            edge = "left"
            fingers = 2
            direction = "up"
            exec = "brightnessctl -q set 5%+"
            repeat = 0.05

            [[gestures]]
            kind = "edge"
            edge = "top-left"
            exec = "notes"
            label = "Notes"

            [[gestures]]
            kind = "pinch"
            fingers = 4
            dispatch = "killactive"
            feedback = false
            "#,
        );
        let (ready, problems) = compile(&g, 2, &vec![(Edge::Right, "[gesture]")]);
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(ready.len(), 4);
        assert_eq!(ready[0].shape.kind, Kind::Swipe);
        assert_eq!(ready[0].action, Action::Dispatch("workspace e+1".into()));
        assert_eq!(ready[0].label, "workspace e+1");
        assert_eq!(ready[1].shape.repeat, 0.05);
        assert_eq!(ready[2].shape.fingers, 2);
        assert_eq!(ready[2].shape.dir, Dir::inward(Edge::TopLeft));
        assert_eq!(ready[2].label, "Notes");
        assert_eq!(ready[3].shape.dir, Dir::In);
        assert!(!ready[3].feedback);
        let sent = shapes(&ready, 60);
        assert_eq!(sent.shapes.len(), 4);
    }

    #[test]
    fn bad_entries_are_left_out_with_a_reason() {
        let g = parse(
            r#"
            [[gestures]]
            fingers = 2
            direction = "left"
            dispatch = "x"

            [[gestures]]
            kind = "edge"
            edge = "right"
            exec = "x"

            [[gestures]]
            kind = "edge"
            edge = "left"
            exec = "a"

            [[gestures]]
            kind = "edge"
            edge = "left"
            exec = "b"

            [[gestures]]
            kind = "swipe"
            exec = "x"

            [[gestures]]
            kind = "tap"

            [[gestures]]
            kind = "hold"
            dispatch = "x"
            exec = "y"
            "#,
        );
        let (ready, problems) = compile(&g, 2, &vec![(Edge::Right, "[gesture]")]);
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].entry, 2);
        assert_eq!(problems.len(), 6, "{problems:?}");
        assert!(problems[0].contains("#1") && problems[0].contains("3 to 10"));
        assert!(problems[1].contains("[gesture]"));
        assert!(problems[2].contains("earlier gesture"));
        assert!(problems[3].contains("direction"));
        assert!(problems[4].contains("nothing to do"));
        assert!(problems[5].contains("not both"));
    }

    #[test]
    fn unknown_keys_are_an_error() {
        #[derive(Deserialize, Debug)]
        struct T {
            #[allow(dead_code)]
            gestures: Vec<CustomGesture>,
        }
        assert!(toml::from_str::<T>("[[gestures]]\nfinger = 3\n").is_err());
    }

    #[test]
    fn at_most_max_gestures() {
        let one = CustomGesture {
            direction: Some(Dir::Left),
            exec: Some("x".into()),
            ..CustomGesture::default()
        };
        let all = vec![one; MAX_GESTURES + 3];
        let (ready, problems) = compile(&all, 2, &Vec::new());
        assert_eq!(ready.len(), MAX_GESTURES);
        assert_eq!(problems.len(), 1);
    }
}
