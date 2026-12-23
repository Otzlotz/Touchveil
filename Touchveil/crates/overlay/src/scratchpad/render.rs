//! Drawing the canvas with tiny-skia: the background pattern and the elements. Used for
//! the screen and for the PNG export.

use super::ink::{self, Seg};
use super::{Bounds, Element, Rgba, ShapeKind, View, MARKER_ALPHA};
use serde::Deserialize;
use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Rect, Stroke, Transform,
};

/// Pattern on the canvas (only on screen, not in the exports).
#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Pattern {
    None,
    #[default]
    Dots,
    Grid,
    Lines,
}

/// Spacing of the pattern at zoom 1 (logical pixels).
const PATTERN_STEP: f32 = 32.0;

fn paint(c: Rgba, alpha: f32) -> Paint<'static> {
    let mut p = Paint::default();
    let a = (f32::from(c[3]) * alpha).round().clamp(0.0, 255.0) as u8;
    p.set_color_rgba8(c[0], c[1], c[2], a);
    p.anti_alias = true;
    p
}

fn round_stroke(width: f32) -> Stroke {
    Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    }
}

fn path_of(segs: &[Seg]) -> Option<Path> {
    let mut pb = PathBuilder::new();
    for s in segs {
        match *s {
            Seg::Move(p) => pb.move_to(p[0], p[1]),
            Seg::Line(p) => pb.line_to(p[0], p[1]),
            Seg::Quad(c, p) => pb.quad_to(c[0], c[1], p[0], p[1]),
        }
    }
    pb.finish()
}

fn box_of(from: [f32; 2], to: [f32; 2]) -> Option<Rect> {
    Rect::from_ltrb(
        from[0].min(to[0]),
        from[1].min(to[1]),
        from[0].max(to[0]).max(from[0].min(to[0]) + 0.01),
        from[1].max(to[1]).max(from[1].min(to[1]) + 0.01),
    )
}

/// Outline of a shape (for arrows: the shaft and the head).
pub fn shape_path(kind: ShapeKind, from: [f32; 2], to: [f32; 2], width: f32) -> Option<Path> {
    match kind {
        ShapeKind::Rect => box_of(from, to).map(PathBuilder::from_rect),
        ShapeKind::Ellipse => box_of(from, to).and_then(PathBuilder::from_oval),
        ShapeKind::Line => path_of(&[Seg::Move(from), Seg::Line(to)]),
        ShapeKind::Arrow => {
            let [a, b] = ink::arrow_head(from, to, width);
            let mut pb = PathBuilder::new();
            pb.move_to(from[0], from[1]);
            pb.line_to(to[0], to[1]);
            pb.move_to(a[0], a[1]);
            pb.line_to(to[0], to[1]);
            pb.line_to(b[0], b[1]);
            pb.finish()
        }
    }
}

/// How pictures are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    /// Exports and previews: smoothly scaled straight from the picture, nothing kept.
    Export,
    /// The screen: smoothly scaled once for the size on screen and kept, then only copied
    /// (moving, drawing on top and erasing do not scale the picture again).
    Screen,
    /// The screen while the size changes (zooming, scaling a selection): a quick, coarser
    /// scaling, nothing kept.
    Moving,
}

/// Largest picture kept scaled for the screen, in pixels of the screen (zoomed in further,
/// only the part on screen is drawn, the slow way).
const SCALED_MAX_SCREENS: u64 = 3;

/// Draws a picture smoothly: `img` scaled into the box at `at` (`w` x `h`, world
/// coordinates), only its part `crop` if set.
#[allow(clippy::too_many_arguments)]
fn draw_smooth(
    pix: &mut Pixmap,
    img: &Pixmap,
    at: [f32; 2],
    w: f32,
    h: f32,
    crop: Option<[f32; 4]>,
    ts: Transform,
) {
    let pp = tiny_skia::PixmapPaint {
        quality: tiny_skia::FilterQuality::Bilinear,
        ..tiny_skia::PixmapPaint::default()
    };
    let Some([cx, cy, cw, ch]) = crop else {
        let t = ts
            .pre_translate(at[0], at[1])
            .pre_scale(w / img.width() as f32, h / img.height() as f32);
        pix.draw_pixmap(0, 0, img.as_ref(), &pp, t, None);
        return;
    };
    // Cropped: only the part in the box, cut out of the picture first (fast, and
    // nothing of the rest bleeds in at the edges).
    let (iw, ih) = (img.width() as f32, img.height() as f32);
    let x0 = (cx * iw).floor().clamp(0.0, iw - 1.0);
    let y0 = (cy * ih).floor().clamp(0.0, ih - 1.0);
    let x1 = ((cx + cw) * iw).ceil().clamp(x0 + 1.0, iw);
    let y1 = ((cy + ch) * ih).ceil().clamp(y0 + 1.0, ih);
    let Some(part) =
        tiny_skia::IntRect::from_xywh(x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32)
            .and_then(|r| img.clone_rect(r))
    else {
        return;
    };
    // Whole pixels were cut: place the part so that the crop lands on the box.
    let (sx, sy) = (w / (cw.max(1e-4) * iw), h / (ch.max(1e-4) * ih));
    let t = ts
        .pre_translate(at[0] - (cx * iw - x0) * sx, at[1] - (cy * ih - y0) * sy)
        .pre_scale(sx, sy);
    let clip = Rect::from_xywh(at[0], at[1], w.max(0.01), h.max(0.01)).and_then(|r| {
        let mut m = tiny_skia::Mask::new(pix.width(), pix.height())?;
        m.fill_path(
            &tiny_skia::PathBuilder::from_rect(r),
            FillRule::Winding,
            false,
            ts,
        );
        Some(m)
    });
    pix.draw_pixmap(0, 0, part.as_ref(), &pp, t, clip.as_ref());
}

/// Draws a picture for the screen without scaling all of it again on every frame (see
/// [`Quality`]). Returns false if it cannot (turned, or zoomed in too far), then it is
/// drawn smoothly.
#[allow(clippy::too_many_arguments)]
fn draw_fast(
    pix: &mut Pixmap,
    img: &Pixmap,
    file: &str,
    at: [f32; 2],
    w: f32,
    h: f32,
    crop: Option<[f32; 4]>,
    ts: Transform,
    quality: Quality,
) -> bool {
    if ts.kx != 0.0 || ts.ky != 0.0 || ts.sx <= 0.0 || ts.sy <= 0.0 {
        return false;
    }
    // The box on the screen (device pixels).
    let d = [
        ts.tx + at[0] * ts.sx,
        ts.ty + at[1] * ts.sy,
        w * ts.sx,
        h * ts.sy,
    ];
    let (iw, ih) = (img.width() as f32, img.height() as f32);
    let [cx, cy, cw, ch] = crop.unwrap_or([0.0, 0.0, 1.0, 1.0]);
    if quality == Quality::Moving {
        blit(pix, img, [cx * iw, cy * ih, cw * iw, ch * ih], d, false);
        return true;
    }
    let (pw, ph) = (d[2].round().max(1.0) as u32, d[3].round().max(1.0) as u32);
    let screen = u64::from(pix.width()) * u64::from(pix.height());
    if u64::from(pw) * u64::from(ph) > SCALED_MAX_SCREENS * screen {
        return false;
    }
    let Some((scaled, opaque)) = super::images::scaled(file, crop, pw, ph, || {
        let mut out = Pixmap::new(pw, ph)?;
        draw_smooth(
            &mut out,
            img,
            [0.0, 0.0],
            pw as f32,
            ph as f32,
            crop,
            Transform::identity(),
        );
        Some(out)
    }) else {
        return false;
    };
    let (x, y) = (d[0].round(), d[1].round());
    blit(
        pix,
        &scaled,
        [0.0, 0.0, pw as f32, ph as f32],
        [x, y, pw as f32, ph as f32],
        opaque,
    );
    true
}

/// Draws the part `s` of `src` (x, y, width, height in its pixels) into the box `d` of
/// `dst` (device pixels), nearest pixel, over what is there. Rows of an `opaque` picture
/// that are not scaled are copied whole.
pub fn blit(dst: &mut Pixmap, src: &Pixmap, s: [f32; 4], d: [f32; 4], opaque: bool) {
    let (dw, dh) = (dst.width() as i64, dst.height() as i64);
    let (sw, sh) = (src.width() as i64, src.height() as i64);
    if d[2] <= 0.0 || d[3] <= 0.0 || sw == 0 || sh == 0 {
        return;
    }
    let x0 = (d[0].round() as i64).clamp(0, dw);
    let x1 = ((d[0] + d[2]).round() as i64).clamp(0, dw);
    let y0 = (d[1].round() as i64).clamp(0, dh);
    let y1 = ((d[1] + d[3]).round() as i64).clamp(0, dh);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    // The source pixel of each column and row: its center mapped back.
    let map = |i: i64, d0: f32, dl: f32, s0: f32, sl: f32, max: i64| {
        let v = s0 + (i as f32 + 0.5 - d0) * sl / dl;
        (v.floor() as i64).clamp(0, max - 1) as usize
    };
    let xs: Vec<usize> = (x0..x1)
        .map(|x| map(x, d[0], d[2], s[0], s[2], sw))
        .collect();
    let straight = xs.last().unwrap() - xs[0] + 1 == xs.len();
    let (sw, dw) = (sw as usize, dw as usize);
    let sdata = src.data();
    let ddata = dst.data_mut();
    for y in y0..y1 {
        let sy = map(y, d[1], d[3], s[1], s[3], sh);
        let srow = &sdata[sy * sw * 4..(sy + 1) * sw * 4];
        let drow = &mut ddata[y as usize * dw * 4..(y as usize + 1) * dw * 4];
        let drow = &mut drow[x0 as usize * 4..x1 as usize * 4];
        if opaque && straight {
            drow.copy_from_slice(&srow[xs[0] * 4..(xs[0] + xs.len()) * 4]);
            continue;
        }
        for (dp, &sx) in drow.as_chunks_mut::<4>().0.iter_mut().zip(&xs) {
            let sp = &srow[sx * 4..sx * 4 + 4];
            match sp[3] {
                255 => dp.copy_from_slice(sp),
                0 => {}
                a => {
                    // Premultiplied: source + destination * (1 - source alpha).
                    let keep = 255 - u16::from(a);
                    for c in 0..4 {
                        dp[c] = sp[c] + ((u16::from(dp[c]) * keep + 127) / 255) as u8;
                    }
                }
            }
        }
    }
}

/// Draws one element; `ts` maps world coordinates to pixels.
pub fn draw_element(pix: &mut Pixmap, e: &Element, ts: Transform, quality: Quality) {
    match e {
        Element::Stroke {
            points,
            color,
            width,
            marker,
        } => {
            let alpha = if *marker { MARKER_ALPHA } else { 1.0 };
            if let Some(path) = path_of(&ink::stroke_path(points)) {
                pix.stroke_path(
                    &path,
                    &paint(*color, alpha),
                    &round_stroke(*width),
                    ts,
                    None,
                );
            }
        }
        Element::Shape {
            kind,
            from,
            to,
            color,
            width,
            fill,
        } => {
            let Some(path) = shape_path(*kind, *from, *to, *width) else {
                return;
            };
            if *fill && kind.can_fill() {
                pix.fill_path(&path, &paint(*color, 1.0), FillRule::Winding, ts, None);
            } else {
                pix.stroke_path(&path, &paint(*color, 1.0), &round_stroke(*width), ts, None);
            }
        }
        Element::Text {
            at,
            text,
            size,
            color,
            ..
        } => {
            if let Some(path) = super::text::fonts().path(text, *size, *at) {
                pix.fill_path(&path, &paint(*color, 1.0), FillRule::Winding, ts, None);
            }
        }
        Element::Image {
            at,
            w,
            h,
            file,
            crop,
            ..
        } => {
            let Some(img) = super::images::get(file) else {
                // Missing: a gray box in its place.
                if let Some(r) = Rect::from_xywh(at[0], at[1], w.max(1.0), h.max(1.0)) {
                    pix.fill_rect(r, &paint([128, 128, 128, 90], 1.0), ts, None);
                }
                return;
            };
            if quality == Quality::Export
                || !draw_fast(pix, &img, file, *at, *w, *h, *crop, ts, quality)
            {
                draw_smooth(pix, &img, *at, *w, *h, *crop, ts);
            }
        }
        Element::Vector {
            at,
            w,
            h,
            src,
            shapes,
            paths,
        } => {
            let t = ts
                .pre_translate(at[0], at[1])
                .pre_scale(w / src[0].max(1.0), h / src[1].max(1.0));
            for (color, path) in paths.get(shapes) {
                pix.fill_path(path, &paint(*color, 1.0), FillRule::Winding, t, None);
            }
        }
    }
}

/// Pixels of world coordinates on the screen: `k` is the scale factor of the window.
pub fn transform(view: View, k: f32) -> Transform {
    Transform::from_row(
        view.scale * k,
        0.0,
        0.0,
        view.scale * k,
        view.x * k,
        view.y * k,
    )
}

/// Fills the background and draws the pattern for the part `view` shows.
pub fn background(pix: &mut Pixmap, bg: Rgba, pattern: Pattern, view: View, k: f32) {
    let [r, g, b, _] = bg;
    pix.fill(tiny_skia::Color::from_rgba8(r, g, b, 255));
    if pattern == Pattern::None {
        return;
    }
    // Pattern a little lighter (or darker on a light background).
    let light = u32::from(r) + u32::from(g) + u32::from(b) > 384;
    let ink: Rgba = if light {
        [0, 0, 0, 40]
    } else {
        [255, 255, 255, 34]
    };
    let p = paint(ink, 1.0);
    // Wider spacing when zoomed out, so that it never gets too dense.
    let mut step = PATTERN_STEP;
    while step * view.scale < 16.0 {
        step *= 2.0;
    }
    let (w, h) = (pix.width() as f32, pix.height() as f32);
    let px = step * view.scale * k; // pixels between two marks
    let start = |offset: f32| (offset * k).rem_euclid(px);
    let (sx, sy) = (start(view.x), start(view.y));
    let id = Transform::identity();
    match pattern {
        Pattern::Dots => {
            let d = (1.5 * k).max(1.0) * 2.0;
            let mut y = sy;
            while y < h {
                let mut x = sx;
                while x < w {
                    if let Some(rc) = Rect::from_xywh(x - d / 2.0, y - d / 2.0, d, d) {
                        pix.fill_rect(rc, &p, id, None);
                    }
                    x += px;
                }
                y += px;
            }
        }
        Pattern::Grid | Pattern::Lines => {
            let t = k.max(1.0);
            let mut y = sy;
            while y < h {
                if let Some(rc) = Rect::from_xywh(0.0, y, w, t) {
                    pix.fill_rect(rc, &p, id, None);
                }
                y += px;
            }
            if pattern == Pattern::Grid {
                let mut x = sx;
                while x < w {
                    if let Some(rc) = Rect::from_xywh(x, 0.0, t, h) {
                        pix.fill_rect(rc, &p, id, None);
                    }
                    x += px;
                }
            }
        }
        Pattern::None => {}
    }
}

/// Draws the visible elements (except those in `hidden`) for `view`.
pub fn elements(
    pix: &mut Pixmap,
    elements: &[Element],
    hidden: &[usize],
    view: View,
    k: f32,
    quality: Quality,
) {
    let ts = transform(view, k);
    let size = (pix.width() as f32 / k, pix.height() as f32 / k);
    let seen: Bounds = view.visible(size);
    for (i, e) in elements.iter().enumerate() {
        if !hidden.contains(&i) && e.bounds().intersects(seen) {
            draw_element(pix, e, ts, quality);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strokes_and_shapes_reach_the_pixels() {
        let mut pix = Pixmap::new(100, 100).unwrap();
        background(
            &mut pix,
            [0, 0, 0, 255],
            Pattern::Dots,
            View::default(),
            1.0,
        );
        let red = [255, 0, 0, 255];
        let els = [
            Element::Stroke {
                points: vec![[10.0, 10.0], [50.0, 10.0], [90.0, 10.0]],
                color: red,
                width: 6.0,
                marker: false,
            },
            Element::Shape {
                kind: ShapeKind::Rect,
                from: [20.0, 40.0],
                to: [80.0, 90.0],
                color: [0, 0, 255, 255],
                width: 2.0,
                fill: true,
            },
        ];
        elements(&mut pix, &els, &[], View::default(), 1.0, Quality::Export);
        let px = |x, y| pix.pixel(x, y).unwrap();
        assert_eq!(px(50, 10).red(), 255);
        assert_eq!(px(50, 60).blue(), 255);
        assert_eq!(px(50, 30).red(), 0);
        // Hidden (being erased) and zoomed views.
        let mut pix2 = Pixmap::new(100, 100).unwrap();
        let v = View {
            x: -50.0,
            y: 0.0,
            scale: 2.0,
        };
        elements(&mut pix2, &els, &[1], v, 1.0, Quality::Export);
        assert_eq!(pix2.pixel(50, 20).unwrap().red(), 255);
        assert_eq!(pix2.pixel(50, 90).unwrap().blue(), 0, "hidden");
    }

    fn picture(w: u32, h: u32) -> String {
        let img = image::RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([(x % 251) as u8, (y % 241) as u8, 90, 255])
        });
        let mut b = Vec::new();
        img.write_to(&mut std::io::Cursor::new(&mut b), image::ImageFormat::Png)
            .unwrap();
        super::super::images::store(&b).unwrap().file
    }

    #[test]
    fn the_screen_draws_pictures_like_the_export() {
        let file = picture(300, 200);
        let view = View {
            x: 13.0,
            y: 7.0,
            scale: 1.5,
        };
        for crop in [None, Some([0.1, 0.2, 0.5, 0.6])] {
            let e = Element::Image {
                at: [5.0, 4.0],
                w: 150.0,
                h: 100.0,
                file: file.clone(),
                background: true,
                crop,
            };
            let draw = |q| {
                let mut pix = Pixmap::new(260, 180).unwrap();
                background(&mut pix, [0, 0, 0, 255], Pattern::None, view, 1.0);
                elements(&mut pix, std::slice::from_ref(&e), &[], view, 1.0, q);
                pix
            };
            let (slow, fast, quick) = (
                draw(Quality::Export),
                draw(Quality::Screen),
                draw(Quality::Moving),
            );
            // Away from the edges of the box (rounding), the colors match closely.
            for (x, y) in [(40, 40), (120, 90), (200, 150), (30, 160)] {
                let (a, b, c) = (
                    slow.pixel(x, y).unwrap(),
                    fast.pixel(x, y).unwrap(),
                    quick.pixel(x, y).unwrap(),
                );
                for (p, q) in [(a, b), (a, c)] {
                    let near = |u: u8, v: u8| u.abs_diff(v) <= 3;
                    assert!(
                        near(p.red(), q.red()) && near(p.green(), q.green()),
                        "{crop:?} at {x},{y}: {p:?} vs {q:?}"
                    );
                }
            }
            // Outside the box nothing is drawn.
            assert_eq!(fast.pixel(250, 5).unwrap().red(), 0);
        }
    }

    /// `cargo test --release -- --ignored --nocapture redraw_speed`
    #[test]
    #[ignore]
    fn redraw_speed() {
        let (sw, sh) = (2560, 1440);
        let file = picture(sw, sh);
        let mut pix = Pixmap::new(sw, sh).unwrap();
        for crop in [None, Some([0.1, 0.1, 0.8, 0.8])] {
            let e = Element::Image {
                at: [0.0, 0.0],
                w: sw as f32,
                h: sh as f32,
                file: file.clone(),
                background: true,
                crop,
            };
            for q in [Quality::Export, Quality::Screen, Quality::Moving] {
                let t = std::time::Instant::now();
                for _ in 0..10 {
                    background(
                        &mut pix,
                        [0, 0, 0, 255],
                        Pattern::Dots,
                        View::default(),
                        1.0,
                    );
                    elements(
                        &mut pix,
                        std::slice::from_ref(&e),
                        &[],
                        View::default(),
                        1.0,
                        q,
                    );
                }
                eprintln!("{crop:?} {q:?}: {:?} per frame", t.elapsed() / 10);
            }
        }
    }
}
