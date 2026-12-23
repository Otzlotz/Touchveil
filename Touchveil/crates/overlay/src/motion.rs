//! Movement of the mirror's picture without fingers: springing back after a stretch,
//! the zoom of a double tap and the glide after a fling. Pure functions of time, so
//! that they can be tested without a window.

use std::time::{Duration, Instant};

/// Zoom and top left corner of the picture (see `Viewport::state`).
pub type State = (f32, (f32, f32));

/// Glides from one state to another, fast at first and slowing down (ease-out).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ease {
    pub from: State,
    pub to: State,
    pub duration: Duration,
    /// Zoom 1, centered at the end: the viewport is reset (it keeps centering then).
    pub home: bool,
}

impl Ease {
    /// The state after `t`, and whether the glide is over.
    pub fn at(&self, t: Duration) -> (State, bool) {
        let d = self.duration.as_secs_f32().max(1e-3);
        let f = (t.as_secs_f32() / d).clamp(0.0, 1.0);
        if f >= 1.0 {
            return (self.to, true);
        }
        let e = 1.0 - (1.0 - f).powi(3);
        let (z0, c0) = self.from;
        let (z1, c1) = self.to;
        // The zoom changes by the same factor per time, which looks even.
        let z = (z0.max(1e-3).ln() + (z1.max(1e-3).ln() - z0.max(1e-3).ln()) * e).exp();
        // The corner follows the scale, so that the point that stays put really does:
        // a linear corner would drift sideways in the middle of a big zoom change.
        let k = if (z1 - z0).abs() > 1e-4 {
            (z - z0) / (z1 - z0)
        } else {
            e
        };
        let c = (c0.0 + (c1.0 - c0.0) * k, c0.1 + (c1.1 - c0.1) * k);
        ((z, c), false)
    }
}

/// Panning that goes on after the fingers lift, slowing down by friction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fling {
    /// Free corner (without the rubber band's resistance).
    pub corner: (f32, f32),
    /// Window pixels per second.
    pub velocity: (f32, f32),
}

/// Time constant of the friction: the speed drops to a third in this time.
const FRICTION: f32 = 0.325;

/// Past the edge the picture brakes this much faster.
const EDGE_FRICTION: f32 = 0.045;

/// Below this speed (window pixels per second) the glide is over.
pub const MIN_SPEED: f32 = 25.0;

impl Fling {
    /// Moves on by `dt`. `outside` tells per axis whether the corner lies past the
    /// limits; there the picture brakes hard (rubber band) or stops (`stop_at_edge`).
    /// Returns whether it still moves.
    pub fn step(
        &mut self,
        dt: f32,
        outside: (bool, bool),
        bounds: Option<[(f32, f32); 2]>,
    ) -> bool {
        let brake = |v: f32, out: bool| {
            let tau = if out { EDGE_FRICTION } else { FRICTION };
            v * (-dt / tau).exp()
        };
        self.velocity = (
            brake(self.velocity.0, outside.0),
            brake(self.velocity.1, outside.1),
        );
        self.corner.0 += self.velocity.0 * dt;
        self.corner.1 += self.velocity.1 * dt;
        if let Some([bx, by]) = bounds {
            // Without the rubber band: stop dead at the edge.
            let stop = |c: &mut f32, v: &mut f32, (lo, hi): (f32, f32)| {
                if *c < lo || *c > hi {
                    *c = c.clamp(lo, hi);
                    *v = 0.0;
                }
            };
            stop(&mut self.corner.0, &mut self.velocity.0, bx);
            stop(&mut self.corner.1, &mut self.velocity.1, by);
        }
        self.velocity.0.hypot(self.velocity.1) >= MIN_SPEED
    }
}

/// Speed of the fingers' midpoint from its recent positions (time in seconds, oldest
/// first): from the samples of the last `FLING_WINDOW`, and zero if the fingers had
/// stopped before they lifted.
pub fn velocity(samples: &[(f32, (f32, f32))], now: f32) -> (f32, f32) {
    let Some(&(t1, p1)) = samples.last() else {
        return (0.0, 0.0);
    };
    if now - t1 > STOPPED {
        return (0.0, 0.0);
    }
    let Some(&(t0, p0)) = samples.iter().find(|(t, _)| t1 - t <= FLING_WINDOW) else {
        return (0.0, 0.0);
    };
    let dt = t1 - t0;
    if dt < 0.01 {
        return (0.0, 0.0);
    }
    ((p1.0 - p0.0) / dt, (p1.1 - p0.1) / dt)
}

/// Time over which the speed of a fling is measured (seconds).
pub const FLING_WINDOW: f32 = 0.1;

/// The fingers rested this long before lifting: no fling (seconds).
const STOPPED: f32 = 0.06;

/// From this speed (window pixels per second) on, lifting the fingers flings.
pub const FLING_SPEED: f32 = 300.0;

/// Two quick two-finger taps make a double tap.
#[derive(Clone, Copy, Debug, Default)]
pub struct Taps {
    /// Time and place of the last tap.
    last: Option<(Instant, (f32, f32))>,
}

/// A tap: fingers down for at most this long (seconds), without moving.
pub const TAP_TIME: f32 = 0.25;
/// Longest time between the two taps of a double tap (seconds).
const DOUBLE_TAP_GAP: f32 = 0.35;
/// Farthest the second tap may land from the first (window pixels).
const DOUBLE_TAP_SLOP: f32 = 80.0;

impl Taps {
    /// A tap at `at`; true if it completes a double tap.
    pub fn tap(&mut self, now: Instant, at: (f32, f32)) -> bool {
        if let Some((t, p)) = self.last {
            let gap = now.saturating_duration_since(t).as_secs_f32();
            if gap <= DOUBLE_TAP_GAP && (at.0 - p.0).hypot(at.1 - p.1) <= DOUBLE_TAP_SLOP {
                self.last = None;
                return true;
            }
        }
        self.last = Some((now, at));
        false
    }

    pub fn clear(&mut self) {
        self.last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    #[test]
    fn ease_starts_and_ends_exactly() {
        let e = Ease {
            from: (1.0, (640.0, 0.0)),
            to: (2.5, (-500.0, -300.0)),
            duration: ms(250),
            home: false,
        };
        assert_eq!(e.at(ms(0)), (e.from, false));
        assert_eq!(e.at(ms(250)), (e.to, true));
        assert_eq!(e.at(ms(900)), (e.to, true));
        // Monotonic, and more than half the way after half the time.
        let mut last = 1.0;
        for i in 1..25 {
            let ((z, _), done) = e.at(ms(i * 10));
            assert!(z >= last && !done);
            last = z;
        }
        assert!(e.at(ms(125)).0 .0 > 1.75);
    }

    #[test]
    fn ease_keeps_the_fixed_point_fixed() {
        // Zoom 1 -> 2 around window point (300, 200): the corner moves from c0 to c1
        // so that the source point there stays; at any time in between it stays too.
        let fit = 0.5;
        let (z0, z1) = (1.0f32, 2.0f32);
        let src = (100.0f32, 80.0f32);
        let at = (300.0f32, 200.0f32);
        let corner = |z: f32| (at.0 - src.0 * fit * z, at.1 - src.1 * fit * z);
        let e = Ease {
            from: (z0, corner(z0)),
            to: (z1, corner(z1)),
            duration: ms(300),
            home: false,
        };
        for i in 0..=30 {
            let ((z, c), _) = e.at(ms(i * 10));
            let x = (at.0 - c.0) / (fit * z);
            assert!((x - src.0).abs() < 0.01, "{i}: {x}");
        }
    }

    #[test]
    fn a_fling_slows_down_and_stops() {
        let mut f = Fling {
            corner: (0.0, 0.0),
            velocity: (-2000.0, 0.0),
        };
        let mut steps = 0;
        while f.step(1.0 / 60.0, (false, false), None) {
            steps += 1;
            assert!(steps < 600);
        }
        // About τ · v: 0.325 s · 2000 px/s.
        assert!(f.corner.0 < -600.0 && f.corner.0 > -660.0, "{f:?}");
        assert!(steps > 60, "{steps}");
    }

    #[test]
    fn a_fling_brakes_hard_past_the_edge_or_stops_there() {
        let mut free = Fling {
            corner: (0.0, 0.0),
            velocity: (2000.0, 0.0),
        };
        let mut hard = free;
        free.step(1.0 / 60.0, (true, false), None);
        assert!(free.velocity.0 < 2000.0 * 0.75);
        let bounds = Some([(-100.0, 40.0), (0.0, 0.0)]);
        assert!(hard.step(1.0 / 60.0, (false, false), bounds));
        assert!(!hard.step(1.0 / 60.0, (false, false), bounds));
        assert_eq!(hard.corner.0, 40.0);
    }

    #[test]
    fn velocity_of_the_last_moments() {
        let s: Vec<_> = (0..20)
            .map(|i| (i as f32 * 0.016, (i as f32 * 8.0, 100.0)))
            .collect();
        let now = 19.0 * 0.016;
        let (vx, vy) = velocity(&s, now);
        assert!((vx - 500.0).abs() < 1.0 && vy.abs() < 1e-3, "{vx}");
        // Resting before the lift: no fling.
        assert_eq!(velocity(&s, now + 0.2), (0.0, 0.0));
        assert_eq!(velocity(&[], now), (0.0, 0.0));
    }

    #[test]
    fn double_taps() {
        let t0 = Instant::now();
        let at = |s: u64| t0 + ms(s);
        let mut t = Taps::default();
        assert!(!t.tap(at(0), (100.0, 100.0)));
        assert!(t.tap(at(300), (130.0, 110.0)));
        // A third tap starts over.
        assert!(!t.tap(at(400), (130.0, 110.0)));
        // Too late, too far.
        assert!(!t.tap(at(1000), (130.0, 110.0)));
        assert!(!t.tap(at(1200), (400.0, 110.0)));
        t.clear();
        assert!(!t.tap(at(1300), (400.0, 110.0)));
    }
}
