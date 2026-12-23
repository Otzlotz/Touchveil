//! Custom gestures (`[[gestures]]`): what the daemon recognizes. The overlay reads them
//! from the config (with their actions) and sends the shapes to the daemon whenever the
//! config changes (`ToDaemon::Gestures`); the daemon answers `ToOverlay::Gesture` with
//! the index of the one it recognized, and the overlay runs its action.

use crate::Edge;
use serde::Deserialize;

/// At most this many gestures are sent to the daemon (one line).
pub const MAX_GESTURES: usize = 32;

#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// From an edge or corner, like the overlay's own gestures; no conflict with apps.
    Edge,
    /// Several fingers anywhere, moved in one direction.
    #[default]
    Swipe,
    /// Several fingers anywhere, touched and lifted quickly.
    Tap,
    /// Several fingers anywhere, held still.
    Hold,
    /// Several fingers anywhere, coming together (`in`) or apart (`out`).
    Pinch,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
    In,
    Out,
}

impl Dir {
    /// Unit vector of a straight direction (screen coordinates, y down).
    pub fn vector(self) -> Option<(f32, f32)> {
        match self {
            Dir::Left => Some((-1.0, 0.0)),
            Dir::Right => Some((1.0, 0.0)),
            Dir::Up => Some((0.0, -1.0)),
            Dir::Down => Some((0.0, 1.0)),
            Dir::In | Dir::Out => None,
        }
    }

    /// Straight into the screen from an edge (for corners: the horizontal side).
    pub fn inward(edge: Edge) -> Dir {
        match edge {
            Edge::Left | Edge::TopLeft | Edge::BottomLeft => Dir::Right,
            Edge::Right | Edge::TopRight | Edge::BottomRight => Dir::Left,
            Edge::Top => Dir::Down,
            Edge::Bottom => Dir::Up,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Dir::Left => "left",
            Dir::Right => "right",
            Dir::Up => "up",
            Dir::Down => "down",
            Dir::In => "in",
            Dir::Out => "out",
        }
    }

    fn parse(s: &str) -> Option<Dir> {
        Some(match s {
            "left" => Dir::Left,
            "right" => Dir::Right,
            "up" => Dir::Up,
            "down" => Dir::Down,
            "in" => Dir::In,
            "out" => Dir::Out,
            _ => return None,
        })
    }
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Edge => "edge",
            Kind::Swipe => "swipe",
            Kind::Tap => "tap",
            Kind::Hold => "hold",
            Kind::Pinch => "pinch",
        }
    }

    fn parse(s: &str) -> Option<Kind> {
        Some(match s {
            "edge" => Kind::Edge,
            "swipe" => Kind::Swipe,
            "tap" => Kind::Tap,
            "hold" => Kind::Hold,
            "pinch" => Kind::Pinch,
            _ => return None,
        })
    }
}

fn edge_name(e: Edge) -> &'static str {
    match e {
        Edge::Left => "left",
        Edge::Right => "right",
        Edge::Top => "top",
        Edge::Bottom => "bottom",
        Edge::TopLeft => "top-left",
        Edge::TopRight => "top-right",
        Edge::BottomLeft => "bottom-left",
        Edge::BottomRight => "bottom-right",
    }
}

fn parse_edge(s: &str) -> Option<Edge> {
    Some(match s {
        "left" => Edge::Left,
        "right" => Edge::Right,
        "top" => Edge::Top,
        "bottom" => Edge::Bottom,
        "top-left" => Edge::TopLeft,
        "top-right" => Edge::TopRight,
        "bottom-left" => Edge::BottomLeft,
        "bottom-right" => Edge::BottomRight,
        _ => return None,
    })
}

/// The shape of a gesture, as the daemon needs it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub kind: Kind,
    pub fingers: u8,
    /// Swipe and edge: the direction (edge default: into the screen); pinch: in or out.
    pub dir: Dir,
    /// Edge gestures: where they start.
    pub edge: Edge,
    /// Swipe and edge: distance (share of the screen) until it fires.
    pub distance: f32,
    /// Hold: milliseconds the fingers rest.
    pub hold_ms: u32,
    /// Swipe and edge: fire again every this much further (0 = once).
    pub repeat: f32,
}

impl Shape {
    /// `kind,fingers,dir,edge,distance,hold_ms,repeat` without spaces.
    pub fn encode(&self) -> String {
        format!(
            "{},{},{},{},{:.4},{},{:.4}",
            self.kind.name(),
            self.fingers,
            self.dir.name(),
            edge_name(self.edge),
            self.distance,
            self.hold_ms,
            self.repeat
        )
    }

    pub fn decode(s: &str) -> Option<Shape> {
        let f: Vec<&str> = s.split(',').collect();
        let [kind, fingers, dir, edge, distance, hold_ms, repeat] = f[..] else {
            return None;
        };
        let num = |s: &str| s.parse::<f32>().ok().filter(|v| v.is_finite() && *v >= 0.0);
        Some(Shape {
            kind: Kind::parse(kind)?,
            fingers: fingers.parse().ok().filter(|&n: &u8| n >= 1)?,
            dir: Dir::parse(dir)?,
            edge: parse_edge(edge)?,
            distance: num(distance)?,
            hold_ms: hold_ms.parse().ok()?,
            repeat: num(repeat)?,
        })
    }
}

/// What the overlay tells the daemon: the gestures and how long a new finger waits for
/// more (only while gestures away from the edges are set).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Gestures {
    pub gather_ms: u32,
    pub shapes: Vec<Shape>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shapes_round_trip() {
        let s = Shape {
            kind: Kind::Edge,
            fingers: 2,
            dir: Dir::Up,
            edge: Edge::BottomLeft,
            distance: 0.15,
            hold_ms: 500,
            repeat: 0.05,
        };
        assert_eq!(s.encode(), "edge,2,up,bottom-left,0.1500,500,0.0500");
        assert_eq!(Shape::decode(&s.encode()), Some(s));
        assert_eq!(Shape::decode("swipe,3,left,right,0.1,0"), None);
        assert_eq!(Shape::decode("swipe,0,left,right,0.1,0,0"), None);
        assert_eq!(Shape::decode("spin,3,left,right,0.1,0,0"), None);
        assert_eq!(Shape::decode("swipe,3,left,right,NaN,0,0"), None);
    }

    #[test]
    fn directions() {
        assert_eq!(Dir::inward(Edge::Right), Dir::Left);
        assert_eq!(Dir::inward(Edge::TopLeft), Dir::Right);
        assert_eq!(Dir::Up.vector(), Some((0.0, -1.0)));
        assert_eq!(Dir::In.vector(), None);
    }
}
