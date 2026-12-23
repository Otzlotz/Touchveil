//! Pictures traced into filled vector shapes ("Vectorize" in the scratchpad).
//!
//! The shapes keep the coordinates of the traced picture; the element places them by
//! scaling that picture's size to its box. Their outlines are stored as SVG path data
//! with absolute `M`, `L`, `C` and `Z` only, so the SVG export can use them as they are.

use super::Rgba;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::sync::{Arc, OnceLock};

/// One filled shape of a traced picture.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct VShape {
    pub color: Rgba,
    pub d: String,
}

/// A step of an outline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmd {
    Move([f32; 2]),
    Line([f32; 2]),
    Cubic([f32; 2], [f32; 2], [f32; 2]),
    Close,
}

/// Reads path data written by `to_d` (absolute M, L, C, Z). Anything else ends it.
pub fn parse(d: &str) -> Vec<Cmd> {
    let mut out = Vec::new();
    let mut it = d.split_ascii_whitespace().peekable();
    let num = |it: &mut std::iter::Peekable<std::str::SplitAsciiWhitespace<'_>>| {
        it.next().and_then(|s| s.parse::<f32>().ok())
    };
    while let Some(tok) = it.next() {
        let (cmd, first) = tok.split_at(1.min(tok.len()));
        // The command letter may stick to its first number ("M10").
        let mut nums: Vec<f32> = Vec::new();
        if !first.is_empty() {
            match first.parse() {
                Ok(v) => nums.push(v),
                Err(_) => break,
            }
        }
        let need = match cmd {
            "M" | "L" => 2,
            "C" => 6,
            "Z" => 0,
            _ => break,
        };
        while nums.len() < need {
            match num(&mut it) {
                Some(v) => nums.push(v),
                None => return out,
            }
        }
        out.push(match cmd {
            "M" => Cmd::Move([nums[0], nums[1]]),
            "L" => Cmd::Line([nums[0], nums[1]]),
            "C" => Cmd::Cubic([nums[0], nums[1]], [nums[2], nums[3]], [nums[4], nums[5]]),
            _ => Cmd::Close,
        });
    }
    out
}

/// Writes the steps as path data that `parse` reads back.
pub fn to_d(cmds: &[Cmd]) -> String {
    let mut d = String::new();
    for c in cmds {
        let _ = match c {
            Cmd::Move(p) => write!(d, "M{:.2} {:.2} ", p[0], p[1]),
            Cmd::Line(p) => write!(d, "L{:.2} {:.2} ", p[0], p[1]),
            Cmd::Cubic(a, b, p) => write!(
                d,
                "C{:.2} {:.2} {:.2} {:.2} {:.2} {:.2} ",
                a[0], a[1], b[0], b[1], p[0], p[1]
            ),
            Cmd::Close => write!(d, "Z "),
        };
    }
    d.trim_end().to_string()
}

/// The outline as a tiny-skia path.
pub fn path(cmds: &[Cmd]) -> Option<tiny_skia::Path> {
    let mut pb = tiny_skia::PathBuilder::new();
    for c in cmds {
        match *c {
            Cmd::Move(p) => pb.move_to(p[0], p[1]),
            Cmd::Line(p) => pb.line_to(p[0], p[1]),
            Cmd::Cubic(a, b, p) => pb.cubic_to(a[0], a[1], b[0], b[1], p[0], p[1]),
            Cmd::Close => pb.close(),
        }
    }
    pb.finish()
}

/// The parsed outlines of a traced picture, made once and shared by its copies. Not saved.
#[derive(Clone, Default)]
pub struct Paths(Arc<OnceLock<Vec<(Rgba, tiny_skia::Path)>>>);

impl Paths {
    pub fn get(&self, shapes: &[VShape]) -> &[(Rgba, tiny_skia::Path)] {
        self.0.get_or_init(|| {
            shapes
                .iter()
                .filter_map(|s| Some((s.color, path(&parse(&s.d))?)))
                .collect()
        })
    }
}

impl std::fmt::Debug for Paths {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Paths")
    }
}

impl PartialEq for Paths {
    /// Only a cache of the shapes, which are compared instead.
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

/// Longest side a picture is traced at: larger ones are scaled down first, which keeps
/// tracing within a few seconds and the shapes few.
pub const TRACE_SIDE: u32 = 1024;

/// Traces an RGBA picture into filled shapes. Returns the size it was traced at.
pub fn trace(rgba: &image::RgbaImage) -> Result<([f32; 2], Vec<VShape>), String> {
    let (w, h) = rgba.dimensions();
    let scaled;
    let img = if w.max(h) > TRACE_SIDE {
        let k = TRACE_SIDE as f32 / w.max(h) as f32;
        let (nw, nh) = (
            ((w as f32 * k).round() as u32).max(1),
            ((h as f32 * k).round() as u32).max(1),
        );
        scaled = image::imageops::resize(rgba, nw, nh, image::imageops::FilterType::Triangle);
        &scaled
    } else {
        rgba
    };
    let (w, h) = img.dimensions();
    let color = vtracer::ColorImage {
        pixels: img.as_raw().clone(),
        width: w as usize,
        height: h as usize,
    };
    let doc = vtracer::Config::default()
        .build()
        .and_then(|p| p.run(&color))
        .map_err(|e| format!("tracing failed: {e}"))?;
    let shapes = doc
        .shapes
        .iter()
        .filter_map(|s| {
            let c = s.paint.color();
            let mut cmds = Vec::new();
            for sub in &s.path.subpaths {
                for cmd in &sub.commands {
                    let p = |q: &vtracer::PointF64| [q.x as f32, q.y as f32];
                    cmds.push(match cmd {
                        vtracer::ir::PathCmd::MoveTo(a) => Cmd::Move(p(a)),
                        vtracer::ir::PathCmd::LineTo(a) => Cmd::Line(p(a)),
                        vtracer::ir::PathCmd::CubicTo(a, b, e) => Cmd::Cubic(p(a), p(b), p(e)),
                        vtracer::ir::PathCmd::Close => Cmd::Close,
                    });
                }
            }
            (!cmds.is_empty() && c.a > 0).then(|| VShape {
                color: [c.r, c.g, c.b, c.a],
                d: to_d(&cmds),
            })
        })
        .collect();
    Ok(([w as f32, h as f32], shapes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_data_round_trips() {
        let cmds = vec![
            Cmd::Move([1.0, 2.5]),
            Cmd::Line([10.0, 2.0]),
            Cmd::Cubic([1.0, 2.0], [3.0, 4.0], [5.25, -6.0]),
            Cmd::Close,
        ];
        let d = to_d(&cmds);
        assert_eq!(
            d,
            "M1.00 2.50 L10.00 2.00 C1.00 2.00 3.00 4.00 5.25 -6.00 Z"
        );
        assert_eq!(parse(&d), cmds);
        assert!(path(&cmds).is_some());
        assert_eq!(
            parse("M1 2 Q3"),
            [Cmd::Move([1.0, 2.0])],
            "stops at the unknown"
        );
    }

    #[test]
    fn tracing_finds_the_shapes_of_a_picture() {
        // A red square on white.
        let img = image::RgbaImage::from_fn(64, 64, |x, y| {
            if (16..48).contains(&x) && (16..48).contains(&y) {
                image::Rgba([220, 30, 30, 255])
            } else {
                image::Rgba([255, 255, 255, 255])
            }
        });
        let (size, shapes) = trace(&img).unwrap();
        assert_eq!(size, [64.0, 64.0]);
        assert!(
            shapes.iter().any(|s| s.color[0] > 200 && s.color[1] < 80),
            "{shapes:?}"
        );
        assert!(shapes.iter().all(|s| !parse(&s.d).is_empty()));
    }
}
