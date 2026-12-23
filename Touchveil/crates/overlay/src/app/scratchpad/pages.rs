//! Pages of the scratchpad: the bar at the bottom (‹ 2 / 5 ›), the popup with a preview of
//! every page, and turning pages with a swipe of three fingers.
//!
//! Every page is a canvas of its own with its own undo history. The page shown lives in
//! `PadView::pad`; the others wait in `PadView::pages` (the shown one's place there holds
//! an empty stand-in). An empty page that is left is dropped, unless it is the only one.

use super::Swipe;
use crate::app::{Overlay, Target};
use crate::scratchpad::{render, Doc, Pad, View};
use layer_shika::slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use tiny_skia::Pixmap;

/// Longer side of a page preview in the pages popup (pixels).
const THUMB: f32 = 220.0;
/// The same in the export popup.
const PREVIEW: f32 = 480.0;
/// A swipe turns the page once the fingers went this part of the screen's width.
const SWIPE_TURN: f32 = 0.12;

impl Overlay {
    /// Number of pages (at least one once the note is loaded).
    pub(super) fn pad_page_count(&self) -> usize {
        self.pad.pages.len().max(1)
    }

    /// Whatever was going on is dropped before another page is shown.
    fn pad_leave_page(&mut self) {
        self.pad_end_edit();
        self.pad_close_picker();
        self.pad.selection.clear();
        self.pad.popup = None;
        self.pad.live = None;
        self.pad.pinch = None;
        self.pad.swipe = None;
        self.pad.crop = None;
    }

    /// Shows page `n`. The page left goes back into the list, or away if it is empty.
    pub(super) fn pad_go(&mut self, n: usize) {
        let v = &self.pad;
        if v.pad.is_none() || n == v.page || n >= v.pages.len() {
            return;
        }
        self.pad_leave_page();
        let v = &mut self.pad;
        let cur = v.pad.take().unwrap_or_default();
        let mut n = n;
        if cur.doc.elements.is_empty() && v.pages.len() > 1 {
            v.pages.remove(v.page);
            if n > v.page {
                n -= 1;
            }
        } else {
            v.pages[v.page] = cur;
        }
        v.page = n;
        v.pad = Some(std::mem::take(&mut v.pages[n]));
        self.pad_changed();
    }

    /// A new, empty page after the last one, shown right away. `doc` is what it starts
    /// with. Returns false if the page shown is the last and empty (it is used instead).
    pub(super) fn pad_new_page(&mut self, doc: Doc) -> bool {
        let v = &self.pad;
        if v.pad.is_none() {
            return false;
        }
        let last_and_empty = v.page + 1 == v.pages.len()
            && v.pad.as_ref().is_some_and(|p| p.doc.elements.is_empty());
        if last_and_empty {
            self.pad_leave_page();
            self.pad.pad = Some(Pad::new(doc));
            self.pad_changed();
            return false;
        }
        self.pad.pages.push(Pad::new(doc));
        let n = self.pad.pages.len() - 1;
        self.pad_go(n);
        true
    }

    /// Removes the page shown; the one before it (or the next) is shown instead. The only
    /// page is emptied instead.
    pub(super) fn pad_delete_page(&mut self) {
        if self.pad.pad.is_none() {
            return;
        }
        self.pad_leave_page();
        let v = &mut self.pad;
        if v.pages.len() <= 1 {
            v.pad = Some(Pad::new(Doc::new()));
            v.pages = vec![Pad::default()];
            v.page = 0;
        } else {
            v.pages.remove(v.page);
            v.page = v.page.saturating_sub(1).min(v.pages.len() - 1);
            v.pad = Some(std::mem::take(&mut v.pages[v.page]));
        }
        self.pad_changed();
    }

    /// The label of the page button: "2 / 5".
    pub(super) fn pad_page_label(&self) -> String {
        format!("{} / {}", self.pad.page + 1, self.pad_page_count())
    }

    /// The "next" button on the last page makes a new one, unless that page is empty.
    pub(super) fn pad_on_last_page(&self) -> bool {
        self.pad.page + 1 >= self.pad_page_count()
    }

    pub(super) fn pad_page_empty(&self) -> bool {
        self.pad
            .pad
            .as_ref()
            .is_none_or(|p| p.doc.elements.is_empty())
    }

    /// Previews of all pages for the pages popup.
    pub(super) fn pad_make_thumbs(&mut self) {
        self.pad.thumbs = self.pad_render_pages(THUMB);
    }

    /// Larger previews of all pages for the export popup.
    pub(super) fn pad_page_previews(&self) -> Vec<Image> {
        self.pad_render_pages(PREVIEW)
    }

    /// Every page fitted into `side` pixels (the longer side).
    fn pad_render_pages(&self, side: f32) -> Vec<Image> {
        let bg = self.cfg.scratchpad.background.0;
        let screen = self.size;
        let v = &self.pad;
        (0..v.pages.len())
            .map(|i| {
                let doc = if i == v.page {
                    v.pad.as_ref().map(|p| &p.doc)
                } else {
                    v.pages.get(i).map(|p| &p.doc)
                };
                doc.and_then(|d| thumb(d, bg, screen, side))
                    .unwrap_or_default()
            })
            .collect()
    }

    // ---------- Swiping ----------

    /// Finger `slot` came down on the canvas at `x` (not stored in `touches` yet): with
    /// enough fingers on the canvas (and the swipe on), they turn pages instead of drawing
    /// or zooming. Returns true if they do.
    pub(super) fn pad_swipe_start(&mut self, slot: u32, x: f32) -> bool {
        let c = &self.cfg.scratchpad;
        if !c.page_swipe {
            return false;
        }
        let mut slots: Vec<u32> = self
            .touches
            .iter()
            .filter(|(_, t)| matches!(t.target, Target::PadCanvas | Target::None))
            .map(|(s, _)| *s)
            .collect();
        if slots.len() + 1 < c.page_fingers.max(3) as usize {
            return false;
        }
        // Whatever the first fingers started is dropped, the view goes back.
        let view = self
            .pad
            .pinch
            .as_ref()
            .map(|p| p.start_view)
            .unwrap_or_else(|| self.pad.view());
        self.pad.live = None;
        self.pad.pinch = None;
        self.pad.base_ok = false;
        let n = slots.len() as f32;
        let x0 = (self.pad_mean_x(&slots).unwrap_or(x) * n + x) / (n + 1.0);
        slots.push(slot);
        self.pad.swipe = Some(Swipe { slots, x0, view });
        true
    }

    fn pad_mean_x(&self, slots: &[u32]) -> Option<f32> {
        let xs: Vec<f32> = slots
            .iter()
            .filter_map(|s| self.touches.get(s).map(|t| t.x))
            .collect();
        (!xs.is_empty()).then(|| xs.iter().sum::<f32>() / xs.len() as f32)
    }

    /// The fingers moved: the canvas follows them sideways.
    pub(super) fn pad_swipe_move(&mut self) {
        let Some(s) = &self.pad.swipe else {
            return;
        };
        // Only fingers that are down: the one just come down is stored after `pad_down`.
        let Some(x) = self.pad_mean_x(&s.slots) else {
            return;
        };
        let view = View {
            x: s.view.x + (x - s.x0),
            ..s.view
        };
        if let Some(p) = &mut self.pad.pad {
            p.doc.view = view;
        }
        self.pad.base_ok = false;
        self.pad_render();
    }

    /// A finger of the swipe lifted at `x`: far enough to the left shows the next page,
    /// to the right the one before.
    pub(super) fn pad_swipe_end(&mut self, x: f32) {
        let Some(s) = self.pad.swipe.take() else {
            return;
        };
        let others: Vec<u32> = s
            .slots
            .iter()
            .copied()
            .filter(|sl| self.touches.contains_key(sl))
            .collect();
        let mut xs: Vec<f32> = others
            .iter()
            .filter_map(|sl| self.touches.get(sl).map(|t| t.x))
            .collect();
        xs.push(x);
        let mean = xs.iter().sum::<f32>() / xs.len() as f32;
        let dx = mean - s.x0;
        if let Some(p) = &mut self.pad.pad {
            p.doc.view = s.view;
        }
        self.pad.base_ok = false;
        let far = dx.abs() > self.size.0 * SWIPE_TURN;
        if far && dx < 0.0 && !self.pad_on_last_page() {
            self.pad_go(self.pad.page + 1);
        } else if far && dx > 0.0 && self.pad.page > 0 {
            self.pad_go(self.pad.page - 1);
        } else {
            self.pad_render();
        }
    }
}

/// A small picture of the whole page (its contents fitted in), `None` if it is empty.
fn thumb(doc: &Doc, bg: [u8; 4], screen: (f32, f32), side: f32) -> Option<Image> {
    let b = doc.bounds()?;
    // The shape of the screen, so all previews have the same size.
    let aspect = (screen.0.max(1.0) / screen.1.max(1.0)).clamp(0.5, 3.0);
    let (w, h) = if aspect >= 1.0 {
        (side, side / aspect)
    } else {
        (side * aspect, side)
    };
    let pad = 6.0;
    let scale = ((w - 2.0 * pad) / b.w().max(1.0)).min((h - 2.0 * pad) / b.h().max(1.0));
    let view = View {
        x: w / 2.0 - (b.x0 + b.x1) / 2.0 * scale,
        y: h / 2.0 - (b.y0 + b.y1) / 2.0 * scale,
        scale,
    };
    let mut pix = Pixmap::new(w.round() as u32, h.round() as u32)?;
    render::background(&mut pix, bg, render::Pattern::None, view, 1.0);
    render::elements(
        &mut pix,
        &doc.elements,
        &[],
        view,
        1.0,
        render::Quality::Export,
    );
    let buf =
        SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(pix.data(), pix.width(), pix.height());
    Some(Image::from_rgba8(buf))
}
