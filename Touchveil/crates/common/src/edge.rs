//! Edges and corners where the gesture starts, and the rotation of the touchscreen.
//! Coordinates are normalized (0..1), (0, 0) is top left.

use serde::Deserialize;

/// Edge or corner where the gesture starts.
#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Edge {
    Left,
    #[default]
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// How the mirror of another monitor ([mirror]) is opened.
#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Trigger {
    /// Its own edge gesture (and the widget).
    #[default]
    Edge,
    /// Only the `mirror` widget and the tray menu.
    Button,
}

/// Side the panel slides in from.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Side {
    Left,
    #[default]
    Right,
    Top,
    Bottom,
}

impl std::fmt::Display for Edge {
    /// In words, e.g. "left edge" or "top left corner".
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Edge::Left => "left edge",
            Edge::Right => "right edge",
            Edge::Top => "top edge",
            Edge::Bottom => "bottom edge",
            Edge::TopLeft => "top left corner",
            Edge::TopRight => "top right corner",
            Edge::BottomLeft => "bottom left corner",
            Edge::BottomRight => "bottom right corner",
        })
    }
}

impl Edge {
    /// For corners, the panel slides in from the horizontal side of the corner.
    pub fn side(self) -> Side {
        match self {
            Edge::Left | Edge::TopLeft | Edge::BottomLeft => Side::Left,
            Edge::Right | Edge::TopRight | Edge::BottomRight => Side::Right,
            Edge::Top => Side::Top,
            Edge::Bottom => Side::Bottom,
        }
    }

    pub fn is_corner(self) -> bool {
        matches!(
            self,
            Edge::TopLeft | Edge::TopRight | Edge::BottomLeft | Edge::BottomRight
        )
    }

    /// Edge of a further gesture: `explicit`, or else the first of top, bottom, left and
    /// right that is not in `taken` (the edges of the other gestures).
    pub fn free(explicit: Option<Edge>, taken: &[Edge]) -> Result<Edge, String> {
        match explicit {
            Some(e) if taken.contains(&e) => Err(format!(
                "edge {e:?} is already taken by another gesture; choose another one"
            )),
            Some(e) => Ok(e),
            None => [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right]
                .into_iter()
                .find(|e| !taken.contains(e))
                .ok_or_else(|| "no free edge left; set one with edge = \"...\"".into()),
        }
    }

    /// Edge of the switcher's gesture: `explicit`, or else the bottom, or the first free
    /// edge if the bottom is in `taken`.
    pub fn switcher(explicit: Option<Edge>, taken: &[Edge]) -> Result<Edge, String> {
        let bottom = (!taken.contains(&Edge::Bottom)).then_some(Edge::Bottom);
        Edge::free(explicit.or(bottom), taken)
    }

    /// The edge or corner across the screen.
    pub fn opposite(self) -> Edge {
        match self {
            Edge::Left => Edge::Right,
            Edge::Right => Edge::Left,
            Edge::Top => Edge::Bottom,
            Edge::Bottom => Edge::Top,
            Edge::TopLeft => Edge::BottomRight,
            Edge::TopRight => Edge::BottomLeft,
            Edge::BottomLeft => Edge::TopRight,
            Edge::BottomRight => Edge::TopLeft,
        }
    }

    /// Is (x, y) in the start zone? `strip` is the width of the edge strip;
    /// corners are squares of twice the strip width so they are easy to hit.
    pub fn in_zone(self, x: f32, y: f32, strip: f32) -> bool {
        let c = strip * 2.0;
        match self {
            Edge::Left => x <= strip,
            Edge::Right => x >= 1.0 - strip,
            Edge::Top => y <= strip,
            Edge::Bottom => y >= 1.0 - strip,
            Edge::TopLeft => x <= c && y <= c,
            Edge::TopRight => x >= 1.0 - c && y <= c,
            Edge::BottomLeft => x <= c && y >= 1.0 - c,
            Edge::BottomRight => x >= 1.0 - c && y >= 1.0 - c,
        }
    }

    /// Distance away from the edge into the screen, from `start` to `cur`. For corners the
    /// larger of the two directions counts, so you can drag horizontally or vertically.
    pub fn inward(self, start: (f32, f32), cur: (f32, f32)) -> f32 {
        let right = cur.0 - start.0;
        let down = cur.1 - start.1;
        match self {
            Edge::Left => right,
            Edge::Right => -right,
            Edge::Top => down,
            Edge::Bottom => -down,
            Edge::TopLeft => right.max(down),
            Edge::TopRight => (-right).max(down),
            Edge::BottomLeft => right.max(-down),
            Edge::BottomRight => (-right).max(-down),
        }
    }
}

/// Rotates normalized raw coordinates of the touch device to the screen orientation.
/// `deg` is 0, 90, 180 or 270 (other values leave the coordinates unchanged).
pub fn rotate(deg: u16, x: f32, y: f32) -> (f32, f32) {
    match deg {
        90 => (1.0 - y, x),
        180 => (1.0 - x, 1.0 - y),
        270 => (y, 1.0 - x),
        _ => (x, y),
    }
}

/// Checks a `rotate` value from the config.
pub fn check_rotation(deg: u16) -> Result<u16, String> {
    match deg {
        0 | 90 | 180 | 270 => Ok(deg),
        _ => Err(format!("rotate = {deg}: allowed are 0, 90, 180, 270")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_edge_skips_taken_ones() {
        assert_eq!(Edge::free(None, &[Edge::Right, Edge::Left]), Ok(Edge::Top));
        assert_eq!(
            Edge::free(None, &[Edge::Top, Edge::Right]),
            Ok(Edge::Bottom)
        );
        assert_eq!(Edge::free(Some(Edge::Left), &[Edge::Right]), Ok(Edge::Left));
        assert!(Edge::free(Some(Edge::Right), &[Edge::Right]).is_err());
        let all = [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right];
        assert!(Edge::free(None, &all).is_err());
        assert_eq!(Edge::free(Some(Edge::TopLeft), &all), Ok(Edge::TopLeft));
    }

    #[test]
    fn edges_and_corners() {
        assert!(Edge::Right.in_zone(0.99, 0.5, 0.04));
        assert!(!Edge::Right.in_zone(0.9, 0.5, 0.04));
        assert!(Edge::Top.in_zone(0.5, 0.01, 0.04));
        assert!(Edge::BottomLeft.in_zone(0.05, 0.95, 0.04));
        assert!(!Edge::BottomLeft.in_zone(0.05, 0.5, 0.04));
        let near = |a: f32, b: f32| (a - b).abs() < 1e-6;
        assert!(near(Edge::Bottom.inward((0.5, 1.0), (0.5, 0.7)), 0.3));
        // Corner: dragging horizontally or vertically counts
        assert!(near(Edge::TopRight.inward((1.0, 0.0), (0.8, 0.1)), 0.2));
        assert!(near(Edge::TopRight.inward((1.0, 0.0), (0.95, 0.4)), 0.4));
        assert_eq!(Edge::TopRight.side(), Side::Right);
        assert_eq!(Edge::Top.side(), Side::Top);
        assert_eq!(Edge::Right.opposite(), Edge::Left);
        assert_eq!(Edge::TopRight.opposite(), Edge::BottomLeft);
    }

    #[test]
    fn rotation_maps_corners() {
        assert_eq!(rotate(0, 0.2, 0.3), (0.2, 0.3));
        assert_eq!(rotate(90, 0.0, 0.0), (1.0, 0.0));
        assert_eq!(rotate(180, 0.0, 0.0), (1.0, 1.0));
        assert_eq!(rotate(270, 0.0, 0.0), (0.0, 1.0));
        assert!(check_rotation(45).is_err());
    }

    #[test]
    fn edge_names_in_config() {
        #[derive(Deserialize)]
        struct C {
            edge: Edge,
        }
        let c: C = toml::from_str("edge = \"bottom-right\"").unwrap();
        assert_eq!(c.edge, Edge::BottomRight);
        assert!(toml::from_str::<C>("edge = \"middle\"").is_err());
    }
}
