//! The scratchpad: one note of pages that always stays, drawn with the fingers. This module holds
//! what does not need the UI: the elements, undo/redo, ink helpers (smoothing, shape
//! recognition, hit testing), rendering with tiny-skia, saving and the exports.
//!
//! Coordinates of the elements are "world" coordinates: logical pixels at zoom 1. The
//! canvas has no edges; the view decides which part is shown.

pub mod clip;
pub mod edit;
pub mod export;
pub mod files;
pub mod images;
pub mod ink;
pub mod render;
pub mod store;
pub mod text;
pub mod vector;

use serde::{Deserialize, Serialize};
use vector::{Paths, VShape};

/// A color as RGBA bytes.
pub type Rgba = [u8; 4];

/// Kinds of shapes.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ShapeKind {
    Rect,
    Ellipse,
    Line,
    Arrow,
}

impl ShapeKind {
    pub const ALL: [ShapeKind; 4] = [
        ShapeKind::Rect,
        ShapeKind::Ellipse,
        ShapeKind::Line,
        ShapeKind::Arrow,
    ];

    /// Symbol on the buttons.
    pub fn symbol(self) -> &'static str {
        match self {
            ShapeKind::Rect => "▭",
            ShapeKind::Ellipse => "◯",
            ShapeKind::Line => "╱",
            ShapeKind::Arrow => "→",
        }
    }

    /// Only rectangles and ellipses can be filled.
    pub fn can_fill(self) -> bool {
        matches!(self, ShapeKind::Rect | ShapeKind::Ellipse)
    }
}

/// Opacity of the marker.
pub const MARKER_ALPHA: f32 = 0.4;

/// Something on the canvas.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Element {
    /// A freehand line; drawn as a smooth curve through the points.
    Stroke {
        points: Vec<[f32; 2]>,
        color: Rgba,
        width: f32,
        /// Half transparent, like a highlighter.
        #[serde(default)]
        marker: bool,
    },
    Shape {
        kind: ShapeKind,
        /// Start and end point of the drag (corners of the box, or the ends of a line).
        from: [f32; 2],
        to: [f32; 2],
        color: Rgba,
        width: f32,
        #[serde(default)]
        fill: bool,
    },
    /// A text box: lines as typed, growing with the text.
    Text {
        /// Top left corner.
        at: [f32; 2],
        text: String,
        /// Font size.
        size: f32,
        color: Rgba,
        /// Size of the box, measured when the text changes (`Element::text`).
        #[serde(default)]
        w: f32,
        #[serde(default)]
        h: f32,
    },
    /// A picture, stored next to the note (`images::store`).
    Image {
        at: [f32; 2],
        w: f32,
        h: f32,
        /// File name in the folder of the copies.
        file: String,
        /// Pinned as the page's background (a screenshot): always at the bottom, the eraser
        /// and the lasso's loop leave it alone; a lasso tap on it still selects it.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        background: bool,
        /// Part of the picture shown (x, y, width, height of the whole picture, 0..1);
        /// `None` = all of it. `at`, `w` and `h` are the box of that part.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        crop: Option<[f32; 4]>,
    },
    /// A picture traced into filled shapes (`vector::trace`).
    Vector {
        at: [f32; 2],
        w: f32,
        h: f32,
        /// Size of the traced picture: the shapes' coordinates go up to it.
        src: [f32; 2],
        shapes: Vec<VShape>,
        #[serde(skip)]
        paths: Paths,
    },
}

/// An axis-aligned box in world coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    pub x0: f32,
    pub y0: f32,
    pub x1: f32,
    pub y1: f32,
}

impl Bounds {
    pub fn of_points<'a>(points: impl IntoIterator<Item = &'a [f32; 2]>) -> Option<Bounds> {
        let mut it = points.into_iter();
        let first = it.next()?;
        let mut b = Bounds {
            x0: first[0],
            y0: first[1],
            x1: first[0],
            y1: first[1],
        };
        for p in it {
            b.x0 = b.x0.min(p[0]);
            b.y0 = b.y0.min(p[1]);
            b.x1 = b.x1.max(p[0]);
            b.y1 = b.y1.max(p[1]);
        }
        Some(b)
    }

    pub fn union(self, o: Bounds) -> Bounds {
        Bounds {
            x0: self.x0.min(o.x0),
            y0: self.y0.min(o.y0),
            x1: self.x1.max(o.x1),
            y1: self.y1.max(o.y1),
        }
    }

    pub fn inflate(self, d: f32) -> Bounds {
        Bounds {
            x0: self.x0 - d,
            y0: self.y0 - d,
            x1: self.x1 + d,
            y1: self.y1 + d,
        }
    }

    pub fn intersects(self, o: Bounds) -> bool {
        self.x0 <= o.x1 && o.x0 <= self.x1 && self.y0 <= o.y1 && o.y0 <= self.y1
    }

    pub fn w(self) -> f32 {
        self.x1 - self.x0
    }

    pub fn h(self) -> f32 {
        self.y1 - self.y0
    }
}

impl Element {
    /// A text box with its size measured.
    pub fn text(at: [f32; 2], text: String, size: f32, color: Rgba) -> Element {
        let (w, h) = text::fonts().measure(&text, size);
        Element::Text {
            at,
            text,
            size,
            color,
            w,
            h,
        }
    }

    /// A picture pinned as the page's background.
    pub fn is_background(&self) -> bool {
        matches!(
            self,
            Element::Image {
                background: true,
                ..
            }
        )
    }

    pub fn color(&self) -> Rgba {
        match self {
            Element::Stroke { color, .. }
            | Element::Shape { color, .. }
            | Element::Text { color, .. } => *color,
            Element::Image { .. } | Element::Vector { .. } => [255; 4],
        }
    }

    pub fn width(&self) -> f32 {
        match self {
            Element::Stroke { width, .. } | Element::Shape { width, .. } => *width,
            _ => 0.0,
        }
    }

    /// The box of a text, picture or traced picture.
    pub fn frame(&self) -> Option<Bounds> {
        let (at, w, h) = match self {
            Element::Text { at, w, h, .. }
            | Element::Image { at, w, h, .. }
            | Element::Vector { at, w, h, .. } => (at, w, h),
            _ => return None,
        };
        Some(Bounds {
            x0: at[0],
            y0: at[1],
            x1: at[0] + w.max(0.0),
            y1: at[1] + h.max(0.0),
        })
    }

    /// What it covers, including the line width.
    pub fn bounds(&self) -> Bounds {
        let b = match self {
            Element::Stroke { points, .. } => Bounds::of_points(points),
            Element::Shape { from, to, .. } => Bounds::of_points([from, to]),
            _ => self.frame(),
        };
        let b = b.unwrap_or(Bounds {
            x0: 0.0,
            y0: 0.0,
            x1: 0.0,
            y1: 0.0,
        });
        // Arrow heads stick out a little further.
        let extra = match self {
            Element::Shape {
                kind: ShapeKind::Arrow,
                width,
                ..
            } => ink::arrow_head_len(*width),
            _ => 0.0,
        };
        b.inflate(self.width() / 2.0 + extra + 1.0)
    }

    /// Moves it by `d`.
    pub fn translate(&mut self, d: [f32; 2]) {
        let add = |p: &mut [f32; 2]| {
            p[0] += d[0];
            p[1] += d[1];
        };
        match self {
            Element::Stroke { points, .. } => points.iter_mut().for_each(add),
            Element::Shape { from, to, .. } => {
                add(from);
                add(to);
            }
            Element::Text { at, .. } | Element::Image { at, .. } | Element::Vector { at, .. } => {
                add(at)
            }
        }
    }

    /// What stays when circles of radius `r` around `cuts` rub it out: `None` if it is not
    /// touched, otherwise the pieces (freehand lines; shapes become lines too). Filled
    /// shapes go as a whole. Texts and pictures are left alone (the eraser's blue side
    /// removes them).
    pub fn rub(&self, cuts: &[[f32; 2]], r: f32) -> Option<Vec<Element>> {
        if self.frame().is_some() {
            return None;
        }
        let b = self.bounds().inflate(r);
        let near: Vec<[f32; 2]> = cuts
            .iter()
            .copied()
            .filter(|c| c[0] >= b.x0 && c[0] <= b.x1 && c[1] >= b.y0 && c[1] <= b.y1)
            .collect();
        if !near.iter().any(|c| self.hit(*c, r)) {
            return None;
        }
        let reach = r + self.width() / 2.0;
        // Lines to cut, each with whether it is a closed loop.
        type Lines = Vec<(Vec<[f32; 2]>, bool)>;
        let (lines, marker): (Lines, bool) = match self {
            Element::Stroke { points, marker, .. } => {
                (vec![(ink::flatten(points, reach / 2.0), false)], *marker)
            }
            Element::Shape { fill: true, .. } => return Some(Vec::new()),
            Element::Text { .. } | Element::Image { .. } | Element::Vector { .. } => return None,
            Element::Shape {
                kind,
                from,
                to,
                width,
                ..
            } => {
                let (a, b) = (*from, *to);
                let lines = match kind {
                    ShapeKind::Line => vec![(vec![a, b], false)],
                    ShapeKind::Arrow => {
                        let [w1, w2] = ink::arrow_head(a, b, *width);
                        vec![(vec![a, b], false), (vec![w1, b, w2], false)]
                    }
                    ShapeKind::Rect => {
                        vec![(vec![a, [b[0], a[1]], b, [a[0], b[1]]], true)]
                    }
                    ShapeKind::Ellipse => {
                        let mut p = ink::ellipse_points(a, b, 72);
                        p.pop();
                        vec![(p, true)]
                    }
                };
                (lines, false)
            }
        };
        let (color, width) = (self.color(), self.width());
        Some(
            lines
                .iter()
                .flat_map(|(l, closed)| ink::cut(l, *closed, &near, reach))
                .map(|points| Element::Stroke {
                    points,
                    color,
                    width,
                    marker,
                })
                .collect(),
        )
    }

    /// A copy with every point mapped by `f` and the line width times `k`.
    pub fn mapped(&self, f: impl Fn([f32; 2]) -> [f32; 2], k: f32) -> Element {
        let mut e = self.clone();
        match &mut e {
            Element::Stroke { points, width, .. } => {
                points.iter_mut().for_each(|p| *p = f(*p));
                *width *= k;
            }
            Element::Shape {
                from, to, width, ..
            } => {
                *from = f(*from);
                *to = f(*to);
                *width *= k;
            }
            Element::Text { at, size, w, h, .. } => {
                *at = f(*at);
                *size *= k;
                *w *= k;
                *h *= k;
            }
            Element::Image { at, w, h, .. } | Element::Vector { at, w, h, .. } => {
                *at = f(*at);
                *w *= k;
                *h *= k;
            }
        }
        e
    }

    /// Whether the lasso `poly` catches it: most of its points lie inside the loop.
    pub fn in_lasso(&self, poly: &[[f32; 2]]) -> bool {
        // A background is only taken by a tap, never caught by accident.
        if poly.len() < 3 || self.is_background() {
            return false;
        }
        let points: Vec<[f32; 2]> = match self {
            Element::Stroke { points, .. } => points.clone(),
            Element::Shape { kind, from, to, .. } => {
                let (a, b) = (*from, *to);
                let mid = [(a[0] + b[0]) / 2.0, (a[1] + b[1]) / 2.0];
                match kind {
                    ShapeKind::Line | ShapeKind::Arrow => vec![a, mid, b],
                    ShapeKind::Rect => vec![a, [b[0], a[1]], b, [a[0], b[1]]],
                    ShapeKind::Ellipse => vec![
                        [mid[0], a[1]],
                        [b[0], mid[1]],
                        [mid[0], b[1]],
                        [a[0], mid[1]],
                    ],
                }
            }
            _ => {
                let b = self.bounds();
                let (cx, cy) = ((b.x0 + b.x1) / 2.0, (b.y0 + b.y1) / 2.0);
                vec![
                    [b.x0, b.y0],
                    [b.x1, b.y0],
                    [b.x1, b.y1],
                    [b.x0, b.y1],
                    [cx, cy],
                ]
            }
        };
        let n = points.iter().filter(|p| ink::inside(poly, **p)).count();
        n * 2 > points.len()
    }

    /// Whether a circle at `p` with radius `r` touches it (for the eraser).
    pub fn hit(&self, p: [f32; 2], r: f32) -> bool {
        if !self.bounds().inflate(r).intersects(Bounds {
            x0: p[0],
            y0: p[1],
            x1: p[0],
            y1: p[1],
        }) {
            return false;
        }
        let reach = r + self.width() / 2.0;
        match self {
            Element::Stroke { points, .. } => ink::near_polyline(points, p, reach),
            Element::Shape {
                kind,
                from,
                to,
                fill,
                ..
            } => ink::near_shape(*kind, *from, *to, *fill, p, reach),
            // Bounds checked above: anywhere in the box.
            _ => true,
        }
    }
}

/// Part of the canvas that is shown: screen = world * scale + offset (logical pixels).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct View {
    pub x: f32,
    pub y: f32,
    pub scale: f32,
}

impl Default for View {
    fn default() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            scale: 1.0,
        }
    }
}

/// Smallest and largest zoom.
pub const MIN_SCALE: f32 = 0.1;
pub const MAX_SCALE: f32 = 8.0;

impl View {
    pub fn to_world(self, x: f32, y: f32) -> [f32; 2] {
        [(x - self.x) / self.scale, (y - self.y) / self.scale]
    }

    #[cfg(test)]
    pub fn to_screen(self, p: [f32; 2]) -> (f32, f32) {
        (p[0] * self.scale + self.x, p[1] * self.scale + self.y)
    }

    /// What a screen of `size` shows, in world coordinates.
    pub fn visible(self, size: (f32, f32)) -> Bounds {
        let a = self.to_world(0.0, 0.0);
        let b = self.to_world(size.0, size.1);
        Bounds {
            x0: a[0],
            y0: a[1],
            x1: b[0],
            y1: b[1],
        }
    }
}

/// The saved note: its elements and where it was looked at last.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Doc {
    /// Format of the file, for later changes.
    #[serde(default = "doc_version")]
    pub version: u32,
    #[serde(default)]
    pub view: View,
    #[serde(default)]
    pub elements: Vec<Element>,
}

/// 2: texts and pictures.
fn doc_version() -> u32 {
    2
}

impl Doc {
    pub fn new() -> Self {
        Self {
            version: doc_version(),
            ..Self::default()
        }
    }

    /// Everything on the canvas; `None` if it is empty.
    pub fn bounds(&self) -> Option<Bounds> {
        self.elements
            .iter()
            .map(Element::bounds)
            .reduce(Bounds::union)
    }
}

/// The whole scratchpad: its pages, and which one was looked at last.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Book {
    #[serde(default = "book_version")]
    pub version: u32,
    #[serde(default)]
    pub page: usize,
    pub pages: Vec<Doc>,
}

/// 3: pages (version 2 files are one page, see `store::load`).
fn book_version() -> u32 {
    3
}

impl Book {
    pub fn new() -> Self {
        Self::of(vec![Doc::new()], 0)
    }

    /// The pages (at least one), `page` kept in range.
    pub fn of(mut pages: Vec<Doc>, page: usize) -> Self {
        if pages.is_empty() {
            pages.push(Doc::new());
        }
        Self {
            version: book_version(),
            page: page.min(pages.len() - 1),
            pages,
        }
    }
}

impl Default for Book {
    fn default() -> Self {
        Self::new()
    }
}

/// The pages as saved, borrowed (saving must not copy every page).
#[derive(Serialize)]
pub struct BookRef<'a> {
    pub version: u32,
    pub page: usize,
    pub pages: Vec<&'a Doc>,
}

impl<'a> BookRef<'a> {
    pub fn new(pages: Vec<&'a Doc>, page: usize) -> Self {
        Self {
            version: book_version(),
            page,
            pages,
        }
    }
}

/// A change, with what is needed to take it back. Indices are ascending.
#[derive(Clone, Debug)]
enum Change {
    Add(Vec<(usize, Element)>),
    Remove(Vec<(usize, Element)>),
    /// The elements at these indices were moved by the offset.
    Move(Vec<usize>, [f32; 2]),
    /// Several changes as one step, in this order.
    Batch(Vec<Change>),
}

/// At most this many steps can be undone.
const HISTORY: usize = 200;

/// The note with its undo and redo history.
#[derive(Default)]
pub struct Pad {
    pub doc: Doc,
    undo: Vec<Change>,
    redo: Vec<Change>,
}

impl Pad {
    pub fn new(doc: Doc) -> Self {
        Self {
            doc,
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn record(&mut self, c: Change) {
        self.undo.push(c);
        if self.undo.len() > HISTORY {
            self.undo.remove(0);
        }
        self.redo.clear();
    }

    pub fn add(&mut self, e: Element) {
        let i = self.doc.elements.len();
        self.doc.elements.push(e.clone());
        self.record(Change::Add(vec![(i, e)]));
    }

    /// Removes the elements at `indices` (any order, duplicates allowed) as one step.
    pub fn remove(&mut self, indices: &[usize]) {
        let mut idx: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|&i| i < self.doc.elements.len())
            .collect();
        idx.sort_unstable();
        idx.dedup();
        if idx.is_empty() {
            return;
        }
        let removed: Vec<(usize, Element)> = idx
            .iter()
            .map(|&i| (i, self.doc.elements[i].clone()))
            .collect();
        for &i in idx.iter().rev() {
            self.doc.elements.remove(i);
        }
        self.record(Change::Remove(removed));
    }

    /// Moves the elements at `indices` by `d` as one step.
    pub fn translate(&mut self, indices: &[usize], d: [f32; 2]) {
        let idx: Vec<usize> = indices
            .iter()
            .copied()
            .filter(|&i| i < self.doc.elements.len())
            .collect();
        if idx.is_empty() || d == [0.0, 0.0] {
            return;
        }
        for &i in &idx {
            self.doc.elements[i].translate(d);
        }
        self.record(Change::Move(idx, d));
    }

    /// Copies the elements at `indices`, moved by `d`, to the top as one step. Returns
    /// the indices of the copies.
    pub fn duplicate(&mut self, indices: &[usize], d: [f32; 2]) -> Vec<usize> {
        let start = self.doc.elements.len();
        let copies: Vec<(usize, Element)> = indices
            .iter()
            .filter_map(|&i| self.doc.elements.get(i))
            .cloned()
            .enumerate()
            .map(|(n, mut e)| {
                e.translate(d);
                // A copy of a background is an ordinary picture on top.
                if let Element::Image { background, .. } = &mut e {
                    *background = false;
                }
                (start + n, e)
            })
            .collect();
        if copies.is_empty() {
            return Vec::new();
        }
        let added = copies.iter().map(|c| c.0).collect();
        self.doc.elements.extend(copies.iter().map(|c| c.1.clone()));
        self.record(Change::Add(copies));
        added
    }

    /// Replaces each element at the given index by its pieces (none: removed), keeping
    /// the order, as one step.
    pub fn replace(&mut self, mut with: Vec<(usize, Vec<Element>)>) {
        with.retain(|(i, _)| *i < self.doc.elements.len());
        with.sort_by_key(|w| w.0);
        with.dedup_by_key(|w| w.0);
        if with.is_empty() {
            return;
        }
        let removed: Vec<(usize, Element)> = with
            .iter()
            .map(|(i, _)| (*i, self.doc.elements[*i].clone()))
            .collect();
        let mut added = Vec::new();
        let mut out = Vec::with_capacity(self.doc.elements.len());
        let mut next = with.iter().peekable();
        for (i, e) in std::mem::take(&mut self.doc.elements)
            .into_iter()
            .enumerate()
        {
            match next.peek() {
                Some((j, pieces)) if *j == i => {
                    for p in pieces {
                        added.push((out.len(), p.clone()));
                        out.push(p.clone());
                    }
                    next.next();
                }
                _ => out.push(e),
            }
        }
        self.doc.elements = out;
        self.record(Change::Batch(vec![
            Change::Remove(removed),
            Change::Add(added),
        ]));
    }

    /// Pins the picture at `i` as the background (moved to the bottom) or loosens it again
    /// (moved to the top), as one step. Returns its new index.
    pub fn set_background(&mut self, i: usize, on: bool) -> Option<usize> {
        let old = self.doc.elements.get(i)?.clone();
        let Element::Image { background, .. } = &old else {
            return None;
        };
        if *background == on {
            return Some(i);
        }
        let mut new = old.clone();
        if let Element::Image { background, .. } = &mut new {
            *background = on;
        }
        self.doc.elements.remove(i);
        // Below everything, but above backgrounds pinned before it.
        let to = if on {
            self.doc
                .elements
                .iter()
                .take_while(|e| e.is_background())
                .count()
        } else {
            self.doc.elements.len()
        };
        self.doc.elements.insert(to, new.clone());
        self.record(Change::Batch(vec![
            Change::Remove(vec![(i, old)]),
            Change::Add(vec![(to, new)]),
        ]));
        Some(to)
    }

    /// Empties the canvas as one step (can be undone).
    pub fn clear(&mut self) {
        let all: Vec<usize> = (0..self.doc.elements.len()).collect();
        self.remove(&all);
    }

    fn apply(elements: &mut Vec<Element>, c: &Change, forward: bool) {
        let (items, insert) = match c {
            Change::Add(v) => (v, forward),
            Change::Remove(v) => (v, !forward),
            Change::Batch(v) => {
                if forward {
                    v.iter().for_each(|c| Self::apply(elements, c, true));
                } else {
                    v.iter().rev().for_each(|c| Self::apply(elements, c, false));
                }
                return;
            }
            Change::Move(idx, d) => {
                let d = if forward { *d } else { [-d[0], -d[1]] };
                for &i in idx {
                    if let Some(e) = elements.get_mut(i) {
                        e.translate(d);
                    }
                }
                return;
            }
        };
        if insert {
            for (i, e) in items {
                elements.insert((*i).min(elements.len()), e.clone());
            }
        } else {
            for (i, _) in items.iter().rev() {
                if *i < elements.len() {
                    elements.remove(*i);
                }
            }
        }
    }

    pub fn undo(&mut self) -> bool {
        let Some(c) = self.undo.pop() else {
            return false;
        };
        Self::apply(&mut self.doc.elements, &c, false);
        self.redo.push(c);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(c) = self.redo.pop() else {
            return false;
        };
        Self::apply(&mut self.doc.elements, &c, true);
        self.undo.push(c);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dot(x: f32) -> Element {
        Element::Stroke {
            points: vec![[x, 0.0], [x + 1.0, 0.0]],
            color: [255, 255, 255, 255],
            width: 4.0,
            marker: false,
        }
    }

    fn xs(p: &Pad) -> Vec<f32> {
        p.doc.elements.iter().map(|e| e.bounds().x0 + 3.0).collect()
    }

    #[test]
    fn undo_and_redo_restore_order() {
        let mut p = Pad::new(Doc::new());
        for x in [1.0, 2.0, 3.0, 4.0] {
            p.add(dot(x));
        }
        p.remove(&[3, 1, 1]);
        assert_eq!(xs(&p), [1.0, 3.0]);
        assert!(p.undo());
        assert_eq!(xs(&p), [1.0, 2.0, 3.0, 4.0]);
        assert!(p.redo());
        assert_eq!(xs(&p), [1.0, 3.0]);
        p.clear();
        assert!(p.doc.elements.is_empty());
        assert!(p.undo());
        assert_eq!(xs(&p), [1.0, 3.0]);
        // A new change drops what could be redone.
        p.add(dot(9.0));
        assert!(!p.can_redo());
        assert!(p.undo());
        assert!(p.undo());
        assert_eq!(xs(&p), [1.0, 2.0, 3.0, 4.0]);
    }

    #[test]
    fn lasso_moves_and_copies() {
        let mut p = Pad::new(Doc::new());
        for x in [0.0, 50.0] {
            p.add(dot(x));
        }
        let lasso = [[-10.0, -10.0], [20.0, -10.0], [20.0, 10.0], [-10.0, 10.0]];
        let caught: Vec<usize> = (0..2)
            .filter(|&i| p.doc.elements[i].in_lasso(&lasso))
            .collect();
        assert_eq!(caught, [0]);
        p.translate(&caught, [100.0, 0.0]);
        assert_eq!(xs(&p), [100.0, 50.0]);
        assert_eq!(p.duplicate(&[0], [10.0, 0.0]), [2]);
        assert_eq!(xs(&p), [100.0, 50.0, 110.0]);
        assert!(p.undo());
        assert!(p.undo());
        assert_eq!(xs(&p), [0.0, 50.0]);
        assert!(p.redo());
        assert_eq!(xs(&p), [100.0, 50.0]);
        let r = Element::Shape {
            kind: ShapeKind::Rect,
            from: [0.0, 0.0],
            to: [15.0, 5.0],
            color: [0; 4],
            width: 2.0,
            fill: false,
        };
        assert!(r.in_lasso(&lasso));
        assert!(!r.in_lasso(&lasso[..2]));
    }

    #[test]
    fn mapped_scales_points_and_width() {
        let e = dot(10.0).mapped(|p| [p[0] * 2.0, p[1] * 2.0], 2.0);
        assert_eq!(
            e,
            Element::Stroke {
                points: vec![[20.0, 0.0], [22.0, 0.0]],
                color: [255, 255, 255, 255],
                width: 8.0,
                marker: false,
            }
        );
    }

    #[test]
    fn rubbing_splits_in_place_and_undoes() {
        let mut p = Pad::new(Doc::new());
        p.add(dot(-500.0));
        p.add(Element::Stroke {
            points: vec![[0.0, 0.0], [100.0, 0.0]],
            color: [0; 4],
            width: 4.0,
            marker: true,
        });
        p.add(dot(500.0));
        let cuts = [[50.0, 0.0]];
        assert!(p.doc.elements[0].rub(&cuts, 5.0).is_none());
        let pieces = p.doc.elements[1].rub(&cuts, 5.0).unwrap();
        assert_eq!(pieces.len(), 2);
        assert!(matches!(pieces[0], Element::Stroke { marker: true, .. }));
        p.replace(vec![(1, pieces)]);
        assert_eq!(p.doc.elements.len(), 4);
        assert_eq!(xs(&p)[3], 500.0, "order kept");
        assert!(p.undo());
        assert_eq!(xs(&p), [-500.0, 0.0, 500.0]);
        assert!(p.redo());
        assert_eq!(p.doc.elements.len(), 4);
        // Shapes become lines, filled ones go as a whole.
        let mut r = Element::Shape {
            kind: ShapeKind::Rect,
            from: [0.0, 0.0],
            to: [100.0, 50.0],
            color: [0; 4],
            width: 2.0,
            fill: false,
        };
        assert_eq!(r.rub(&[[50.0, 0.0]], 5.0).unwrap().len(), 1);
        if let Element::Shape { fill, .. } = &mut r {
            *fill = true;
        }
        assert!(r.rub(&[[50.0, 0.0]], 5.0).unwrap().is_empty());
    }

    #[test]
    fn eraser_hits_lines_and_shapes() {
        let s = Element::Stroke {
            points: vec![[0.0, 0.0], [100.0, 0.0]],
            color: [0; 4],
            width: 4.0,
            marker: false,
        };
        assert!(s.hit([50.0, 5.0], 4.0));
        assert!(!s.hit([50.0, 20.0], 4.0));
        let r = Element::Shape {
            kind: ShapeKind::Rect,
            from: [0.0, 0.0],
            to: [100.0, 50.0],
            color: [0; 4],
            width: 2.0,
            fill: false,
        };
        assert!(r.hit([100.0, 25.0], 3.0));
        assert!(!r.hit([50.0, 25.0], 3.0), "an empty rectangle is hollow");
        let filled = Element::Shape {
            kind: ShapeKind::Rect,
            from: [0.0, 0.0],
            to: [100.0, 50.0],
            color: [0; 4],
            width: 2.0,
            fill: true,
        };
        assert!(filled.hit([50.0, 25.0], 3.0));
        let e = Element::Shape {
            kind: ShapeKind::Ellipse,
            from: [0.0, 0.0],
            to: [100.0, 100.0],
            color: [0; 4],
            width: 2.0,
            fill: false,
        };
        assert!(e.hit([50.0, 0.0], 3.0));
        assert!(!e.hit([2.0, 2.0], 3.0), "the corner of the box is outside");
    }

    #[test]
    fn view_maps_both_ways() {
        let v = View {
            x: 10.0,
            y: -20.0,
            scale: 2.0,
        };
        let w = v.to_world(50.0, 30.0);
        assert_eq!(v.to_screen(w), (50.0, 30.0));
    }
}
