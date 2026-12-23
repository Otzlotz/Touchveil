//! Recognizing custom gestures away from the edges (`[[gestures]]` swipe, tap, hold,
//! pinch): pure functions of where the fingers started and are now. The router gathers
//! the fingers that land together (holding their events back), asks [`decide`] after
//! every frame and either swallows them (a gesture fired) or passes everything on to the
//! applications (none will).

use std::time::Duration;
use touchveil_common::gesture::{Dir, Kind, Shape};

/// A tap: all fingers down and the first one up within this time.
pub const TAP_MAX: Duration = Duration::from_millis(300);
/// Fingers that moved less than this (share of the screen) count as still.
pub const SLOP: f32 = 0.03;
/// Undecided after this long: the fingers go to the applications.
const GIVE_UP: Duration = Duration::from_secs(2);
/// A pinch fires when the fingers' spread shrinks to this share (in) or grows to this
/// multiple (out) of where it started …
const PINCH_IN: f32 = 0.6;
const PINCH_OUT: f32 = 1.6;
/// … and changed by at least this much (share of the screen).
const PINCH_MIN: f32 = 0.02;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Outcome {
    /// Not clear yet: keep the fingers back.
    Wait,
    /// Gesture `index` fired.
    Fire(usize),
    /// None of the gestures: give the fingers to the applications.
    Reject,
}

/// Any gesture away from the edges: only then do new fingers wait for more.
pub fn anywhere(shapes: &[Shape]) -> bool {
    shapes.iter().any(|s| s.kind != Kind::Edge)
}

fn centroid(p: &[(f32, f32)]) -> (f32, f32) {
    let n = p.len().max(1) as f32;
    let (x, y) = p.iter().fold((0.0, 0.0), |a, b| (a.0 + b.0, a.1 + b.1));
    (x / n, y / n)
}

/// Mean distance of the fingers from their center.
fn spread(p: &[(f32, f32)]) -> f32 {
    let c = centroid(p);
    let n = p.len().max(1) as f32;
    p.iter()
        .map(|q| ((q.0 - c.0).powi(2) + (q.1 - c.1).powi(2)).sqrt())
        .sum::<f32>()
        / n
}

/// How far the fingers' center moved along `dir` (negative: the other way) and across.
pub fn along(dir: Dir, starts: &[(f32, f32)], cur: &[(f32, f32)]) -> (f32, f32) {
    let Some(v) = dir.vector() else {
        return (0.0, 0.0);
    };
    let (a, b) = (centroid(starts), centroid(cur));
    let d = (b.0 - a.0, b.1 - a.1);
    (d.0 * v.0 + d.1 * v.1, (d.0 * v.1 - d.1 * v.0).abs())
}

/// How many times a swipe or edge gesture has fired after moving `along` its direction:
/// once at `distance`, then every `repeat` further (if set).
pub fn steps(shape: &Shape, along: f32) -> u32 {
    if along < shape.distance {
        0
    } else if shape.repeat > 0.0 {
        1 + ((along - shape.distance) / shape.repeat) as u32
    } else {
        1
    }
}

/// What the gathered fingers do: `starts` and `cur` per finger (same order), `elapsed`
/// since the first came down, `gather` the time to wait for more fingers, `lifted`: the
/// first of them was just lifted.
pub fn decide(
    shapes: &[Shape],
    starts: &[(f32, f32)],
    cur: &[(f32, f32)],
    elapsed: Duration,
    gather: Duration,
    lifted: bool,
) -> Outcome {
    let n = starts.len();
    let moved = starts
        .iter()
        .zip(cur)
        .map(|(a, b)| ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt())
        .fold(0.0f32, f32::max);
    let cands: Vec<(usize, &Shape)> = shapes
        .iter()
        .enumerate()
        .filter(|(_, s)| s.kind != Kind::Edge && usize::from(s.fingers) == n)
        .collect();
    if lifted {
        let tap = cands
            .iter()
            .find(|(_, s)| s.kind == Kind::Tap && elapsed <= TAP_MAX && moved <= SLOP);
        return tap.map_or(Outcome::Reject, |&(i, _)| Outcome::Fire(i));
    }
    // More fingers may still come for a gesture with more of them.
    let more = elapsed < gather
        && shapes
            .iter()
            .any(|s| s.kind != Kind::Edge && usize::from(s.fingers) > n);
    if cands.is_empty() {
        return if more { Outcome::Wait } else { Outcome::Reject };
    }
    for &(i, s) in &cands {
        let fire = match s.kind {
            Kind::Swipe => {
                let (a, across) = along(s.dir, starts, cur);
                a >= s.distance && a >= 2.0 * across
            }
            Kind::Pinch => {
                let (s0, s1) = (spread(starts), spread(cur));
                s0 > 0.005
                    && match s.dir {
                        Dir::Out => s1 >= s0 * PINCH_OUT && s1 - s0 >= PINCH_MIN,
                        _ => s1 <= s0 * PINCH_IN && s0 - s1 >= PINCH_MIN,
                    }
            }
            Kind::Hold => moved <= SLOP && elapsed >= Duration::from_millis(s.hold_ms.into()),
            Kind::Tap | Kind::Edge => false,
        };
        if fire {
            return Outcome::Fire(i);
        }
    }
    if more {
        return Outcome::Wait;
    }
    if moved > SLOP {
        // Moving: only swipes and pinches are left, and a swipe only until the fingers
        // went well past its distance the wrong way.
        let movable = cands
            .iter()
            .any(|(_, s)| matches!(s.kind, Kind::Swipe | Kind::Pinch));
        if !movable {
            return Outcome::Reject;
        }
        let pinch = cands.iter().any(|(_, s)| s.kind == Kind::Pinch);
        let far = cands
            .iter()
            .filter(|(_, s)| s.kind == Kind::Swipe)
            .map(|(_, s)| s.distance)
            .fold(0.0f32, f32::max)
            * 1.5
            + SLOP;
        let (a, b) = (centroid(starts), centroid(cur));
        let went = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
        if !pinch && went > far {
            return Outcome::Reject;
        }
    }
    let only_taps = cands.iter().all(|(_, s)| s.kind == Kind::Tap);
    if only_taps && elapsed > TAP_MAX {
        return Outcome::Reject;
    }
    let longest_hold = cands
        .iter()
        .filter(|(_, s)| s.kind == Kind::Hold)
        .map(|(_, s)| Duration::from_millis(s.hold_ms.into()))
        .max()
        .unwrap_or_default();
    if elapsed > GIVE_UP.max(longest_hold + Duration::from_millis(500)) {
        return Outcome::Reject;
    }
    Outcome::Wait
}

#[cfg(test)]
mod tests {
    use super::*;
    use touchveil_common::Edge;

    fn shape(kind: Kind, fingers: u8, dir: Dir) -> Shape {
        Shape {
            kind,
            fingers,
            dir,
            edge: Edge::Right,
            distance: 0.15,
            hold_ms: 500,
            repeat: 0.0,
        }
    }

    const MS: fn(u64) -> Duration = Duration::from_millis;
    const GATHER: Duration = Duration::from_millis(60);

    fn three(x: f32, y: f32) -> Vec<(f32, f32)> {
        vec![(x, y), (x + 0.05, y), (x + 0.1, y + 0.02)]
    }

    #[test]
    fn swipes_fire_in_their_direction_only() {
        let shapes = [
            shape(Kind::Swipe, 3, Dir::Left),
            shape(Kind::Swipe, 3, Dir::Right),
        ];
        let s = three(0.5, 0.5);
        let d = |cur: Vec<(f32, f32)>| decide(&shapes, &s, &cur, MS(200), GATHER, false);
        assert_eq!(d(three(0.45, 0.5)), Outcome::Wait);
        assert_eq!(d(three(0.34, 0.51)), Outcome::Fire(0));
        assert_eq!(d(three(0.66, 0.5)), Outcome::Fire(1));
        // Diagonal: not left enough compared to across.
        assert_eq!(d(three(0.34, 0.4)), Outcome::Wait);
        // Straight up, far past every swipe distance: nobody wants it.
        assert_eq!(d(three(0.5, 0.2)), Outcome::Reject);
    }

    #[test]
    fn finger_counts_must_match() {
        let shapes = [
            shape(Kind::Swipe, 3, Dir::Left),
            shape(Kind::Swipe, 4, Dir::Left),
        ];
        let two = vec![(0.5, 0.5), (0.55, 0.5)];
        // Two fingers: a third or fourth may still come within the gathering time.
        assert_eq!(
            decide(&shapes, &two, &two, MS(20), GATHER, false),
            Outcome::Wait
        );
        assert_eq!(
            decide(&shapes, &two, &two, MS(70), GATHER, false),
            Outcome::Reject
        );
        let one = vec![(0.5, 0.5)];
        assert_eq!(
            decide(&shapes, &one, &one, MS(70), GATHER, false),
            Outcome::Reject
        );
        // Three fingers moving left fire the three-finger swipe.
        let s = three(0.5, 0.5);
        assert_eq!(
            decide(&shapes, &s, &three(0.3, 0.5), MS(150), GATHER, false),
            Outcome::Fire(0)
        );
    }

    #[test]
    fn taps_holds_and_pinches() {
        let shapes = [
            shape(Kind::Tap, 3, Dir::Left),
            shape(Kind::Hold, 4, Dir::Left),
            shape(Kind::Pinch, 3, Dir::In),
        ];
        let s = three(0.5, 0.5);
        // A quick lift without moving taps; a slow one or after moving does not.
        assert_eq!(
            decide(&shapes, &s, &s, MS(150), GATHER, true),
            Outcome::Fire(0)
        );
        assert_eq!(
            decide(&shapes, &s, &s, MS(400), GATHER, true),
            Outcome::Reject
        );
        assert_eq!(
            decide(&shapes, &s, &three(0.6, 0.5), MS(150), GATHER, true),
            Outcome::Reject
        );
        // Four fingers held still fire the hold after its time.
        let four = vec![(0.2, 0.2), (0.3, 0.2), (0.4, 0.2), (0.5, 0.25)];
        assert_eq!(
            decide(&shapes, &four, &four, MS(300), GATHER, false),
            Outcome::Wait
        );
        assert_eq!(
            decide(&shapes, &four, &four, MS(520), GATHER, false),
            Outcome::Fire(1)
        );
        let moved: Vec<(f32, f32)> = four.iter().map(|p| (p.0 + 0.1, p.1)).collect();
        assert_eq!(
            decide(&shapes, &four, &moved, MS(200), GATHER, false),
            Outcome::Reject
        );
        // Three fingers coming together pinch in.
        let wide = vec![(0.3, 0.3), (0.5, 0.3), (0.4, 0.5)];
        let close = vec![(0.38, 0.38), (0.42, 0.38), (0.4, 0.42)];
        assert_eq!(
            decide(&shapes, &wide, &close, MS(300), GATHER, false),
            Outcome::Fire(2)
        );
    }

    #[test]
    fn swipe_steps_repeat() {
        let mut s = shape(Kind::Swipe, 3, Dir::Up);
        assert_eq!(steps(&s, 0.1), 0);
        assert_eq!(steps(&s, 0.5), 1);
        s.repeat = 0.05;
        assert_eq!(steps(&s, 0.15), 1);
        assert_eq!(steps(&s, 0.26), 3);
        let up = along(Dir::Up, &[(0.5, 0.5)], &[(0.52, 0.3)]);
        assert!((up.0 - 0.2).abs() < 1e-6 && (up.1 - 0.02).abs() < 1e-6);
    }

    #[test]
    fn gives_up_eventually() {
        let shapes = [shape(Kind::Swipe, 3, Dir::Left)];
        let s = three(0.5, 0.5);
        assert_eq!(
            decide(&shapes, &s, &s, MS(1500), GATHER, false),
            Outcome::Wait
        );
        assert_eq!(
            decide(&shapes, &s, &s, MS(2600), GATHER, false),
            Outcome::Reject
        );
        let taps = [shape(Kind::Tap, 3, Dir::Left)];
        assert_eq!(
            decide(&taps, &s, &s, MS(350), GATHER, false),
            Outcome::Reject
        );
        assert!(!anywhere(&[Shape {
            kind: Kind::Edge,
            ..shapes[0]
        }]));
        assert!(anywhere(&shapes));
    }
}
