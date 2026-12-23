//! Exports of the scratchpad: Markdown (with the picture next to it), SVG, PDF and PNG.
//! All of them show the whole note (everything on the canvas, with a margin) on the
//! canvas color; the pattern is left out.
//!
//! Texts stay real text where the format allows it: in Markdown (in reading order), in
//! the SVG (`<text>`) and in the PDF (invisible text over the drawn glyphs, so that it can
//! be searched and copied). Pictures are embedded.
//!
//! Also checks whether the note still fits well into Markdown (`md_issues`).

use super::ink::{self, Seg};
use super::{images, render, text, vector};
use super::{Bounds, Doc, Element, Rgba, ShapeKind, MARKER_ALPHA};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

/// Formats the export button writes.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Md,
    Svg,
    Pdf,
    Png,
}

impl Format {
    pub fn ext(self) -> &'static str {
        match self {
            Format::Md => "md",
            Format::Svg => "svg",
            Format::Pdf => "pdf",
            Format::Png => "png",
        }
    }
}

/// Space around the content in the exports (logical pixels).
const MARGIN: f32 = 24.0;

/// PNG: pixels per logical pixel, and the largest picture.
const PNG_SCALE: f32 = 2.0;
const PNG_MAX_SIDE: f32 = 16_384.0;
const PNG_MAX_PIXELS: f32 = 64_000_000.0;

/// What the exports show: the content with a margin.
fn page(doc: &Doc) -> Option<Bounds> {
    doc.bounds().map(|b| b.inflate(MARGIN))
}

fn hex(c: Rgba) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

fn opacity(c: Rgba, extra: f32) -> f32 {
    f32::from(c[3]) / 255.0 * extra
}

fn svg_path(segs: &[Seg]) -> String {
    let mut d = String::new();
    for s in segs {
        let _ = match *s {
            Seg::Move(p) => write!(d, "M{:.2} {:.2} ", p[0], p[1]),
            Seg::Line(p) => write!(d, "L{:.2} {:.2} ", p[0], p[1]),
            Seg::Quad(c, p) => write!(d, "Q{:.2} {:.2} {:.2} {:.2} ", c[0], c[1], p[0], p[1]),
        };
    }
    d.trim_end().to_string()
}

/// Text for XML: `&`, `<`, `>` and `"` escaped.
fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn svg_element(out: &mut String, e: &Element) {
    let stroke_attrs = |color: Rgba, width: f32, alpha: f32| {
        let mut a = format!(
            "fill=\"none\" stroke=\"{}\" stroke-width=\"{width:.2}\" stroke-linecap=\"round\" stroke-linejoin=\"round\"",
            hex(color)
        );
        let o = opacity(color, alpha);
        if o < 1.0 {
            let _ = write!(a, " stroke-opacity=\"{o:.3}\"");
        }
        a
    };
    match e {
        Element::Stroke {
            points,
            color,
            width,
            marker,
        } => {
            let alpha = if *marker { MARKER_ALPHA } else { 1.0 };
            let _ = writeln!(
                out,
                "  <path d=\"{}\" {}/>",
                svg_path(&ink::stroke_path(points)),
                stroke_attrs(*color, *width, alpha)
            );
        }
        Element::Shape {
            kind,
            from,
            to,
            color,
            width,
            fill,
        } => {
            let (x, y) = (from[0].min(to[0]), from[1].min(to[1]));
            let (w, h) = ((to[0] - from[0]).abs(), (to[1] - from[1]).abs());
            let paint = if *fill && kind.can_fill() {
                let mut a = format!("fill=\"{}\"", hex(*color));
                let o = opacity(*color, 1.0);
                if o < 1.0 {
                    let _ = write!(a, " fill-opacity=\"{o:.3}\"");
                }
                a
            } else {
                stroke_attrs(*color, *width, 1.0)
            };
            let _ = match kind {
                ShapeKind::Rect => writeln!(
                    out,
                    "  <rect x=\"{x:.2}\" y=\"{y:.2}\" width=\"{w:.2}\" height=\"{h:.2}\" {paint}/>"
                ),
                ShapeKind::Ellipse => writeln!(
                    out,
                    "  <ellipse cx=\"{:.2}\" cy=\"{:.2}\" rx=\"{:.2}\" ry=\"{:.2}\" {paint}/>",
                    x + w / 2.0,
                    y + h / 2.0,
                    w / 2.0,
                    h / 2.0
                ),
                ShapeKind::Line => writeln!(
                    out,
                    "  <line x1=\"{:.2}\" y1=\"{:.2}\" x2=\"{:.2}\" y2=\"{:.2}\" {paint}/>",
                    from[0], from[1], to[0], to[1]
                ),
                ShapeKind::Arrow => {
                    let [a, b] = ink::arrow_head(*from, *to, *width);
                    writeln!(
                        out,
                        "  <path d=\"M{:.2} {:.2} L{:.2} {:.2} M{:.2} {:.2} L{:.2} {:.2} L{:.2} {:.2}\" {paint}/>",
                        from[0], from[1], to[0], to[1], a[0], a[1], to[0], to[1], b[0], b[1]
                    )
                }
            };
        }
        Element::Text {
            at,
            text: t,
            size,
            color,
            ..
        } => {
            let fonts = text::fonts();
            let base = fonts.baseline(*size);
            let _ = write!(
                out,
                "  <text font-family=\"{}, sans-serif\" font-size=\"{size:.2}\" fill=\"{}\" xml:space=\"preserve\">",
                xml(fonts.family()),
                hex(*color)
            );
            for (i, line) in t.split('\n').enumerate() {
                let _ = write!(
                    out,
                    "<tspan x=\"{:.2}\" y=\"{:.2}\">{}</tspan>",
                    at[0],
                    at[1] + base + i as f32 * size * text::LINE,
                    xml(line)
                );
            }
            out.push_str("</text>\n");
        }
        Element::Image {
            at,
            w,
            h,
            file,
            crop,
            ..
        } => {
            let Some(bytes) = images::bytes(file) else {
                return;
            };
            // A cropped picture: an inner SVG whose view box is the part shown (the picture
            // itself is 1 x 1 inside it).
            let [cx, cy, cw, ch] = crop.unwrap_or([0.0, 0.0, 1.0, 1.0]);
            let _ = writeln!(
                out,
                "  <svg x=\"{:.2}\" y=\"{:.2}\" width=\"{w:.2}\" height=\"{h:.2}\" viewBox=\"{cx:.5} {cy:.5} {cw:.5} {ch:.5}\" preserveAspectRatio=\"none\"><image x=\"0\" y=\"0\" width=\"1\" height=\"1\" preserveAspectRatio=\"none\" href=\"data:{};base64,{}\"/></svg>",
                at[0],
                at[1],
                images::mime(file),
                base64::engine::general_purpose::STANDARD.encode(bytes)
            );
        }
        Element::Vector {
            at,
            w,
            h,
            src,
            shapes,
            ..
        } => {
            let _ = writeln!(
                out,
                "  <g transform=\"translate({:.2} {:.2}) scale({:.5} {:.5})\">",
                at[0],
                at[1],
                w / src[0].max(1.0),
                h / src[1].max(1.0)
            );
            for sh in shapes {
                let mut fill = format!("fill=\"{}\"", hex(sh.color));
                let o = opacity(sh.color, 1.0);
                if o < 1.0 {
                    let _ = write!(fill, " fill-opacity=\"{o:.3}\"");
                }
                let _ = writeln!(out, "    <path d=\"{}\" {fill}/>", sh.d);
            }
            out.push_str("  </g>\n");
        }
    }
}

/// The whole note as SVG; `None` if it is empty.
pub fn svg(doc: &Doc, background: Rgba) -> Option<String> {
    let p = page(doc)?;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{:.0}\" height=\"{:.0}\" viewBox=\"{:.2} {:.2} {:.2} {:.2}\">",
        p.w().ceil(),
        p.h().ceil(),
        p.x0,
        p.y0,
        p.w(),
        p.h()
    );
    let _ = writeln!(
        out,
        "  <rect x=\"{:.2}\" y=\"{:.2}\" width=\"{:.2}\" height=\"{:.2}\" fill=\"{}\"/>",
        p.x0,
        p.y0,
        p.w(),
        p.h(),
        hex(background)
    );
    for e in &doc.elements {
        svg_element(&mut out, e);
    }
    out.push_str("</svg>\n");
    Some(out)
}

/// The whole note as PNG; `None` if it is empty.
pub fn png(doc: &Doc, background: Rgba) -> Option<Result<Vec<u8>, String>> {
    let p = page(doc)?;
    let mut k = PNG_SCALE;
    k = k.min(PNG_MAX_SIDE / p.w().max(1.0));
    k = k.min(PNG_MAX_SIDE / p.h().max(1.0));
    k = k.min((PNG_MAX_PIXELS / (p.w() * p.h()).max(1.0)).sqrt());
    let (w, h) = ((p.w() * k).ceil() as u32, (p.h() * k).ceil() as u32);
    let Some(mut pix) = tiny_skia::Pixmap::new(w.max(1), h.max(1)) else {
        return Some(Err(format!("picture of {w}x{h} pixels is too large")));
    };
    let view = super::View {
        x: -p.x0,
        y: -p.y0,
        scale: 1.0,
    };
    render::background(&mut pix, background, render::Pattern::None, view, k);
    render::elements(
        &mut pix,
        &doc.elements,
        &[],
        view,
        k,
        render::Quality::Export,
    );
    Some(pix.encode_png().map_err(|e| e.to_string()))
}

/// A picture on a PDF page: (name, image, soft mask, pixels).
type PdfPicture = (
    String,
    pdf_writer::Ref,
    Option<pdf_writer::Ref>,
    image::RgbaImage,
);

/// One page of a PDF: its size (pt), drawing commands and pictures.
struct PdfPage {
    size: (f32, f32),
    id: pdf_writer::Ref,
    content_id: pdf_writer::Ref,
    content: Vec<u8>,
    pictures: Vec<PdfPicture>,
}

/// Ids of a PDF that all its pages share.
const PDF_CATALOG: i32 = 1;
const PDF_TREE: i32 = 2;
const PDF_MARKER: i32 = 3;
const PDF_FONT: i32 = 4;

/// The whole note as a PDF page of the content's size; `None` if it is empty.
pub fn pdf(doc: &Doc, background: Rgba) -> Option<Vec<u8>> {
    pdf_book(&[doc], background)
}

/// Pages as one PDF, each page of its content's size; empty pages are left out. `None` if
/// all are empty.
pub fn pdf_book(docs: &[&Doc], background: Rgba) -> Option<Vec<u8>> {
    use pdf_writer::{Finish, Name, Pdf, Rect, Ref};

    let mut next_id = PDF_FONT + 1;
    let pages: Vec<PdfPage> = docs
        .iter()
        .filter_map(|d| pdf_page(d, background, &mut next_id))
        .collect();
    if pages.is_empty() {
        return None;
    }
    let (catalog, tree) = (Ref::new(PDF_CATALOG), Ref::new(PDF_TREE));
    let (marker_gs, font_id) = (Ref::new(PDF_MARKER), Ref::new(PDF_FONT));
    let mut pdf = Pdf::new();
    pdf.catalog(catalog).pages(tree);
    pdf.pages(tree)
        .kids(pages.iter().map(|p| p.id))
        .count(pages.len() as i32);
    for page in &pages {
        let (pw, ph) = page.size;
        let mut pg = pdf.page(page.id);
        pg.parent(tree)
            .media_box(Rect::new(0.0, 0.0, pw, ph))
            .contents(page.content_id);
        let mut res = pg.resources();
        res.ext_g_states().pair(Name(b"Marker"), marker_gs);
        res.fonts().pair(Name(b"F1"), font_id);
        let mut xo = res.x_objects();
        for (name, id, _, _) in &page.pictures {
            xo.pair(Name(name.as_bytes()), *id);
        }
        xo.finish();
        res.finish();
        pg.finish();
    }
    pdf.type1_font(font_id)
        .base_font(Name(b"Helvetica"))
        .encoding_predefined(Name(b"WinAnsiEncoding"));
    for (_, id, mask, img) in pages.iter().flat_map(|p| &p.pictures) {
        let (w, h) = (img.width() as i32, img.height() as i32);
        let rgb: Vec<u8> = img.pixels().flat_map(|p| [p[0], p[1], p[2]]).collect();
        let data = miniz_oxide::deflate::compress_to_vec_zlib(&rgb, 6);
        let mut x = pdf.image_xobject(*id, &data);
        x.filter(pdf_writer::Filter::FlateDecode);
        x.width(w).height(h).bits_per_component(8);
        x.color_space().device_rgb();
        if let Some(m) = mask {
            x.s_mask(*m);
        }
        x.finish();
        if let Some(m) = mask {
            let alpha: Vec<u8> = img.pixels().map(|p| p[3]).collect();
            let data = miniz_oxide::deflate::compress_to_vec_zlib(&alpha, 6);
            let mut x = pdf.image_xobject(*m, &data);
            x.filter(pdf_writer::Filter::FlateDecode);
            x.width(w).height(h).bits_per_component(8);
            x.color_space().device_gray();
            x.finish();
        }
    }
    pdf.ext_graphics(marker_gs)
        .stroking_alpha(MARKER_ALPHA)
        .non_stroking_alpha(MARKER_ALPHA);
    for page in &pages {
        pdf.stream(page.content_id, &page.content);
    }
    Some(pdf.finish())
}

/// One page of the PDF; ids of the page, its content and its pictures come from `next_id`.
fn pdf_page(doc: &Doc, background: Rgba, next_id: &mut i32) -> Option<PdfPage> {
    use pdf_writer::types::{LineCapStyle, LineJoinStyle};
    use pdf_writer::{Content, Name, Ref};

    let p = page(doc)?;
    // 1 logical pixel = 0.75 pt (96 dpi).
    const PT: f32 = 0.75;
    let (pw, ph) = (p.w() * PT, p.h() * PT);
    let page_id = Ref::new(*next_id);
    let content_id = Ref::new(*next_id + 1);
    *next_id += 2;
    let mut pictures: Vec<PdfPicture> = Vec::new();

    let mut c = Content::new();
    // World coordinates: y down, origin at the page's top left corner.
    c.transform([PT, 0.0, 0.0, -PT, -p.x0 * PT, (p.y0 + p.h()) * PT]);
    let rgb = |c: Rgba| {
        (
            f32::from(c[0]) / 255.0,
            f32::from(c[1]) / 255.0,
            f32::from(c[2]) / 255.0,
        )
    };
    let (r, g, b) = rgb(background);
    c.set_fill_rgb(r, g, b);
    c.rect(p.x0, p.y0, p.w(), p.h());
    c.fill_nonzero();
    c.set_line_cap(LineCapStyle::RoundCap);
    c.set_line_join(LineJoinStyle::RoundJoin);

    let path = |c: &mut Content, segs: &[Seg]| {
        let mut cur = [0.0, 0.0];
        for s in segs {
            match *s {
                Seg::Move(q) => {
                    c.move_to(q[0], q[1]);
                    cur = q;
                }
                Seg::Line(q) => {
                    c.line_to(q[0], q[1]);
                    cur = q;
                }
                Seg::Quad(k, q) => {
                    // Quadratic -> cubic.
                    let c1 = [
                        cur[0] + 2.0 / 3.0 * (k[0] - cur[0]),
                        cur[1] + 2.0 / 3.0 * (k[1] - cur[1]),
                    ];
                    let c2 = [
                        q[0] + 2.0 / 3.0 * (k[0] - q[0]),
                        q[1] + 2.0 / 3.0 * (k[1] - q[1]),
                    ];
                    c.cubic_to(c1[0], c1[1], c2[0], c2[1], q[0], q[1]);
                    cur = q;
                }
            }
        }
    };
    // A tiny-skia path (glyph outlines) into the content.
    let skia = |c: &mut Content, path: &tiny_skia::Path| {
        use tiny_skia::PathSegment as P;
        for seg in path.segments() {
            match seg {
                P::MoveTo(p) => {
                    c.move_to(p.x, p.y);
                }
                P::LineTo(p) => {
                    c.line_to(p.x, p.y);
                }
                P::QuadTo(k, q) => {
                    // Without the current point at hand: a cubic through the same control.
                    c.cubic_to(k.x, k.y, k.x, k.y, q.x, q.y);
                }
                P::CubicTo(a, b, q) => {
                    c.cubic_to(a.x, a.y, b.x, b.y, q.x, q.y);
                }
                P::Close => {
                    c.close_path();
                }
            }
        }
    };
    let vcmds = |c: &mut Content, cmds: &[vector::Cmd]| {
        for cmd in cmds {
            match *cmd {
                vector::Cmd::Move(p) => {
                    c.move_to(p[0], p[1]);
                }
                vector::Cmd::Line(p) => {
                    c.line_to(p[0], p[1]);
                }
                vector::Cmd::Cubic(a, b, p) => {
                    c.cubic_to(a[0], a[1], b[0], b[1], p[0], p[1]);
                }
                vector::Cmd::Close => {
                    c.close_path();
                }
            }
        }
    };
    let ellipse = |c: &mut Content, from: [f32; 2], to: [f32; 2]| {
        let (cx, cy) = ((from[0] + to[0]) / 2.0, (from[1] + to[1]) / 2.0);
        let (rx, ry) = ((to[0] - from[0]).abs() / 2.0, (to[1] - from[1]).abs() / 2.0);
        const K: f32 = 0.552_284_8;
        c.move_to(cx + rx, cy);
        c.cubic_to(cx + rx, cy + K * ry, cx + K * rx, cy + ry, cx, cy + ry);
        c.cubic_to(cx - K * rx, cy + ry, cx - rx, cy + K * ry, cx - rx, cy);
        c.cubic_to(cx - rx, cy - K * ry, cx - K * rx, cy - ry, cx, cy - ry);
        c.cubic_to(cx + K * rx, cy - ry, cx + rx, cy - K * ry, cx + rx, cy);
        c.close_path();
    };

    for e in &doc.elements {
        let (r, g, b) = rgb(e.color());
        c.set_stroke_rgb(r, g, b);
        c.set_fill_rgb(r, g, b);
        c.set_line_width(e.width());
        match e {
            Element::Stroke { points, marker, .. } => {
                if *marker {
                    c.save_state();
                    c.set_parameters(Name(b"Marker"));
                }
                path(&mut c, &ink::stroke_path(points));
                c.stroke();
                if *marker {
                    c.restore_state();
                }
            }
            Element::Shape {
                kind,
                from,
                to,
                width,
                fill,
                ..
            } => {
                let filled = *fill && kind.can_fill();
                match kind {
                    ShapeKind::Rect => {
                        let (x, y) = (from[0].min(to[0]), from[1].min(to[1]));
                        c.rect(x, y, (to[0] - from[0]).abs(), (to[1] - from[1]).abs());
                    }
                    ShapeKind::Ellipse => ellipse(&mut c, *from, *to),
                    ShapeKind::Line => path(&mut c, &[Seg::Move(*from), Seg::Line(*to)]),
                    ShapeKind::Arrow => {
                        let [a, b] = ink::arrow_head(*from, *to, *width);
                        path(
                            &mut c,
                            &[
                                Seg::Move(*from),
                                Seg::Line(*to),
                                Seg::Move(a),
                                Seg::Line(*to),
                                Seg::Line(b),
                            ],
                        );
                    }
                }
                if filled {
                    c.fill_nonzero();
                } else {
                    c.stroke();
                }
            }
            Element::Text {
                at, text: t, size, ..
            } => {
                let fonts = text::fonts();
                if let Some(p) = fonts.path(t, *size, *at) {
                    skia(&mut c, &p);
                    c.fill_nonzero();
                }
                // Invisible text over the glyphs: search and copy work.
                let base = fonts.baseline(*size);
                for (i, line) in t.split('\n').enumerate() {
                    if line.trim().is_empty() {
                        continue;
                    }
                    let y = at[1] + base + i as f32 * size * text::LINE;
                    c.begin_text();
                    c.set_text_rendering_mode(pdf_writer::types::TextRenderingMode::Invisible);
                    c.set_font(Name(b"F1"), *size);
                    // The page is flipped (y down): flip the text back.
                    c.set_text_matrix([1.0, 0.0, 0.0, -1.0, at[0], y]);
                    c.show(pdf_writer::Str(&win_ansi(line)));
                    c.end_text();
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
                let Some(img) = images::bytes(file).and_then(|b| images::decode(&b).ok()) else {
                    continue;
                };
                let name = format!("Im{}", pictures.len() + 1);
                let id = Ref::new(*next_id);
                *next_id += 1;
                let mask = img.pixels().any(|p| p[3] < 255).then(|| {
                    *next_id += 1;
                    Ref::new(*next_id - 1)
                });
                let [cx, cy, cw, ch] = crop.unwrap_or([0.0, 0.0, 1.0, 1.0]);
                let (fw, fh) = (w / cw.max(1e-4), h / ch.max(1e-4));
                c.save_state();
                // Only the box shows: the whole picture is placed around it.
                c.rect(at[0], at[1], *w, *h);
                c.clip_nonzero();
                c.end_path();
                // The picture's unit square, upright on the flipped page.
                c.transform([fw, 0.0, 0.0, -fh, at[0] - cx * fw, at[1] - cy * fh + fh]);
                c.x_object(Name(name.as_bytes()));
                c.restore_state();
                pictures.push((name, id, mask, img));
            }
            Element::Vector {
                at,
                w,
                h,
                src,
                shapes,
                ..
            } => {
                c.save_state();
                c.transform([
                    w / src[0].max(1.0),
                    0.0,
                    0.0,
                    h / src[1].max(1.0),
                    at[0],
                    at[1],
                ]);
                for sh in shapes {
                    let (r, g, b) = rgb(sh.color);
                    c.set_fill_rgb(r, g, b);
                    vcmds(&mut c, &vector::parse(&sh.d));
                    c.fill_nonzero();
                }
                c.restore_state();
            }
        }
    }

    Some(PdfPage {
        size: (pw, ph),
        id: page_id,
        content_id,
        content: c.finish().to_vec(),
        pictures,
    })
}

/// Text in the PDF's built-in font encoding (WinAnsi: Latin-1 plus a few signs); other
/// characters become `?`.
fn win_ansi(s: &str) -> Vec<u8> {
    s.chars()
        .map(|c| match c {
            '€' => 0x80,
            '‚' => 0x82,
            '„' => 0x84,
            '…' => 0x85,
            '‘' => 0x91,
            '’' => 0x92,
            '“' => 0x93,
            '”' => 0x94,
            '•' => 0x95,
            '–' => 0x96,
            '—' => 0x97,
            '\t' => b' ',
            c if (' '..='~').contains(&c) || ('\u{a0}'..='\u{ff}').contains(&c) => c as u8,
            _ => b'?',
        })
        .collect()
}

/// The texts of the text boxes in reading order: rows from top to bottom (boxes whose
/// lines overlap in height share a row), left to right within a row.
pub fn reading_order(doc: &Doc) -> Vec<&str> {
    let mut boxes: Vec<(Bounds, &str)> = doc
        .elements
        .iter()
        .filter_map(|e| match e {
            Element::Text { text, .. } if !text.trim().is_empty() => {
                Some((e.bounds(), text.as_str()))
            }
            _ => None,
        })
        .collect();
    boxes.sort_by(|a, b| a.0.y0.total_cmp(&b.0.y0));
    let mut rows: Vec<Vec<(Bounds, &str)>> = Vec::new();
    for b in boxes {
        match rows.last_mut() {
            Some(row) if row.iter().any(|r| b.0.y0 < r.0.y1 - 1.0) => row.push(b),
            _ => rows.push(vec![b]),
        }
    }
    rows.into_iter()
        .flat_map(|mut r| {
            r.sort_by(|a, b| a.0.x0.total_cmp(&b.0.x0));
            r.into_iter().map(|b| b.1)
        })
        .collect()
}

/// The Markdown file: a heading with the date, the texts of the text boxes (searchable)
/// and the picture of the whole note.
pub fn markdown(title: &str, texts: &[&str], picture: &str) -> String {
    let mut out = format!("# Note {title}\n\n");
    for t in texts {
        out.push_str(t.trim_end());
        out.push_str("\n\n");
    }
    let _ = writeln!(out, "![Note {title}]({picture})");
    out
}

/// Writes the note in `formats` to `dir` as `<stem>.<ext>`. Markdown needs a picture next
/// to it: SVG if listed, otherwise PNG, otherwise an SVG is written as well.
/// Returns the written files (Markdown first) or the first error.
pub fn write_all(
    doc: &Doc,
    background: Rgba,
    formats: &[Format],
    dir: &Path,
    stem: &str,
    title: &str,
) -> Result<Vec<PathBuf>, String> {
    if doc.elements.is_empty() {
        return Err("The scratchpad is empty.".into());
    }
    let mut formats: Vec<Format> = formats.to_vec();
    if formats.contains(&Format::Md)
        && !formats.contains(&Format::Svg)
        && !formats.contains(&Format::Png)
    {
        formats.push(Format::Svg);
    }
    // Markdown last, so that its picture exists first; reported first.
    formats.sort_by_key(|f| *f == Format::Md);
    formats.dedup();
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut written = Vec::new();
    for f in formats {
        let path = dir.join(format!("{stem}.{}", f.ext()));
        let bytes: Vec<u8> = match f {
            Format::Svg => svg(doc, background).unwrap_or_default().into_bytes(),
            Format::Png => png(doc, background).unwrap_or_else(|| Ok(Vec::new()))?,
            Format::Pdf => pdf(doc, background).unwrap_or_default(),
            Format::Md => {
                let pic = if written
                    .iter()
                    .any(|p: &PathBuf| p.extension().is_some_and(|e| e == "svg"))
                {
                    "svg"
                } else {
                    "png"
                };
                markdown(title, &reading_order(doc), &format!("{stem}.{pic}")).into_bytes()
            }
        };
        std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        written.push(path);
    }
    written.sort_by_key(|p| p.extension().is_none_or(|e| e != "md"));
    Ok(written)
}

/// Writes all pages in `formats` to `dir`: one PDF with a page for each, SVG and PNG as
/// `<stem>-p<n>.<ext>` for each page, one Markdown file with a section and a picture for
/// each page. Empty pages are left out; a single page is written like `write_all`.
/// Returns the written files (Markdown first) or the first error.
pub fn write_book(
    docs: &[&Doc],
    background: Rgba,
    formats: &[Format],
    dir: &Path,
    stem: &str,
    title: &str,
) -> Result<Vec<PathBuf>, String> {
    let docs: Vec<&Doc> = docs
        .iter()
        .copied()
        .filter(|d| !d.elements.is_empty())
        .collect();
    match docs[..] {
        [] => return Err("The scratchpad is empty.".into()),
        [one] => return write_all(one, background, formats, dir, stem, title),
        _ => {}
    }
    let mut formats: Vec<Format> = formats.to_vec();
    if formats.contains(&Format::Md)
        && !formats.contains(&Format::Svg)
        && !formats.contains(&Format::Png)
    {
        formats.push(Format::Svg);
    }
    formats.sort_by_key(|f| *f == Format::Md);
    formats.dedup();
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let write = |path: PathBuf, bytes: Vec<u8>| -> Result<PathBuf, String> {
        std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path)
    };
    let page_file = |n: usize, ext: &str| format!("{stem}-p{n}.{ext}");
    let mut written = Vec::new();
    for f in formats {
        match f {
            Format::Pdf => {
                let bytes = pdf_book(&docs, background).unwrap_or_default();
                written.push(write(dir.join(format!("{stem}.pdf")), bytes)?);
            }
            Format::Svg | Format::Png => {
                for (i, d) in docs.iter().enumerate() {
                    let bytes = if f == Format::Svg {
                        svg(d, background).unwrap_or_default().into_bytes()
                    } else {
                        png(d, background).unwrap_or_else(|| Ok(Vec::new()))?
                    };
                    written.push(write(dir.join(page_file(i + 1, f.ext())), bytes)?);
                }
            }
            Format::Md => {
                let pic = if written
                    .iter()
                    .any(|p: &PathBuf| p.extension().is_some_and(|e| e == "svg"))
                {
                    "svg"
                } else {
                    "png"
                };
                let mut out = format!("# Note {title}\n\n");
                for (i, d) in docs.iter().enumerate() {
                    let _ = writeln!(out, "## Page {}\n", i + 1);
                    for t in reading_order(d) {
                        out.push_str(t.trim_end());
                        out.push_str("\n\n");
                    }
                    let _ = writeln!(out, "![Page {}]({})\n", i + 1, page_file(i + 1, pic));
                }
                written.push(write(dir.join(format!("{stem}.md")), out.into_bytes())?);
            }
        }
    }
    written.sort_by_key(|p| p.extension().is_none_or(|e| e != "md"));
    Ok(written)
}

/// Why the note no longer fits well into Markdown.
#[derive(Clone, Debug, PartialEq)]
pub enum Issue {
    /// Wider or taller than this many screens: the one picture gets hard to read.
    Large { screens: f32 },
    /// Groups far apart from each other end up in one large, mostly empty picture.
    Islands(usize),
    /// Text boxes lie on top of each other: their order in Markdown is a guess.
    Overlap(usize),
    /// Text boxes stand next to each other in columns: Markdown reads them row by row.
    Columns,
    /// Text boxes lie on drawings or shapes (labels): in Markdown the text and the
    /// drawing come apart.
    Labels(usize),
}

impl Issue {
    /// The kind of issue, without its numbers.
    pub fn kind(&self) -> &'static str {
        match self {
            Issue::Large { .. } => "large",
            Issue::Islands(_) => "islands",
            Issue::Overlap(_) => "overlap",
            Issue::Columns => "columns",
            Issue::Labels(_) => "labels",
        }
    }

    /// Whether the issue also matters for a PDF (one page per note page): only the size
    /// does, the reading order of text boxes does not.
    pub fn affects_pdf(&self) -> bool {
        matches!(self, Issue::Large { .. } | Issue::Islands(_))
    }

    /// The issue in words, for a Markdown export or (`pdf`) a PDF export.
    pub fn describe(&self, pdf: bool) -> String {
        let (into, picture) = if pdf {
            ("In the PDF", "page")
        } else {
            ("In Markdown", "picture")
        };
        match self {
            Issue::Large { screens } => format!(
                "The note is {screens:.0} screens large. {into} it becomes one {picture} that is hard to read."
            ),
            Issue::Islands(n) => format!(
                "{n} groups lie far apart. {into} they share one large, mostly empty {picture}."
            ),
            Issue::Overlap(n) => format!(
                "{n} text boxes overlap. Their order in the Markdown text is a guess."
            ),
            Issue::Columns => "Text boxes stand side by side. Markdown reads them row by row, \
                               so columns get mixed."
                .into(),
            Issue::Labels(n) => format!(
                "{n} text boxes lie on drawings. In Markdown the text and the drawing come apart."
            ),
        }
    }
}

/// Larger than this many screens (width or height) counts as large.
const LARGE_SCREENS: f32 = 4.0;
/// Groups more than this share of a screen apart count as separate.
const ISLAND_GAP: f32 = 0.75;
/// Above this many elements, groups are not looked for (too slow, and large anyway).
const ISLAND_LIMIT: usize = 3000;

/// Checks whether the note still fits well into Markdown; `screen` is the touchscreen's
/// size in logical pixels.
pub fn md_issues(doc: &Doc, screen: (f32, f32)) -> Vec<Issue> {
    let Some(b) = doc.bounds() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let screens = (b.w() / screen.0.max(1.0)).max(b.h() / screen.1.max(1.0));
    if screens > LARGE_SCREENS {
        out.push(Issue::Large { screens });
    }
    let n = doc.elements.len();
    if n > 1 && n <= ISLAND_LIMIT {
        let gap = screen.0.max(screen.1) * ISLAND_GAP / 2.0;
        let boxes: Vec<Bounds> = doc
            .elements
            .iter()
            .map(|e| e.bounds().inflate(gap))
            .collect();
        // Union-find over overlapping (inflated) boxes.
        let mut parent: Vec<usize> = (0..n).collect();
        fn root(p: &mut [usize], mut i: usize) -> usize {
            while p[i] != i {
                p[i] = p[p[i]];
                i = p[i];
            }
            i
        }
        for i in 0..n {
            for j in i + 1..n {
                if boxes[i].intersects(boxes[j]) {
                    let (a, b) = (root(&mut parent, i), root(&mut parent, j));
                    parent[a] = b;
                }
            }
        }
        let groups = (0..n).filter(|&i| root(&mut parent, i) == i).count();
        if groups > 1 {
            out.push(Issue::Islands(groups));
        }
    }
    out.extend(text_issues(doc));
    out
}

/// The text rules of `md_issues`.
fn text_issues(doc: &Doc) -> Vec<Issue> {
    // Each box with whether it has several lines.
    let (texts, multi): (Vec<Bounds>, Vec<bool>) = doc
        .elements
        .iter()
        .filter_map(|e| match e {
            Element::Text { text: t, .. } if !t.trim().is_empty() => {
                Some((e.bounds(), text::lines(t.trim_end()) > 1))
            }
            _ => None,
        })
        .unzip();
    let mut out = Vec::new();
    if texts.len() > ISLAND_LIMIT {
        return out;
    }
    // Overlap of two boxes, as a share of the smaller one.
    let shared = |a: Bounds, b: Bounds| {
        let w = (a.x1.min(b.x1) - a.x0.max(b.x0)).max(0.0);
        let h = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
        w * h / (a.w() * a.h()).min(b.w() * b.h()).max(1.0)
    };
    let mut overlap = vec![false; texts.len()];
    let mut columns = false;
    for i in 0..texts.len() {
        for j in i + 1..texts.len() {
            let (a, b) = (texts[i], texts[j]);
            if shared(a, b) > 0.15 {
                overlap[i] = true;
                overlap[j] = true;
            } else {
                // Columns: boxes of several lines side by side, sharing most of their
                // height (single labels in a row read fine from left to right).
                let h = (a.y1.min(b.y1) - a.y0.max(b.y0)).max(0.0);
                let apart = a.x1 <= b.x0 || b.x1 <= a.x0;
                if apart && multi[i] && multi[j] && h > 0.5 * a.h().min(b.h()) {
                    columns = true;
                }
            }
        }
    }
    let n = overlap.iter().filter(|o| **o).count();
    if n > 0 {
        out.push(Issue::Overlap(n));
    }
    if columns {
        out.push(Issue::Columns);
    }
    let drawings: Vec<Bounds> = doc
        .elements
        .iter()
        .filter(|e| matches!(e, Element::Stroke { .. } | Element::Shape { .. }))
        .map(Element::bounds)
        .collect();
    if drawings.len() <= ISLAND_LIMIT {
        let labels = texts
            .iter()
            .filter(|t| drawings.iter().any(|d| shared(**t, *d) > 0.3))
            .count();
        if labels > 0 {
            out.push(Issue::Labels(labels));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn note() -> Doc {
        let mut d = Doc::new();
        d.elements.push(Element::Stroke {
            points: vec![[0.0, 0.0], [50.0, 20.0], [100.0, 0.0]],
            color: [255, 255, 255, 255],
            width: 4.0,
            marker: false,
        });
        d.elements.push(Element::Stroke {
            points: vec![[0.0, 40.0], [100.0, 40.0]],
            color: [255, 209, 102, 255],
            width: 20.0,
            marker: true,
        });
        for (kind, fill) in [
            (ShapeKind::Rect, true),
            (ShapeKind::Ellipse, false),
            (ShapeKind::Line, false),
            (ShapeKind::Arrow, false),
        ] {
            d.elements.push(Element::Shape {
                kind,
                from: [10.0, 60.0],
                to: [90.0, 120.0],
                color: [77, 171, 247, 255],
                width: 3.0,
                fill,
            });
        }
        d
    }

    #[test]
    fn svg_has_every_element() {
        let s = svg(&note(), [30, 31, 36, 255]).unwrap();
        assert!(s.starts_with("<svg xmlns"));
        assert_eq!(s.matches("<path").count(), 3, "{s}");
        assert!(s.contains("stroke-opacity=\"0.400\""), "marker: {s}");
        assert!(s.contains("<rect") && s.contains("<ellipse") && s.contains("<line"));
        assert!(s.contains("fill=\"#1e1f24\""), "background: {s}");
        assert!(svg(&Doc::new(), [0; 4]).is_none());
    }

    #[test]
    fn pdf_and_png_are_valid_files() {
        let pdf = pdf(&note(), [30, 31, 36, 255]).unwrap();
        assert!(pdf.starts_with(b"%PDF-"));
        assert!(pdf.windows(5).any(|w| w == b"/CA 0"), "marker transparency");
        let png = png(&note(), [30, 31, 36, 255]).unwrap().unwrap();
        assert!(png.starts_with(b"\x89PNG"));
    }

    #[test]
    fn write_all_puts_the_picture_next_to_the_markdown() {
        let dir = std::env::temp_dir().join(format!("touchveil-export-{}", std::process::id()));
        let files = write_all(&note(), [0, 0, 0, 255], &[Format::Md], &dir, "n", "2026").unwrap();
        assert_eq!(files[0], dir.join("n.md"));
        assert!(
            dir.join("n.svg").exists(),
            "Markdown alone still gets its picture"
        );
        let md = std::fs::read_to_string(dir.join("n.md")).unwrap();
        assert!(md.contains("](n.svg)"), "{md}");
        let files = write_all(
            &note(),
            [0, 0, 0, 255],
            &[Format::Md, Format::Png, Format::Pdf],
            &dir,
            "p",
            "2026",
        )
        .unwrap();
        assert_eq!(files.len(), 3);
        assert!(std::fs::read_to_string(dir.join("p.md"))
            .unwrap()
            .contains("](p.png)"));
        assert!(write_all(&Doc::new(), [0; 4], &[Format::Svg], &dir, "e", "").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn write_book_writes_every_page() {
        let dir = std::env::temp_dir().join(format!("touchveil-book-{}", std::process::id()));
        let (a, b, empty) = (note(), note(), Doc::new());
        let files = write_book(
            &[&a, &empty, &b],
            [0, 0, 0, 255],
            &[Format::Md, Format::Svg, Format::Pdf],
            &dir,
            "n",
            "2026",
        )
        .unwrap();
        assert_eq!(files[0], dir.join("n.md"));
        assert_eq!(
            files.len(),
            4,
            "md, two SVGs (the empty page is left out), one PDF"
        );
        assert!(dir.join("n-p1.svg").exists() && dir.join("n-p2.svg").exists());
        let md = std::fs::read_to_string(dir.join("n.md")).unwrap();
        assert!(
            md.contains("## Page 2") && md.contains("](n-p2.svg)"),
            "{md}"
        );
        let pdf = std::fs::read(dir.join("n.pdf")).unwrap();
        let count = pdf.windows(8).filter(|w| w == b"/Count 2").count();
        assert_eq!(count, 1, "one PDF with two pages");
        // One page with content: like a single page.
        let files = write_book(&[&a, &empty], [0; 4], &[Format::Svg], &dir, "s", "").unwrap();
        assert_eq!(files, [dir.join("s.svg")]);
        assert!(write_book(&[&empty], [0; 4], &[Format::Svg], &dir, "e", "").is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn markdown_issues() {
        let screen = (2560.0, 720.0);
        assert!(md_issues(&note(), screen).is_empty());
        let mut far = note();
        far.elements.push(Element::Stroke {
            points: vec![[6000.0, 0.0], [6100.0, 0.0]],
            color: [0; 4],
            width: 2.0,
            marker: false,
        });
        assert_eq!(md_issues(&far, screen), [Issue::Islands(2)]);
        let mut huge = note();
        huge.elements.push(Element::Stroke {
            points: (0..200).map(|i| [i as f32 * 60.0, 0.0]).collect(),
            color: [0; 4],
            width: 2.0,
            marker: false,
        });
        assert!(matches!(
            md_issues(&huge, screen)[..],
            [Issue::Large { .. }]
        ));
    }

    #[test]
    fn pdf_cares_only_about_size() {
        assert!(Issue::Large { screens: 5.0 }.affects_pdf());
        assert!(Issue::Islands(2).affects_pdf());
        assert!(!Issue::Overlap(2).affects_pdf());
        assert!(!Issue::Columns.affects_pdf());
        assert!(!Issue::Labels(1).affects_pdf());
        let text = Issue::Large { screens: 5.0 }.describe(true);
        assert!(text.contains("PDF") && text.contains("page"), "{text}");
        assert!(Issue::Large { screens: 5.0 }
            .describe(false)
            .contains("Markdown"));
    }
}
