//! Geometry of the ink: the smooth curve through a stroke's points, recognizing rough
//! shapes, arrow heads and hit testing for the eraser. Shared by drawing and the exports,
//! so that they all look the same.

use super::ShapeKind;

/// A piece of a path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Seg {
    Move([f32; 2]),
    Line([f32; 2]),
    /// Quadratic curve: control point, end point.
    Quad([f32; 2], [f32; 2]),
}

fn mid(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0]
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// Smooth curve through a stroke's points: quadratic curves between the midpoints, with
/// the points as control points. A single point becomes a tiny line (a dot with round caps).
pub fn stroke_path(points: &[[f32; 2]]) -> Vec<Seg> {
    match points {
        [] => Vec::new(),
        [p] => vec![Seg::Move(*p), Seg::Line([p[0] + 0.01, p[1]])],
        [a, b] => vec![Seg::Move(*a), Seg::Line(*b)],
        _ => {
            let mut v = vec![Seg::Move(points[0])];
            v.push(Seg::Line(mid(points[0], points[1])));
            for w in points.windows(2).skip(1) {
                v.push(Seg::Quad(w[0], mid(w[0], w[1])));
            }
            v.push(Seg::Line(points[points.len() - 1]));
            v
        }
    }
}

/// Points along the smooth curve of a stroke, at most about `step` apart, so that pieces
/// cut from it keep its shape.
pub fn flatten(points: &[[f32; 2]], step: f32) -> Vec<[f32; 2]> {
    let mut out: Vec<[f32; 2]> = Vec::new();
    let mut at = [0.0, 0.0];
    for seg in stroke_path(points) {
        match seg {
            Seg::Move(p) => {
                out.push(p);
                at = p;
            }
            Seg::Line(p) => {
                out.push(p);
                at = p;
            }
            Seg::Quad(c, p) => {
                let n = ((dist(at, c) + dist(c, p)) / step.max(0.5)).ceil().max(1.0) as usize;
                for k in 1..=n {
                    let t = k as f32 / n as f32;
                    let u = 1.0 - t;
                    out.push([
                        u * u * at[0] + 2.0 * u * t * c[0] + t * t * p[0],
                        u * u * at[1] + 2.0 * u * t * c[1] + t * t * p[1],
                    ]);
                }
                at = p;
            }
        }
    }
    out
}

/// Length of an arrow head for a line width.
pub fn arrow_head_len(width: f32) -> f32 {
    (width * 4.0).max(14.0)
}

/// The two short lines of an arrow head at `to`, as (start, end) pairs.
pub fn arrow_head(from: [f32; 2], to: [f32; 2], width: f32) -> [[f32; 2]; 2] {
    let len = arrow_head_len(width);
    let angle = (to[1] - from[1]).atan2(to[0] - from[0]);
    let spread = 28f32.to_radians();
    let wing = |a: f32| [to[0] - len * a.cos(), to[1] - len * a.sin()];
    [wing(angle + spread), wing(angle - spread)]
}

/// Points around an ellipse (for hit testing and rubbing out).
pub fn ellipse_points(from: [f32; 2], to: [f32; 2], n: usize) -> Vec<[f32; 2]> {
    let c = mid(from, to);
    let rx = (to[0] - from[0]).abs() / 2.0;
    let ry = (to[1] - from[1]).abs() / 2.0;
    (0..=n)
        .map(|i| {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            [c[0] + rx * a.cos(), c[1] + ry * a.sin()]
        })
        .collect()
}

fn seg_dist(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    dist(p, [a[0] + t * dx, a[1] + t * dy])
}

/// The pieces of `line` that stay when circles of radius `reach` around `cuts` are rubbed
/// out. `closed`: the line is a loop (its last point joins the first).
pub fn cut(line: &[[f32; 2]], closed: bool, cuts: &[[f32; 2]], reach: f32) -> Vec<Vec<[f32; 2]>> {
    // Points close enough together that the gaps follow the eraser.
    let step = (reach / 2.0).max(0.5);
    let mut dense: Vec<[f32; 2]> = Vec::new();
    let mut ends: Vec<[f32; 2]> = line.to_vec();
    if closed && line.len() > 1 {
        ends.push(line[0]);
    }
    for w in ends.windows(2) {
        let (a, b) = (w[0], w[1]);
        let n = ((b[0] - a[0]).hypot(b[1] - a[1]) / step).ceil().max(1.0) as usize;
        for k in 0..n {
            let t = k as f32 / n as f32;
            dense.push([a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]);
        }
    }
    if let Some(last) = ends.last() {
        dense.push(*last);
    }
    let gone = |p: &[f32; 2]| {
        cuts.iter()
            .any(|c| (p[0] - c[0]).hypot(p[1] - c[1]) <= reach)
    };
    let mut pieces: Vec<Vec<[f32; 2]>> = Vec::new();
    let mut cur: Vec<[f32; 2]> = Vec::new();
    for p in &dense {
        if gone(p) {
            if cur.len() > 1 {
                pieces.push(std::mem::take(&mut cur));
            }
            cur.clear();
        } else {
            cur.push(*p);
        }
    }
    let untouched = pieces.is_empty() && cur.len() == dense.len();
    if cur.len() > 1 {
        pieces.push(cur);
    }
    if untouched {
        return vec![line.to_vec()];
    }
    // A loop cut open: the piece at the end continues into the one at the start.
    if closed && pieces.len() > 1 && !gone(&dense[0]) && !gone(&dense[dense.len() - 1]) {
        let first = pieces.remove(0);
        if let Some(last) = pieces.last_mut() {
            last.extend(first.into_iter().skip(1));
        }
    }
    pieces
}

/// Whether `p` lies inside the closed loop through `poly` (even-odd rule).
pub fn inside(poly: &[[f32; 2]], p: [f32; 2]) -> bool {
    let mut odd = false;
    let n = poly.len();
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + n - 1) % n];
        if (a[1] > p[1]) != (b[1] > p[1])
            && p[0] < (b[0] - a[0]) * (p[1] - a[1]) / (b[1] - a[1]) + a[0]
        {
            odd = !odd;
        }
    }
    odd
}

/// Whether `p` is within `reach` of the line through `points`.
pub fn near_polyline(points: &[[f32; 2]], p: [f32; 2], reach: f32) -> bool {
    match points {
        [] => false,
        [a] => dist(*a, p) <= reach,
        _ => points.windows(2).any(|w| seg_dist(p, w[0], w[1]) <= reach),
    }
}

/// Whether `p` is within `reach` of a shape's outline (or inside a filled one).
pub fn near_shape(
    kind: ShapeKind,
    from: [f32; 2],
    to: [f32; 2],
    fill: bool,
    p: [f32; 2],
    reach: f32,
) -> bool {
    let (x0, x1) = (from[0].min(to[0]), from[0].max(to[0]));
    let (y0, y1) = (from[1].min(to[1]), from[1].max(to[1]));
    match kind {
        ShapeKind::Rect => {
            let inside = p[0] >= x0 && p[0] <= x1 && p[1] >= y0 && p[1] <= y1;
            if fill && inside {
                return true;
            }
            let corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]];
            near_polyline(&corners, p, reach)
        }
        ShapeKind::Ellipse => {
            let c = mid(from, to);
            let (rx, ry) = ((x1 - x0) / 2.0, (y1 - y0) / 2.0);
            if fill && rx > 0.0 && ry > 0.0 {
                let r = ((p[0] - c[0]) / rx).powi(2) + ((p[1] - c[1]) / ry).powi(2);
                if r <= 1.0 {
                    return true;
                }
            }
            near_polyline(&ellipse_points(from, to, 48), p, reach)
        }
        ShapeKind::Line => seg_dist(p, from, to) <= reach,
        ShapeKind::Arrow => {
            seg_dist(p, from, to) <= reach
                || arrow_head(from, to, reach)
                    .iter()
                    .any(|w| seg_dist(p, to, *w) <= reach)
        }
    }
}

/// Turns a rough freehand line into a clean shape: a straight line, a rectangle or an
/// ellipse (with their box). `None` if it looks like none of them.
pub fn recognize(points: &[[f32; 2]]) -> Option<(ShapeKind, [f32; 2], [f32; 2])> {
    if points.len() < 4 {
        return None;
    }
    let length: f32 = points.windows(2).map(|w| dist(w[0], w[1])).sum();
    if length < 30.0 {
        return None;
    }
    let first = points[0];
    let last = points[points.len() - 1];
    let chord = dist(first, last);

    // Straight: hardly longer than the distance of its ends, and no bulge.
    if chord / length > 0.92 {
        let bulge = points
            .iter()
            .map(|p| seg_dist(*p, first, last))
            .fold(0.0, f32::max);
        if bulge < 0.06 * chord {
            return Some((ShapeKind::Line, first, last));
        }
    }

    // Closed: the ends meet again (close compared to the whole line and to its size).
    let b = super::Bounds::of_points(points)?;
    let (w, h) = (b.w(), b.h());
    if chord > 0.2 * length || chord > 0.25 * w.max(h) {
        return None;
    }
    if w < 12.0 || h < 12.0 {
        return None;
    }
    let (cx, cy) = ((b.x0 + b.x1) / 2.0, (b.y0 + b.y1) / 2.0);
    let n = points.len() as f32;
    // Average distance to an ellipse in the box (as a share of its radius) ...
    let err_ellipse = points
        .iter()
        .map(|p| {
            let r = (((p[0] - cx) / (w / 2.0)).powi(2) + ((p[1] - cy) / (h / 2.0)).powi(2)).sqrt();
            (r - 1.0).abs()
        })
        .sum::<f32>()
        / n;
    // ... and to the sides of the box (as a share of its smaller side).
    let err_rect = points
        .iter()
        .map(|p| {
            let d = (p[0] - b.x0)
                .abs()
                .min((p[0] - b.x1).abs())
                .min((p[1] - b.y0).abs())
                .min((p[1] - b.y1).abs());
            d / w.min(h)
        })
        .sum::<f32>()
        / n;
    let (from, to) = ([b.x0, b.y0], [b.x1, b.y1]);
    if err_rect < err_ellipse && err_rect < 0.08 {
        Some((ShapeKind::Rect, from, to))
    } else if err_ellipse < 0.15 {
        Some((ShapeKind::Ellipse, from, to))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cut_splits_lines_and_loops() {
        let line = [[0.0, 0.0], [100.0, 0.0]];
        let p = cut(&line, false, &[[50.0, 0.0]], 10.0);
        assert_eq!(p.len(), 2);
        assert!(p[0].last().unwrap()[0] < 41.0 && p[1][0][0] > 59.0);
        assert_eq!(
            cut(&line, false, &[[50.0, 30.0]], 10.0),
            vec![line.to_vec()]
        );
        assert!(cut(&line, false, &[[0.0, 0.0], [50.0, 0.0], [100.0, 0.0]], 30.0).is_empty());
        // A square cut once stays one piece, open where the eraser was.
        let sq = [[0.0, 0.0], [100.0, 0.0], [100.0, 100.0], [0.0, 100.0]];
        let p = cut(&sq, true, &[[50.0, 100.0]], 5.0);
        assert_eq!(p.len(), 1);
    }

    #[test]
    fn inside_a_loop() {
        let l = [[0.0, 0.0], [10.0, 0.0], [10.0, 10.0], [0.0, 10.0]];
        assert!(inside(&l, [5.0, 5.0]));
        assert!(!inside(&l, [15.0, 5.0]));
        assert!(!inside(&l[..2], [5.0, 0.0]), "two points enclose nothing");
    }

    fn wobble(i: usize) -> f32 {
        // Deterministic jitter of a few pixels, like a finger.
        ((i * 7919) % 13) as f32 / 13.0 * 4.0 - 2.0
    }

    #[test]
    fn rough_circle_becomes_an_ellipse() {
        let pts: Vec<[f32; 2]> = (0..60)
            .map(|i| {
                let a = i as f32 / 58.0 * std::f32::consts::TAU;
                [200.0 + 100.0 * a.cos() + wobble(i), 200.0 + 80.0 * a.sin()]
            })
            .collect();
        let (kind, from, to) = recognize(&pts).unwrap();
        assert_eq!(kind, ShapeKind::Ellipse);
        assert!((from[0] - 100.0).abs() < 6.0 && (to[1] - 280.0).abs() < 6.0);
    }

    #[test]
    fn rough_rectangle_becomes_a_rectangle() {
        let mut pts = Vec::new();
        let corners = [
            [0.0, 0.0],
            [300.0, 0.0],
            [300.0, 150.0],
            [0.0, 150.0],
            [0.0, 4.0],
        ];
        for w in corners.windows(2) {
            for i in 0..20 {
                let t = i as f32 / 20.0;
                let j = pts.len();
                pts.push([
                    w[0][0] + (w[1][0] - w[0][0]) * t + wobble(j),
                    w[0][1] + (w[1][1] - w[0][1]) * t + wobble(j + 3),
                ]);
            }
        }
        assert_eq!(recognize(&pts).unwrap().0, ShapeKind::Rect);
    }

    #[test]
    fn straight_stroke_becomes_a_line_and_scribbles_stay() {
        let line: Vec<[f32; 2]> = (0..30)
            .map(|i| [i as f32 * 10.0, 50.0 + wobble(i)])
            .collect();
        assert_eq!(recognize(&line).unwrap().0, ShapeKind::Line);
        let zigzag: Vec<[f32; 2]> = (0..30)
            .map(|i| [i as f32 * 10.0, if i % 2 == 0 { 0.0 } else { 60.0 }])
            .collect();
        assert_eq!(recognize(&zigzag), None);
        // An open curve (a "C") is neither closed nor straight.
        let c: Vec<[f32; 2]> = (0..40)
            .map(|i| {
                let a = 0.5 + i as f32 / 39.0 * 4.5;
                [100.0 * a.cos(), 100.0 * a.sin()]
            })
            .collect();
        assert_eq!(recognize(&c), None);
    }

    #[test]
    fn stroke_path_goes_through_the_ends() {
        let pts = [[0.0, 0.0], [10.0, 10.0], [20.0, 0.0], [30.0, 10.0]];
        let segs = stroke_path(&pts);
        assert_eq!(segs.first(), Some(&Seg::Move([0.0, 0.0])));
        assert_eq!(segs.last(), Some(&Seg::Line([30.0, 10.0])));
        assert_eq!(stroke_path(&[[1.0, 1.0]]).len(), 2);
    }
}
