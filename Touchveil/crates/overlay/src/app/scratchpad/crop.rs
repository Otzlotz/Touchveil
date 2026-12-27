//! Cropping a picture: a frame with large grips at its corners and edges over the whole
//! picture, the part outside it darkened. Dragging a grip moves that edge, dragging inside
//! moves the frame. "Done" keeps the part inside (the picture itself stays whole, so
//! cropping again can bring the rest back); undo takes it back.

use super::{Popup, Tool};
use crate::app::Overlay;
use crate::layout::Rect;
use crate::scratchpad::{Element, View};
use tiny_skia::{Paint, PathBuilder, Pixmap, Stroke, Transform};

/// How far from an edge a finger still takes it (screen pixels).
const GRIP: f32 = 32.0;
/// Smallest part that can be kept (screen pixels).
const MIN_SIDE: f32 = 24.0;

/// Which edges a finger moves; none = the whole frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Grip {
    left: bool,
    top: bool,
    right: bool,
    bottom: bool,
}

/// A picture being cropped.
pub(super) struct Crop {
    /// The picture's index on the page.
    pub index: usize,
    /// Box of the whole picture (world): x, y, width, height.
    full: [f32; 4],
    /// The part kept, as parts of the whole picture (x, y, width, height, 0..1).
    sel: [f32; 4],
    /// The finger moving it: slot, grip, where it came down (world), `sel` then.
    drag: Option<(u32, Grip, [f32; 2], [f32; 4])>,
}

impl Crop {
    /// Starts on picture `index`, which is `e`.
    pub fn new(index: usize, e: &Element) -> Option<Self> {
        let Element::Image { at, w, h, crop, .. } = e else {
            return None;
        };
        let sel = crop.unwrap_or([0.0, 0.0, 1.0, 1.0]);
        let (fw, fh) = (w / sel[2].max(1e-4), h / sel[3].max(1e-4));
        Some(Self {
            index,
            full: [at[0] - sel[0] * fw, at[1] - sel[1] * fh, fw, fh],
            sel,
            drag: None,
        })
    }

    /// The whole picture as an element (for drawing it under the frame).
    pub fn whole(&self, e: &Element) -> Option<Element> {
        let Element::Image { file, .. } = e else {
            return None;
        };
        Some(Element::Image {
            at: [self.full[0], self.full[1]],
            w: self.full[2],
            h: self.full[3],
            file: file.clone(),
            background: false,
            crop: None,
        })
    }

    /// `e` with the part chosen.
    pub fn apply(&self, e: &Element) -> Option<Element> {
        let Element::Image {
            file, background, ..
        } = e
        else {
            return None;
        };
        let [x, y, w, h] = self.sel;
        let whole = x <= 1e-4 && y <= 1e-4 && w >= 1.0 - 1e-4 && h >= 1.0 - 1e-4;
        Some(Element::Image {
            at: [
                self.full[0] + x * self.full[2],
                self.full[1] + y * self.full[3],
            ],
            w: w * self.full[2],
            h: h * self.full[3],
            file: file.clone(),
            background: *background,
            crop: (!whole).then_some(self.sel),
        })
    }

    /// A rectangle of the picture (parts of it) on the screen.
    fn screen(&self, part: [f32; 4], view: View) -> Rect {
        let [fx, fy, fw, fh] = self.full;
        Rect {
            x: (fx + part[0] * fw) * view.scale + view.x,
            y: (fy + part[1] * fh) * view.scale + view.y,
            w: part[2] * fw * view.scale,
            h: part[3] * fh * view.scale,
        }
    }

    /// The frame on the screen.
    pub fn frame(&self, view: View) -> Rect {
        self.screen(self.sel, view)
    }

    /// Which edges a finger at (x, y) takes; `None` if it is away from the frame.
    fn grip_at(&self, x: f32, y: f32, view: View) -> Option<Grip> {
        let r = self.frame(view);
        let near = |a: f32, b: f32| (a - b).abs() <= GRIP;
        let in_x = x >= r.x - GRIP && x <= r.x + r.w + GRIP;
        let in_y = y >= r.y - GRIP && y <= r.y + r.h + GRIP;
        if !in_x || !in_y {
            return None;
        }
        // Small frames: the edges' grips must not cover the middle completely.
        let g = Grip {
            left: near(x, r.x) && x < r.x + r.w / 3.0,
            right: near(x, r.x + r.w) && x > r.x + r.w * 2.0 / 3.0,
            top: near(y, r.y) && y < r.y + r.h / 3.0,
            bottom: near(y, r.y + r.h) && y > r.y + r.h * 2.0 / 3.0,
        };
        let inside = r.contains(x, y);
        (g != Grip::default() || inside).then_some(g)
    }

    /// A finger came down; returns true if it took the frame.
    fn down(&mut self, slot: u32, x: f32, y: f32, view: View) -> bool {
        if self.drag.is_some() {
            return false;
        }
        let Some(g) = self.grip_at(x, y, view) else {
            return false;
        };
        self.drag = Some((slot, g, view.to_world(x, y), self.sel));
        true
    }

    /// The finger moved: its edges (or the whole frame) follow, kept inside the picture.
    fn moved(&mut self, slot: u32, x: f32, y: f32, view: View) -> bool {
        let Some((s, g, from, start)) = self.drag else {
            return false;
        };
        if s != slot {
            return false;
        }
        let w = view.to_world(x, y);
        let (dx, dy) = (
            (w[0] - from[0]) / self.full[2].max(1e-4),
            (w[1] - from[1]) / self.full[3].max(1e-4),
        );
        let [sx, sy, sw, sh] = start;
        // Zoomed out, the frame may already be smaller than MIN_SIDE: then it can only grow.
        let min_w = (MIN_SIDE / view.scale / self.full[2].max(1e-4)).min(sw);
        let min_h = (MIN_SIDE / view.scale / self.full[3].max(1e-4)).min(sh);
        let (mut x0, mut y0, mut x1, mut y1) = (sx, sy, sx + sw, sy + sh);
        if g == Grip::default() {
            let dx = dx.min(1.0 - x1).max(-x0);
            let dy = dy.min(1.0 - y1).max(-y0);
            (x0, x1, y0, y1) = (x0 + dx, x1 + dx, y0 + dy, y1 + dy);
        } else {
            if g.left {
                x0 = (x0 + dx).min(x1 - min_w).max(0.0);
            }
            if g.right {
                x1 = (x1 + dx).max(x0 + min_w).min(1.0);
            }
            if g.top {
                y0 = (y0 + dy).min(y1 - min_h).max(0.0);
            }
            if g.bottom {
                y1 = (y1 + dy).max(y0 + min_h).min(1.0);
            }
        }
        self.sel = [x0, y0, x1 - x0, y1 - y0];
        true
    }

    fn up(&mut self, slot: u32) -> bool {
        if self.drag.is_some_and(|d| d.0 == slot) {
            self.drag = None;
            return true;
        }
        false
    }

    /// Back to the whole picture.
    pub fn reset(&mut self) {
        self.sel = [0.0, 0.0, 1.0, 1.0];
    }

    /// Darkens the picture outside the frame, and draws the frame with its grips.
    pub fn draw(&self, pix: &mut Pixmap, view: View, k: f32) {
        let all = self.screen([0.0, 0.0, 1.0, 1.0], view);
        let f = self.frame(view);
        let mut dim = Paint::default();
        dim.set_color_rgba8(0, 0, 0, 150);
        let parts = [
            (all.x, all.y, all.w, f.y - all.y),
            (all.x, f.y + f.h, all.w, all.y + all.h - f.y - f.h),
            (all.x, f.y, f.x - all.x, f.h),
            (f.x + f.w, f.y, all.x + all.w - f.x - f.w, f.h),
        ];
        for (x, y, w, h) in parts {
            if let Some(r) = tiny_skia::Rect::from_xywh(x * k, y * k, w * k, h * k) {
                pix.fill_rect(r, &dim, Transform::identity(), None);
            }
        }
        let mut line = Paint::default();
        line.set_color_rgba8(255, 255, 255, 235);
        line.anti_alias = true;
        if let Some(r) = tiny_skia::Rect::from_xywh(f.x * k, f.y * k, f.w * k, f.h * k) {
            let s = Stroke {
                width: 2.0 * k,
                ..Stroke::default()
            };
            pix.stroke_path(
                &PathBuilder::from_rect(r),
                &line,
                &s,
                Transform::identity(),
                None,
            );
        }
        // Thick corners and edge marks show where to take it.
        let (l, t) = (GRIP * 0.75 * k, 6.0 * k);
        let (x0, y0, x1, y1) = (f.x * k, f.y * k, (f.x + f.w) * k, (f.y + f.h) * k);
        let (mx, my) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        let mut pb = PathBuilder::new();
        for (x, y, dx, dy) in [
            (x0, y0, 1.0, 1.0),
            (x1, y0, -1.0, 1.0),
            (x0, y1, 1.0, -1.0),
            (x1, y1, -1.0, -1.0),
        ] {
            pb.move_to(x + dx * l, y);
            pb.line_to(x, y);
            pb.line_to(x, y + dy * l);
        }
        for (ax, ay, bx, by) in [
            (mx - l / 2.0, y0, mx + l / 2.0, y0),
            (mx - l / 2.0, y1, mx + l / 2.0, y1),
            (x0, my - l / 2.0, x0, my + l / 2.0),
            (x1, my - l / 2.0, x1, my + l / 2.0),
        ] {
            pb.move_to(ax, ay);
            pb.line_to(bx, by);
        }
        if let Some(p) = pb.finish() {
            let s = Stroke {
                width: t,
                line_cap: tiny_skia::LineCap::Round,
                ..Stroke::default()
            };
            pix.stroke_path(&p, &line, &s, Transform::identity(), None);
        }
    }
}

impl Overlay {
    /// Starts cropping the one selected picture.
    pub(super) fn pad_crop_start(&mut self) {
        let Some((i, _)) = self.pad_selected_image() else {
            return;
        };
        let Some(e) = self.pad.pad.as_ref().and_then(|p| p.doc.elements.get(i)) else {
            return;
        };
        self.pad.crop = Crop::new(i, e);
        if self.pad.crop.is_some() {
            self.pad.tool = Tool::Lasso;
            self.pad.popup = Some(Popup::Crop);
            self.pad.base_ok = false;
            self.pad_layout();
            self.pad_render();
        }
    }

    /// Keeps the part in the frame (one step, undo brings the rest back).
    pub(super) fn pad_crop_done(&mut self) {
        let Some(c) = self.pad.crop.take() else {
            return;
        };
        if let Some(p) = &mut self.pad.pad {
            if let Some(new) = p.doc.elements.get(c.index).and_then(|e| c.apply(e)) {
                if p.doc.elements[c.index] != new {
                    p.replace(vec![(c.index, vec![new])]);
                }
            }
        }
        self.pad.selection = vec![c.index];
        self.pad.popup = Some(Popup::Selection);
        self.pad_changed();
    }

    pub(super) fn pad_crop_cancel(&mut self) {
        if let Some(c) = self.pad.crop.take() {
            self.pad.selection = vec![c.index];
            self.pad.popup = Some(Popup::Selection);
        }
        self.pad.base_ok = false;
        self.pad_layout();
        self.pad_render();
    }

    pub(super) fn pad_crop_reset(&mut self) {
        if let Some(c) = &mut self.pad.crop {
            c.reset();
        }
        self.pad_render();
    }

    /// Fingers while cropping: only the frame can be moved.
    pub(super) fn pad_crop_down(&mut self, slot: u32, x: f32, y: f32) {
        let view = self.pad.view();
        if let Some(c) = &mut self.pad.crop {
            if c.down(slot, x, y, view) {
                self.pad_render();
            }
        }
    }

    pub(super) fn pad_crop_move(&mut self, slot: u32, x: f32, y: f32) {
        let view = self.pad.view();
        if let Some(c) = &mut self.pad.crop {
            if c.moved(slot, x, y, view) {
                self.pad_render();
            }
        }
    }

    pub(super) fn pad_crop_up(&mut self, slot: u32) {
        if let Some(c) = &mut self.pad.crop {
            if c.up(slot) {
                self.pad_layout();
                self.pad_render();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pic(crop: Option<[f32; 4]>) -> Element {
        Element::Image {
            at: [10.0, 20.0],
            w: 100.0,
            h: 50.0,
            file: "a.png".into(),
            background: true,
            crop,
        }
    }

    #[test]
    fn crop_keeps_scale_and_can_be_undone_by_reset() {
        let view = View::default();
        let mut c = Crop::new(0, &pic(None)).unwrap();
        // Take the left edge 30 px in, the bottom edge 10 px up.
        assert!(c.down(1, 10.0, 45.0, view));
        assert!(c.moved(1, 40.0, 45.0, view));
        assert!(c.up(1));
        assert!(c.down(2, 60.0, 70.0, view));
        assert!(c.moved(2, 60.0, 60.0, view));
        c.up(2);
        let e = c.apply(&pic(None)).unwrap();
        let Element::Image {
            at,
            w,
            h,
            crop,
            background,
            ..
        } = &e
        else {
            unreachable!()
        };
        assert_eq!(*at, [40.0, 20.0]);
        assert!((w - 70.0).abs() < 1e-3 && (h - 40.0).abs() < 1e-3);
        assert!(*background);
        let crop = crop.unwrap();
        assert!((crop[0] - 0.3).abs() < 1e-4 && (crop[3] - 0.8).abs() < 1e-4);

        // Cropping the cropped picture again starts from the whole picture.
        let mut again = Crop::new(0, &e).unwrap();
        let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-3);
        assert!(
            near(again.full, [10.0, 20.0, 100.0, 50.0]),
            "{:?}",
            again.full
        );
        again.reset();
        let Element::Image { at, w, h, crop, .. } = again.apply(&e).unwrap() else {
            unreachable!()
        };
        assert!(near([at[0], at[1], w, h], [10.0, 20.0, 100.0, 50.0]));
        assert_eq!(crop, None);
    }

    #[test]
    fn a_small_frame_can_be_moved_when_zoomed_out() {
        let view = View {
            scale: 0.2,
            ..View::default()
        };
        let part = pic(Some([0.25, 0.25, 0.75, 0.75]));
        for (gx, gy) in [(0.0, 0.0), (0.5, 0.5), (1.0, 1.0)] {
            for to in [-500.0, 500.0] {
                let mut c = Crop::new(0, &part).unwrap();
                let f = c.frame(view);
                assert!(c.down(1, f.x + f.w * gx, f.y + f.h * gy, view));
                c.moved(1, to, to, view);
                let [x, y, w, h] = c.sel;
                assert!(x >= 0.0 && y >= 0.0 && w > 0.0 && h > 0.0, "{:?}", c.sel);
                assert!(x + w <= 1.0 + 1e-5 && y + h <= 1.0 + 1e-5, "{:?}", c.sel);
            }
        }
    }

    #[test]
    fn frame_stays_inside_the_picture() {
        let view = View::default();
        let mut c = Crop::new(0, &pic(None)).unwrap();
        assert!(c.down(1, 12.0, 22.0, view), "top left corner");
        c.moved(1, 500.0, 500.0, view);
        let [x, y, w, h] = c.sel;
        assert!(x + w <= 1.0 + 1e-5 && y + h <= 1.0 + 1e-5);
        assert!(w * 100.0 >= MIN_SIDE - 1e-3 && h * 50.0 >= MIN_SIDE - 1e-3);
        assert!(!c.down(2, 500.0, 500.0, view), "one finger at a time");
        c.up(1);
        assert!(!c.down(3, 900.0, 900.0, view), "far away");
    }
}
