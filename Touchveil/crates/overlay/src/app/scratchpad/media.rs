//! Text boxes, pictures and the file picker of the scratchpad.
//!
//! Text: the text tool places a box with a tap (or opens an existing one) and the overlay
//! takes the keyboard (layer shell `keyboard_interactivity` exclusive) until Escape or a
//! tap outside the box ends it. The keys reach Rust through a Slint `FocusScope`; the text
//! and its cursor are drawn here like everything else on the canvas.
//!
//! Pictures and texts come from the clipboard (data-control, no focus needed) or from
//! the picker, which lists `pick_dirs` as large tiles. A selected picture can be traced
//! into vector shapes in the background.

use super::{dashed, Editing, Item, Picker, Popup, Tool, TAP, TEXT_SIZES};
use crate::app::view::num;
use crate::app::{Msg, Overlay};
use crate::layout::Rect;
use crate::scratchpad::clip::{self, Clip, Want};
use crate::scratchpad::edit::{Action, Editor};
use crate::scratchpad::files::{self, Pick};
use crate::scratchpad::images::{self, Stored};
use crate::scratchpad::vector::{self, VShape};
use crate::scratchpad::{render, text, Element, View};
use layer_shika::slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use layer_shika::slint_interpreter::{Struct, Value};
use layer_shika::KeyboardInteractivity;
use std::sync::atomic::Ordering;
use tiny_skia::Pixmap;

/// Longest side of a picture's preview in the picker (pixels).
const THUMB_SIDE: u32 = 320;
/// Width of a tile in the picker, in field sizes.
const TILE: f32 = 3.6;

/// Draws the text box being typed into, with its cursor and a dashed frame.
pub(super) fn draw_editing(frame: &mut Pixmap, ed: &Editing, view: View, k: f32) {
    let ts = render::transform(view, k);
    let e = ed.element();
    render::draw_element(frame, &e, ts, render::Quality::Screen);
    let fonts = text::fonts();
    let (cx, cy) = fonts.caret(&ed.ed.text, ed.ed.size, ed.ed.cursor);
    let (x, y) = (ed.at[0] + cx, ed.at[1] + cy);
    let mut pb = tiny_skia::PathBuilder::new();
    pb.move_to(x, y + ed.ed.size * 0.1);
    pb.line_to(x, y + ed.ed.size * (text::LINE - 0.1));
    if let Some(caret) = pb.finish() {
        let mut p = tiny_skia::Paint::default();
        let [r, g, b, _] = ed.color;
        p.set_color_rgba8(r, g, b, 255);
        let s = tiny_skia::Stroke {
            width: 2.0 / view.scale,
            ..Default::default()
        };
        frame.stroke_path(&caret, &p, &s, ts, None);
    }
    let b = e.bounds().inflate(6.0 / view.scale);
    let r = tiny_skia::Rect::from_xywh(
        (b.x0 * view.scale + view.x) * k,
        (b.y0 * view.scale + view.y) * k,
        b.w() * view.scale * k,
        b.h() * view.scale * k,
    );
    if let Some(r) = r {
        dashed(frame, &tiny_skia::PathBuilder::from_rect(r), k);
    }
}

/// Title of the picker.
pub(super) fn picker_title(pick: Pick, p: Option<&Picker>) -> String {
    let what = match pick {
        Pick::Image => "picture",
        Pick::Text => "text file",
    };
    match p {
        Some(p) if p.entries.is_empty() => format!("No {what}s found in the folders of pick_dirs."),
        _ => format!("Choose a {what}"),
    }
}

impl Overlay {
    // ---------- Text ----------

    /// Takes the keyboard from the compositor while a text box is typed into, and gives it
    /// back afterwards.
    pub(in crate::app) fn pad_keyboard(&mut self, on: bool) {
        if self.pad.keyboard == on {
            return;
        }
        self.pad.keyboard = on;
        self.keys_focus(on);
        if let Some(shell) = &self.shell {
            let mode = if on {
                KeyboardInteractivity::Exclusive
            } else {
                KeyboardInteractivity::None
            };
            if let Err(e) = shell
                .surface(crate::SURFACE)
                .set_keyboard_interactivity(mode)
            {
                eprintln!("Keyboard: {e}");
            }
        }
        let f = if on {
            "pad-keys-focus"
        } else {
            "pad-keys-blur"
        };
        if let Err(e) = self.ui.invoke(f, &[]) {
            eprintln!("{f}: {e:?}");
        }
    }

    fn pad_start_edit(&mut self, index: Option<usize>, at: [f32; 2], ed: Editor, color: [u8; 4]) {
        self.pad.editing = Some(Editing {
            index,
            at,
            color,
            ed,
        });
        self.pad.base_ok = false;
        self.pad_keyboard(true);
        self.pad_render();
    }

    /// Ends typing: the text goes into the note (an empty box goes away).
    pub(super) fn pad_end_edit(&mut self) {
        let Some(ed) = self.pad.editing.take() else {
            return;
        };
        self.pad_keyboard(false);
        self.pad.base_ok = false;
        let empty = ed.ed.text.trim().is_empty();
        if let Some(p) = &mut self.pad.pad {
            match ed.index {
                Some(i) if empty => p.remove(&[i]),
                Some(i) => {
                    let new = ed.element();
                    if p.doc.elements.get(i) != Some(&new) {
                        p.replace(vec![(i, vec![new])]);
                    }
                }
                None if empty => {}
                None => p.add(ed.element()),
            }
        }
        if self.pad.on {
            self.pad_changed();
        }
    }

    /// A key while a text box is typed into.
    pub(in crate::app) fn pad_key(&mut self, key: &str, ctrl: bool) {
        let Some(ed) = &mut self.pad.editing else {
            return;
        };
        match ed.ed.key(key, ctrl) {
            Action::None => {}
            Action::Changed => self.pad_render(),
            Action::Done => self.pad_end_edit(),
            Action::Paste => self.pad_read_clipboard(Want::TextFirst),
        }
    }

    /// Size and color for a new text box.
    fn pad_text_style(&self) -> (f32, [u8; 4]) {
        let s = self.pad.styles[3];
        let colors = &self.cfg.scratchpad.colors;
        let size = TEXT_SIZES[s.width.min(TEXT_SIZES.len() - 1)] / self.pad.view().scale;
        (size, colors[s.color.min(colors.len() - 1)].0)
    }

    /// A tap of the text or picture tool at (x, y).
    pub(super) fn pad_tap(&mut self, x: f32, y: f32) {
        let view = self.pad.view();
        let p = view.to_world(x, y);
        let r = TAP / view.scale;
        let Some(pad) = &self.pad.pad else {
            return;
        };
        let under = |want: fn(&Element) -> bool| {
            (0..pad.doc.elements.len()).rev().find(|&i| {
                let e = &pad.doc.elements[i];
                want(e)
                    && e.frame().is_some_and(|b| {
                        let b = b.inflate(r);
                        p[0] >= b.x0 && p[0] <= b.x1 && p[1] >= b.y0 && p[1] <= b.y1
                    })
            })
        };
        match self.pad.tool {
            Tool::Text => {
                if let Some(ed) = &mut self.pad.editing {
                    let b = ed.element().bounds().inflate(r);
                    if p[0] >= b.x0 && p[0] <= b.x1 && p[1] >= b.y0 && p[1] <= b.y1 {
                        // In the box: the cursor goes there.
                        let rel = [p[0] - ed.at[0], p[1] - ed.at[1]];
                        ed.ed.cursor = text::fonts().offset_at(&ed.ed.text, ed.ed.size, rel);
                        self.pad_render();
                    } else {
                        self.pad_end_edit();
                    }
                    return;
                }
                let found = under(|e| matches!(e, Element::Text { .. }));
                if let Some(i) = found {
                    if let Element::Text {
                        at,
                        text: t,
                        size,
                        color,
                        ..
                    } = pad.doc.elements[i].clone()
                    {
                        let rel = [p[0] - at[0], p[1] - at[1]];
                        let cursor = text::fonts().offset_at(&t, size, rel);
                        self.pad_start_edit(Some(i), at, Editor::new(t, cursor, size), color);
                    }
                    return;
                }
                let (size, color) = self.pad_text_style();
                // The tap marks the middle of the first line.
                let at = [p[0], p[1] - size * text::LINE / 2.0];
                self.pad_start_edit(None, at, Editor::new(String::new(), 0, size), color);
                if !self.pad.typing_hint_shown {
                    self.pad.typing_hint_shown = true;
                    self.pad_toast(
                        "Type with the keyboard. Esc or a tap outside the box ends it.".into(),
                    );
                }
            }
            Tool::Image => {
                let found = under(|e| matches!(e, Element::Image { .. } | Element::Vector { .. }));
                if let Some(i) = found {
                    // Picked: move, scale or trace it like any selection.
                    self.pad.tool = Tool::Lasso;
                    self.pad.selection = vec![i];
                    self.pad.popup = Some(Popup::Selection);
                    self.pad.base_ok = false;
                    self.pad_layout();
                    self.pad_render();
                } else {
                    self.pad.popup = Some(Popup::Tool(Tool::Image));
                    self.pad_layout();
                }
            }
            _ => {}
        }
    }

    // ---------- Inserting ----------

    /// Where a box of `w` x `h` (world) is centered in the visible canvas below the
    /// toolbar.
    fn pad_center(&self, w: f32, h: f32) -> [f32; 2] {
        let view = self.pad.view();
        let top = self.layout.mirror_close.y + self.layout.mirror_close.h;
        let c = view.to_world(self.size.0 / 2.0, (top + self.size.1) / 2.0);
        [c[0] - w / 2.0, c[1] - h / 2.0]
    }

    fn pad_read_clipboard(&mut self, want: Want) {
        if self.pad.loading {
            return;
        }
        self.pad.loading = true;
        self.pad_sync();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::PadClip(clip::get(want)));
        });
    }

    /// "From clipboard" of the text or picture popup.
    pub(super) fn pad_from_clipboard(&mut self) {
        let want = if self.pad.tool == Tool::Text {
            Want::Text
        } else {
            Want::Image
        };
        self.pad_read_clipboard(want);
    }

    pub(in crate::app) fn pad_clip(&mut self, res: Result<Clip, String>) {
        self.pad.loading = false;
        match res {
            Err(e) => self.pad_error(e),
            Ok(Clip::Text(t)) => {
                if let Some(ed) = &mut self.pad.editing {
                    ed.ed.insert(&t);
                    self.pad_render();
                } else {
                    self.pad_insert_text(t);
                }
            }
            Ok(Clip::Image(bytes)) => self.pad_store_picture(Ok(bytes)),
        }
        self.pad_sync();
    }

    /// A new text box with `t` in the middle of the screen.
    pub(super) fn pad_insert_text(&mut self, t: String) {
        self.pad_end_edit();
        let (size, color) = self.pad_text_style();
        let e = Element::text([0.0, 0.0], t, size, color);
        let b = e.bounds();
        let mut e = e;
        let at = self.pad_center(b.w(), b.h());
        e.translate(at);
        if let Some(p) = &mut self.pad.pad {
            p.add(e);
        }
        self.pad.popup = None;
        self.pad_changed();
    }

    /// Copies a picture next to the note in the background (`Msg::PadPicture`).
    fn pad_store_picture(&mut self, bytes: Result<Vec<u8>, String>) {
        self.pad.loading = true;
        self.pad_sync();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Msg::PadPicture(bytes.and_then(|b| images::store(&b))));
        });
    }

    /// Inserts a picture (from the clipboard, a file, or another view such as a still of
    /// a stream) as if it came from the clipboard.
    #[allow(dead_code)]
    pub(crate) fn pad_insert_picture_bytes(&mut self, bytes: Vec<u8>) {
        self.pad_store_picture(Ok(bytes));
    }

    /// A picture is stored: it goes in the middle, at most most of the screen large, and is
    /// selected so that it can be moved, scaled or traced right away.
    pub(in crate::app) fn pad_picture(&mut self, res: Result<Stored, String>) {
        self.pad.loading = false;
        let st = match res {
            Ok(st) => st,
            Err(e) => {
                self.pad_error(e);
                self.pad_sync();
                return;
            }
        };
        self.pad_end_edit();
        let view = self.pad.view();
        let top = self.layout.mirror_close.y + self.layout.mirror_close.h;
        let (mw, mh) = (
            self.size.0 * 0.8 / view.scale,
            (self.size.1 - top) * 0.8 / view.scale,
        );
        let (w, h) = (st.size[0] / view.scale, st.size[1] / view.scale);
        let fit = (mw / w.max(1.0)).min(mh / h.max(1.0)).min(1.0);
        let (w, h) = (w * fit, h * fit);
        let at = self.pad_center(w, h);
        if let Some(p) = &mut self.pad.pad {
            p.add(Element::Image {
                at,
                w,
                h,
                file: st.file,
                background: false,
                crop: None,
            });
            self.pad.selection = vec![p.doc.elements.len() - 1];
        }
        self.pad.tool = Tool::Lasso;
        self.pad.popup = Some(Popup::Selection);
        self.pad_changed();
    }

    // ---------- Vectorize ----------

    /// The selected element if it is exactly one picture: (index, file).
    pub(super) fn pad_selected_image(&self) -> Option<(usize, String)> {
        let [i] = self.pad.selection[..] else {
            return None;
        };
        match self.pad.pad.as_ref()?.doc.elements.get(i)? {
            Element::Image { file, .. } => Some((i, file.clone())),
            _ => None,
        }
    }

    pub(super) fn pad_vectorize(&mut self) {
        let Some((_, file)) = self.pad_selected_image() else {
            return;
        };
        if self.pad.vectorizing {
            return;
        }
        self.pad.vectorizing = true;
        self.pad_sync();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = images::bytes(&file)
                .ok_or_else(|| "The picture is missing.".to_string())
                .and_then(|b| images::decode(&b))
                .and_then(|img| vector::trace(&img));
            let _ = tx.send(Msg::PadVectorized { file, res });
        });
    }

    /// Tracing is done: the picture is replaced by its shapes (one step, undo brings the
    /// picture back).
    pub(in crate::app) fn pad_vectorized(
        &mut self,
        file: String,
        res: Result<([f32; 2], Vec<VShape>), String>,
    ) {
        self.pad.vectorizing = false;
        let (src, shapes) = match res {
            Ok(r) if !r.1.is_empty() => r,
            Ok(_) => {
                self.pad_toast("Tracing found no shapes in the picture.".into());
                self.pad_sync();
                return;
            }
            Err(e) => {
                self.pad_error(e);
                self.pad_sync();
                return;
            }
        };
        let Some(p) = &mut self.pad.pad else {
            return;
        };
        let is =
            |i: &usize| matches!(&p.doc.elements[*i], Element::Image { file: f, .. } if *f == file);
        // The selected copy of that picture, else the topmost one.
        let Some(i) = self
            .pad
            .selection
            .iter()
            .copied()
            .find(|i| *i < p.doc.elements.len() && is(i))
            .or_else(|| (0..p.doc.elements.len()).rev().find(is))
        else {
            return;
        };
        let Element::Image { at, w, h, .. } = p.doc.elements[i].clone() else {
            return;
        };
        let n = shapes.len();
        p.replace(vec![(
            i,
            vec![Element::Vector {
                at,
                w,
                h,
                src,
                shapes,
                paths: Default::default(),
            }],
        )]);
        self.pad.selection = vec![i];
        self.pad_toast(format!(
            "Traced into {n} shapes. ↶ brings the picture back."
        ));
        self.pad_changed();
    }

    // ---------- File picker ----------

    pub(super) fn pad_open_picker(&mut self, pick: Pick) {
        self.pad_end_edit();
        let entries = files::list(&self.cfg.scratchpad.pick_dirs, pick);
        let gen = self.pad.picker_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let snippets = entries
            .iter()
            .map(|e| match pick {
                Pick::Text => files::snippet(&e.path),
                Pick::Image => String::new(),
            })
            .collect();
        if pick == Pick::Image {
            // Previews in the background, newest first; stops when the picker closes.
            let paths: Vec<_> = entries.iter().map(|e| e.path.clone()).collect();
            let tx = self.tx.clone();
            let current = self.pad.picker_gen.clone();
            std::thread::spawn(move || {
                for (index, path) in paths.into_iter().enumerate() {
                    if current.load(Ordering::SeqCst) != gen {
                        return;
                    }
                    let Some(pix) = std::fs::read(&path)
                        .ok()
                        .and_then(|b| images::decode(&b).ok())
                        .and_then(|img| images::pixmap(&img, THUMB_SIDE))
                    else {
                        continue;
                    };
                    let (w, h) = (pix.width(), pix.height());
                    let msg = Msg::PadThumb {
                        gen,
                        index,
                        rgba: pix.take(),
                        w,
                        h,
                    };
                    if tx.send(msg).is_err() {
                        return;
                    }
                }
            });
        }
        self.pad.picker = Some(Picker {
            thumbs: vec![None; entries.len()],
            snippets,
            entries,
            area: Rect::default(),
            tiles: Vec::new(),
            scroll: 0.0,
            drag: None,
            pressed: None,
            gen,
        });
        self.pad.popup = Some(Popup::Files(pick));
        self.pad_layout();
    }

    /// Closes the picker (and stops its previews).
    pub(super) fn pad_close_picker(&mut self) {
        if self.pad.picker.take().is_some() {
            self.pad.picker_gen.fetch_add(1, Ordering::SeqCst);
        }
        if matches!(self.pad.popup, Some(Popup::Files(_))) {
            self.pad.popup = None;
        }
    }

    /// The picker fills the screen below the toolbar: a title and Cancel at the top, the
    /// tiles below.
    pub(super) fn pad_picker_layout(&mut self, s: f32, gap: f32) {
        let pad = self.cfg.theme.padding.max(0.0);
        let close = self.layout.mirror_close;
        let top = close.y + close.h + gap;
        let panel = Rect {
            x: pad,
            y: top,
            w: (self.size.0 - 2.0 * pad).max(1.0),
            h: (self.size.1 - top - pad).max(1.0),
        };
        let inner = gap * 1.5;
        let cancel_w = s * 3.0;
        self.pad.popup_rect = panel;
        self.pad.items = vec![
            (
                Item::Label,
                Rect {
                    x: panel.x + inner,
                    y: panel.y + inner,
                    w: (panel.w - 3.0 * inner - cancel_w).max(1.0),
                    h: s,
                },
            ),
            (
                Item::Cancel,
                Rect {
                    x: panel.x + panel.w - inner - cancel_w,
                    y: panel.y + inner,
                    w: cancel_w,
                    h: s,
                },
            ),
        ];
        let area = Rect {
            x: panel.x + inner,
            y: panel.y + inner + s + gap,
            w: (panel.w - 2.0 * inner).max(1.0),
            h: (panel.h - 2.0 * inner - s - gap).max(1.0),
        };
        let Some(p) = &mut self.pad.picker else {
            return;
        };
        let tw = (s * TILE).min(area.w);
        let th = tw * 0.95;
        let cols = (((area.w + gap) / (tw + gap)).floor() as usize).max(1);
        // Spread the leftover width over the gaps.
        let gx = if cols > 1 {
            (area.w - cols as f32 * tw) / (cols as f32 - 1.0)
        } else {
            0.0
        };
        p.area = area;
        p.tiles = (0..p.entries.len())
            .map(|i| Rect {
                x: (i % cols) as f32 * (tw + gx),
                y: (i / cols) as f32 * (th + gap),
                w: tw,
                h: th,
            })
            .collect();
        let content = p.tiles.last().map_or(0.0, |t| t.y + t.h);
        p.scroll = p.scroll.clamp(0.0, (content - area.h).max(0.0));
    }

    /// The tile under (x, y).
    fn pad_tile_at(&self, x: f32, y: f32) -> Option<usize> {
        let p = self.pad.picker.as_ref()?;
        if !p.area.contains(x, y) {
            return None;
        }
        let (lx, ly) = (x - p.area.x, y - p.area.y + p.scroll);
        p.tiles.iter().position(|t| t.contains(lx, ly))
    }

    /// Writes the visible tiles into the Slint model.
    pub(super) fn pad_sync_files(&self) {
        let v = &self.pad;
        let Some(p) = &v.picker else {
            v.files_model.set_vec(Vec::new());
            self.set("pad-pick-on", Value::Bool(false));
            return;
        };
        let a = p.area;
        let rows: Vec<Value> = p
            .tiles
            .iter()
            .enumerate()
            .filter(|(_, t)| t.y + t.h >= p.scroll && t.y <= p.scroll + a.h)
            .map(|(i, t)| {
                let e = &p.entries[i];
                let thumb = p.thumbs[i].clone();
                Value::Struct(Struct::from_iter([
                    ("x".to_string(), num(t.x)),
                    ("y".into(), num(t.y - p.scroll)),
                    ("w".into(), num(t.w)),
                    ("h".into(), num(t.h)),
                    ("name".into(), Value::String(e.name.as_str().into())),
                    ("folder".into(), Value::String(e.folder.as_str().into())),
                    ("has-image".into(), Value::Bool(thumb.is_some())),
                    ("image".into(), Value::Image(thumb.unwrap_or_default())),
                    (
                        "snippet".into(),
                        Value::String(p.snippets[i].as_str().into()),
                    ),
                    ("pressed".into(), Value::Bool(p.pressed == Some(i))),
                ]))
            })
            .collect();
        v.files_model.set_vec(rows);
        self.set("pad-pick-on", Value::Bool(true));
        for (name, x) in [
            ("pad-pick-x", a.x),
            ("pad-pick-y", a.y),
            ("pad-pick-w", a.w),
            ("pad-pick-h", a.h),
        ] {
            self.set(name, num(x));
        }
    }

    pub(in crate::app) fn pad_thumb(
        &mut self,
        gen: u64,
        index: usize,
        rgba: Vec<u8>,
        w: u32,
        h: u32,
    ) {
        let Some(p) = &mut self.pad.picker else {
            return;
        };
        if p.gen != gen || index >= p.thumbs.len() || rgba.len() != (w * h * 4) as usize {
            return;
        }
        let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&rgba, w, h);
        // Premultiplied pixels: Slint wants them so for this constructor.
        p.thumbs[index] = Some(Image::from_rgba8_premultiplied(buf));
        self.pad_sync_files();
    }

    pub(super) fn pad_pick_down(&mut self, slot: u32, x: f32, y: f32) {
        let tile = self.pad_tile_at(x, y);
        let Some(p) = &mut self.pad.picker else {
            return;
        };
        if p.drag.is_some() {
            return;
        }
        p.drag = Some((slot, y, p.scroll, false));
        p.pressed = tile;
        self.pad_sync_files();
    }

    pub(super) fn pad_pick_move(&mut self, slot: u32, y: f32) {
        let Some(p) = &mut self.pad.picker else {
            return;
        };
        let Some((s, y0, scroll0, moved)) = &mut p.drag else {
            return;
        };
        if *s != slot {
            return;
        }
        if (y - *y0).abs() > TAP {
            *moved = true;
            p.pressed = None;
        }
        if *moved {
            let content = p.tiles.last().map_or(0.0, |t| t.y + t.h);
            p.scroll = (*scroll0 - (y - *y0)).clamp(0.0, (content - p.area.h).max(0.0));
        }
        self.pad_sync_files();
    }

    pub(super) fn pad_pick_up(&mut self, slot: u32, x: f32, y: f32) {
        let tile = self.pad_tile_at(x, y);
        let Some(p) = &mut self.pad.picker else {
            return;
        };
        let Some((s, _, _, moved)) = p.drag else {
            return;
        };
        if s != slot {
            return;
        }
        p.drag = None;
        let chosen = (!moved && tile.is_some() && tile == p.pressed)
            .then(|| tile.and_then(|i| p.entries.get(i).map(|e| e.path.clone())))
            .flatten();
        p.pressed = None;
        let pick = match self.pad.popup {
            Some(Popup::Files(pick)) => pick,
            _ => Pick::Image,
        };
        let Some(path) = chosen else {
            self.pad_sync_files();
            return;
        };
        self.pad_close_picker();
        self.pad_layout();
        let tx = self.tx.clone();
        match pick {
            Pick::Image => {
                self.pad_store_picture(
                    std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display())),
                );
            }
            Pick::Text => {
                std::thread::spawn(move || {
                    let _ = tx.send(Msg::PadClip(files::read_text(&path).map(Clip::Text)));
                });
            }
        }
    }
}
