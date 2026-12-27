//! The layout editor in the panel (✎ in the header): drag widgets to move them, the
//! handle in a tile's corner to resize it, × to delete it, the handle at the panel's
//! inner edge to change its size, ▦ for the grid, + Widget or a tap on an empty cell for a
//! new widget, a tap on a widget for its properties (`editor_sheet.rs`). A new widget is a
//! draft until "Add" in its properties. Nothing is written before "Done";
//! "Cancel" (or closing the overlay) throws the changes away. The rules live in
//! `crate::editor`, saving in `config::save_layout`.

use super::view::num;
use super::{Overlay, Target, CONFIG_WARNING};
use crate::config::Config;
use crate::editor::{Drop, Editor, Place, State};
use crate::layout::Rect;
use layer_shika::slint::{ModelRc, VecModel};
use layer_shika::slint_interpreter::{Struct, Value};
use touchveil_common::Side;

/// Id of the editor's warning (could not open or save).
const EDIT_WARNING: &str = "editor";
/// A finger that moves less than this is a tap.
const TAP: f32 = 12.0;

/// Buttons of the editor: its toolbar in the header and the grid popup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Button {
    Cancel,
    Undo,
    Grid,
    Add,
    Done,
    ColsLess,
    ColsMore,
    RowsLess,
    RowsMore,
}

/// What a finger touched in the editor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum EditHit {
    Button(Button),
    /// × of a widget.
    Delete(usize),
    /// Size handle of a widget.
    Resize(usize),
    /// A widget's tile: dragging moves it.
    Widget(usize),
    /// The handle at the panel's inner edge.
    PanelSize,
    /// An empty cell: a tap adds a widget there.
    Cell(u32, u32),
    /// The sheet (new widget, properties).
    Sheet,
    /// Next to the panel and the open sheet: a tap closes the sheet.
    SheetOutside,
    /// Anything else (absorbs the touch).
    Nothing,
}

#[derive(Clone, Copy, Debug)]
enum Drag {
    Move {
        i: usize,
        start: (f32, f32),
        cur: (f32, f32),
    },
    Resize {
        i: usize,
        start: (f32, f32),
        cur: (f32, f32),
    },
    Size {
        from: f32,
    },
}

pub(super) struct EditView {
    ed: Editor,
    /// The config file as it read when the editor opened.
    base: String,
    /// The config before editing, to go back to.
    orig: Config,
    drag: Option<Drag>,
    /// The grid popup is open.
    grid_menu: bool,
    /// The button under the pressing finger.
    pressed: Option<Button>,
    /// "Cancel" was tapped once with changes: the next tap throws them away.
    cancel_armed: bool,
    /// A widget's × is pressed.
    deleting: Option<usize>,
    /// The widgets' tables as the file has them.
    pub(super) tables: Vec<toml::Table>,
    /// Where the editor started (for saving).
    start: State,
    /// Why a changed or new widget cannot be used (same order as the widgets).
    pub(super) errors: Vec<Option<String>>,
    /// The sheet next to the grid, if open.
    pub(super) sheet: Option<super::editor_sheet::Sheet>,
    /// The new widget that is not confirmed yet; its properties are open.
    pub(super) draft: Option<Draft>,
}

/// A new widget before "Add". It lies in the grid like the others, so that it can be seen,
/// moved and resized; everything done to it is taken back or becomes one undo step.
#[derive(Clone, Copy, Debug)]
pub(super) struct Draft {
    pub(super) i: usize,
    /// Undo steps before it.
    pub(super) steps: usize,
    /// The cell it was wanted at, and where it went first.
    pub(super) cell: Option<(u32, u32)>,
    pub(super) first: Place,
    /// Its size where there is room.
    pub(super) size: (u32, u32),
}

impl EditView {
    pub(super) fn ed(&self) -> &Editor {
        &self.ed
    }

    pub(super) fn ed_mut(&mut self) -> &mut Editor {
        &mut self.ed
    }

    /// The table of widget `i` as edited so far.
    pub(super) fn table(&self, i: usize) -> Option<toml::Table> {
        match self.ed.state().data.get(i)? {
            Some(t) => Some(t.clone()),
            None => self.tables.get(i).cloned(),
        }
    }
}

impl EditView {
    /// Where widget `i` goes if the drag ends now.
    fn target(&self, i: usize, l: &crate::layout::Layout) -> Option<Place> {
        let own = self.ed.state().places.get(i).copied().flatten()?;
        let stride = (l.cell.0 + l.gap, l.cell.1 + l.gap);
        match self.drag? {
            Drag::Move { start, cur, .. } => {
                // The cell under the middle of the tile's first cell.
                let r = l.place(own.col, own.row, 1, 1);
                let x = r.x + r.w / 2.0 + cur.0 - start.0 - l.area.x;
                let y = r.y + r.h / 2.0 + cur.1 - start.1 - l.area.y;
                let (col, row) = self.ed.cell_at(x, y, stride);
                Some(Place { col, row, ..own })
            }
            Drag::Resize { start, cur, .. } => {
                // The cell under the tile's last cell, moved by the finger.
                let r = l.place(own.col + own.w - 1, own.row + own.h - 1, 1, 1);
                let x = r.x + r.w / 2.0 + cur.0 - start.0 - l.area.x;
                let y = r.y + r.h / 2.0 + cur.1 - start.1 - l.area.y;
                let (c, r) = self.ed.cell_at(x, y, stride);
                Some(Place {
                    w: c.saturating_sub(own.col) + 1,
                    h: r.saturating_sub(own.row) + 1,
                    ..own
                })
            }
            Drag::Size { .. } => None,
        }
    }
}

/// A plain tile that does nothing, for a new widget that is not complete yet.
fn placeholder(label: &str) -> crate::config::Widget {
    crate::config::Widget {
        kind: crate::config::Kind::Button {
            send: None,
            exec: String::new(),
            close: Some(false),
        },
        label: label.to_string(),
        col: 1,
        row: 1,
        w: 1,
        h: 1,
        accent: None,
        timeout_ms: None,
        confirm: false,
        indicator: true,
        icon: None,
        icon_color: None,
        font_size: None,
    }
}

impl Overlay {
    pub(super) fn editing(&self) -> bool {
        self.edit.is_some()
    }

    /// Opens the editor (✎ or the tray).
    pub(super) fn edit_start(&mut self) {
        if self.edit.is_some() {
            return;
        }
        self.reload();
        let Some(path) = self.watched.path.clone() else {
            self.warn(EDIT_WARNING, "No config file to save the layout into.");
            return;
        };
        let base = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) => {
                self.warn(EDIT_WARNING, &format!("{}: {e}", path.display()));
                return;
            }
        };
        // Only a config that reads well (and is the one shown) can be edited.
        let tables: Vec<toml::Table> = toml::from_str::<toml::Table>(&base)
            .ok()
            .and_then(|t| t.get("widget").and_then(|w| w.as_array()).cloned())
            .unwrap_or_default()
            .into_iter()
            .filter_map(|v| v.as_table().cloned())
            .collect();
        match Config::parse(&base) {
            Ok(c) if c.widget.len() == self.cfg.widget.len() && tables.len() == c.widget.len() => {}
            _ => {
                self.warn(
                    EDIT_WARNING,
                    "Fix the error in the config first, then edit the layout.",
                );
                return;
            }
        }
        if !crate::config::layout_editable(&base) {
            self.warn(
                EDIT_WARNING,
                "Write the widgets as [[widget]] tables to edit the layout here.",
            );
            return;
        }
        self.unwarn(EDIT_WARNING);
        self.release_all();
        self.disarm_all();
        let c = &self.cfg;
        let state = State {
            places: c
                .widget
                .iter()
                .map(|w| {
                    Some(Place {
                        col: w.col,
                        row: w.row,
                        w: w.w,
                        h: w.h,
                    })
                })
                .collect(),
            data: vec![None; c.widget.len()],
            columns: c.grid.columns,
            rows: c.grid.rows,
            size: c.overlay.size,
        };
        self.edit = Some(EditView {
            errors: vec![None; state.places.len()],
            tables,
            start: state.clone(),
            sheet: None,
            draft: None,
            ed: Editor::new(state),
            base,
            orig: self.cfg.clone(),
            drag: None,
            grid_menu: false,
            pressed: None,
            cancel_armed: false,
            deleting: None,
        });
        self.set("edit-on", Value::Bool(true));
        self.edit_apply();
    }

    /// "Done": saves, unless a changed or new widget is not complete; then its
    /// properties open with what is missing.
    fn edit_done(&mut self) {
        self.sheet_commit();
        let bad = self.edit.as_ref().and_then(|ev| {
            let s = ev.ed.state();
            (0..s.places.len())
                .find(|&i| s.places[i].is_some() && ev.errors.get(i).is_some_and(Option::is_some))
        });
        match bad {
            Some(i) => self.sheet_open_form(i),
            None => {
                self.edit_end(true);
                self.edit_left();
            }
        }
    }

    /// The editor was left by its own buttons: a touch app that wanted to be shown
    /// meanwhile asks now.
    fn edit_left(&mut self) {
        if !self.editing() {
            self.tapp_next();
        }
    }

    /// Writes the changes into the config file. Returns whether there were any.
    fn edit_save(&self) -> Result<bool, String> {
        let (Some(ev), Some(path)) = (&self.edit, &self.watched.path) else {
            return Ok(false);
        };
        if !ev.ed.changed() {
            return Ok(false);
        }
        crate::config::save_layout(path, &ev.base, &ev.start, ev.ed.state()).map(|()| true)
    }

    /// Leaves the editor; `save`: write the changes first ("Done"). If that fails, the
    /// editor stays open with them.
    pub(super) fn edit_end(&mut self, save: bool) {
        self.sheet_commit();
        let saved = match if save { self.edit_save() } else { Ok(false) } {
            Ok(saved) => saved,
            Err(e) => {
                eprintln!("Saving the layout: {e}");
                self.warn(
                    EDIT_WARNING,
                    &format!("Layout not saved: {e}\nCancel leaves the editor without saving."),
                );
                self.edit_render();
                return;
            }
        };
        self.pad_keyboard(false);
        let Some(ev) = self.edit.take() else {
            return;
        };
        self.unwarn(super::tray::TRAY_WARNING);
        self.set("edit-on", Value::Bool(false));
        self.set("edit-ghost-on", Value::Bool(false));
        self.set("edit-size-on", Value::Bool(false));
        self.set("edit-sheet-on", Value::Bool(false));
        let state = ev.ed.state();
        let widgets_changed =
            state.places.len() != ev.start.places.len() || state.data.iter().any(Option::is_some);
        // First back to the config from before editing. Reloading alone is not enough: it
        // does nothing when saving left the file as it was (a new widget deleted again),
        // and the widgets' states would no longer match the config.
        if widgets_changed {
            // Widgets came or changed: start them over from the old config.
            self.apply_config(ev.orig);
        } else {
            // Keep the widgets' states.
            self.cfg = ev.orig;
            self.size = (0.0, 0.0);
            self.relayout();
        }
        self.unwarn(EDIT_WARNING);
        if saved {
            self.unwarn(CONFIG_WARNING);
            self.reload();
        }
        if self.open {
            for i in 0..self.states.len() {
                self.read(i);
            }
        }
    }

    /// Puts the editor's state into the config shown and draws it.
    pub(super) fn edit_apply(&mut self) {
        let Some(ev) = &mut self.edit else {
            return;
        };
        let s = ev.ed.state().clone();
        let n = s.places.len();
        ev.errors.resize(n, None);
        let mut widgets = Vec::with_capacity(n);
        for i in 0..n {
            let shown = self.cfg.widget.get(i).cloned();
            let place = s.places[i].unwrap_or_else(|| {
                shown.as_ref().map_or(
                    Place {
                        col: 1,
                        row: 1,
                        w: 1,
                        h: 1,
                    },
                    |w| Place {
                        col: w.col,
                        row: w.row,
                        w: w.w,
                        h: w.h,
                    },
                )
            });
            let mut w = match &s.data[i] {
                None => {
                    ev.errors[i] = None;
                    ev.orig.widget.get(i).cloned()
                }
                Some(t) => match crate::widget_form::check(t, place, &ev.orig) {
                    Ok(w) => {
                        ev.errors[i] = None;
                        Some(w)
                    }
                    Err(e) => {
                        ev.errors[i] = Some(e);
                        // Keep showing what was there, or a blank tile with its label.
                        shown.clone().or_else(|| {
                            let label = t.get("label").and_then(|v| v.as_str()).unwrap_or("?");
                            Some(placeholder(label))
                        })
                    }
                },
            }
            .unwrap_or_else(|| placeholder("?"));
            (w.col, w.row, w.w, w.h) = (place.col, place.row, place.w, place.h);
            widgets.push(w);
        }
        // Widgets that are new or of another kind start with a fresh state.
        let fresh: Vec<usize> = (0..n)
            .filter(|&i| {
                self.cfg
                    .widget
                    .get(i)
                    .is_none_or(|old| old.kind != widgets[i].kind || old.label != widgets[i].label)
            })
            .collect();
        self.cfg.widget = widgets;
        self.cfg.grid.columns = s.columns;
        self.cfg.grid.rows = s.rows;
        self.cfg.overlay.size = s.size;
        self.states.truncate(n);
        while self.states.len() < n {
            self.states.push(super::WState::default());
        }
        for &i in &fresh {
            self.states[i] = self.new_state(i);
        }
        self.graphs_config();
        // Force a new layout even though the window kept its size.
        self.size = (0.0, 0.0);
        self.relayout();
        if self.open {
            for i in fresh {
                self.read(i);
            }
        }
    }

    /// Widget `i` was changed or added in the editor and is not complete.
    pub(super) fn edit_invalid(&self, i: usize) -> bool {
        self.edit
            .as_ref()
            .is_some_and(|ev| ev.errors.get(i).is_some_and(Option::is_some))
    }

    /// Widget `i` is deleted in the editor (not drawn, not hit).
    pub(super) fn edit_hidden(&self, i: usize) -> bool {
        self.edit
            .as_ref()
            .is_some_and(|ev| ev.ed.state().places.get(i).is_some_and(|p| p.is_none()))
    }

    /// Widget `i` can be moved, resized and deleted: any while editing, only the draft
    /// while there is one.
    pub(super) fn edit_movable(&self, i: usize) -> bool {
        self.edit
            .as_ref()
            .is_some_and(|ev| ev.draft.is_none_or(|d| d.i == i))
    }

    /// The toolbar button does something now. A new widget is confirmed or discarded first.
    fn edit_enabled(ev: &EditView, b: Button) -> bool {
        match b {
            Button::Cancel => true,
            Button::Undo => ev.ed.can_undo(),
            _ => ev.draft.is_none(),
        }
    }

    /// Where widget `i` is drawn while it is dragged (panel coordinates).
    pub(super) fn edit_rect(&self, i: usize, r: Rect) -> (Rect, bool) {
        let Some(ev) = &self.edit else {
            return (r, false);
        };
        match ev.drag {
            Some(Drag::Move { i: d, start, cur }) if d == i => (
                Rect {
                    x: r.x + cur.0 - start.0,
                    y: r.y + cur.1 - start.1,
                    ..r
                },
                true,
            ),
            Some(Drag::Resize { i: d, start, cur }) if d == i => {
                let min = self.layout.cell;
                (
                    Rect {
                        w: (r.w + cur.0 - start.0).max(min.0 * 0.6),
                        h: (r.h + cur.1 - start.1).max(min.1 * 0.6),
                        ..r
                    },
                    true,
                )
            }
            _ => (r, false),
        }
    }

    // ---------- Geometry (panel coordinates unless said otherwise) ----------

    /// The toolbar buttons in the header: Cancel on the left, Done on the right.
    fn edit_bar(&self) -> [(Button, Rect); 5] {
        let l = &self.layout;
        let pad = self.cfg.theme.padding.max(0.0);
        let h = l.header_h;
        let gap = l.gap;
        let room = (l.panel.w - 2.0 * pad - 4.0 * gap).max(0.0);
        // Widths in header heights: Cancel, undo, grid, + Widget, Done.
        let want = [2.0, 1.0, 1.9, 2.3, 1.8];
        let k = (room / (want.iter().sum::<f32>() * h)).min(1.0);
        let w = want.map(|f| f * h * k);
        let mut x = pad;
        let mut at = |i: usize| {
            let r = Rect {
                x,
                y: pad,
                w: w[i],
                h,
            };
            x += w[i] + gap;
            r
        };
        let cancel = at(0);
        let undo = at(1);
        let grid = at(2);
        let add = at(3);
        let done = Rect {
            x: l.panel.w - pad - w[4],
            y: pad,
            w: w[4],
            h,
        };
        [
            (Button::Cancel, cancel),
            (Button::Undo, undo),
            (Button::Grid, grid),
            (Button::Add, add),
            (Button::Done, done),
        ]
    }

    /// The grid popup below ▦: its frame and its − / + buttons.
    fn edit_menu(&self) -> (Rect, [(Button, Rect); 4], [Rect; 2]) {
        let l = &self.layout;
        let grid = self.edit_bar()[2].1;
        let h = l.header_h;
        let gap = l.gap;
        let w = (h * 6.5).min(l.panel.w - 2.0 * gap);
        let frame = Rect {
            x: grid.x.min(l.panel.w - gap - w).max(gap),
            y: grid.y + grid.h + gap,
            w,
            h: 2.0 * h + 3.0 * gap,
        };
        let row = |k: f32| frame.y + gap + k * (h + gap);
        let less = |k: f32| Rect {
            x: frame.x + frame.w - gap - 3.0 * h,
            y: row(k),
            w: h,
            h,
        };
        let more = |k: f32| Rect {
            x: frame.x + frame.w - gap - h,
            ..less(k)
        };
        let label = |k: f32| Rect {
            x: frame.x + gap,
            y: row(k),
            w: frame.w - 4.0 * h - gap,
            h,
        };
        (
            frame,
            [
                (Button::ColsLess, less(0.0)),
                (Button::ColsMore, more(0.0)),
                (Button::RowsLess, less(1.0)),
                (Button::RowsMore, more(1.0)),
            ],
            [label(0.0), label(1.0)],
        )
    }

    /// The handle at the panel's inner edge, in window coordinates: what is drawn and
    /// where a finger catches it.
    fn edit_handle(&self) -> (Rect, Rect) {
        let p = self.layout.panel;
        let (thick, long) = (12.0, (p.h.max(p.w) * 0.25).clamp(80.0, 180.0));
        let grab = 44.0;
        let pad = self.cfg.theme.padding.max(0.0);
        match self.layout.side {
            Side::Right | Side::Left => {
                let x = if self.layout.side == Side::Right {
                    p.x
                } else {
                    p.x + p.w
                };
                let long = long.min(p.h * 0.5);
                let r = Rect {
                    x: x - thick / 2.0,
                    y: p.y + (p.h - long) / 2.0,
                    w: thick,
                    h: long,
                };
                // Mostly outside the panel, so that the tiles' corners stay free.
                let out = grab;
                let inside = pad.min(grab);
                let hit = Rect {
                    x: if self.layout.side == Side::Right {
                        x - out
                    } else {
                        x - inside
                    },
                    y: r.y - grab / 2.0,
                    w: out + inside,
                    h: r.h + grab,
                };
                (r, hit)
            }
            Side::Top | Side::Bottom => {
                let y = if self.layout.side == Side::Bottom {
                    p.y
                } else {
                    p.y + p.h
                };
                let long = long.min(p.w * 0.5);
                let r = Rect {
                    x: p.x + (p.w - long) / 2.0,
                    y: y - thick / 2.0,
                    w: long,
                    h: thick,
                };
                let (out, inside) = (grab, pad.min(grab));
                let hit = Rect {
                    x: r.x - grab / 2.0,
                    y: if self.layout.side == Side::Bottom {
                        y - out
                    } else {
                        y - inside
                    },
                    w: r.w + grab,
                    h: out + inside,
                };
                (r, hit)
            }
        }
    }

    /// Panel size for a finger at `x`, `y` (window coordinates) on the handle.
    fn edit_size_at(&self, x: f32, y: f32) -> f32 {
        let (w, h) = self.size;
        match self.layout.side {
            Side::Right => (w - x) / w.max(1.0),
            Side::Left => x / w.max(1.0),
            Side::Top => y / h.max(1.0),
            Side::Bottom => (h - y) / h.max(1.0),
        }
    }

    /// Hit areas of a tile's × (top left) and size handle (bottom right).
    fn edit_corners(&self, r: Rect) -> (Rect, Rect) {
        let s = self.edit_knob();
        let grab = s.max(44.0);
        let del = Rect {
            x: r.x + 6.0 + s / 2.0 - grab / 2.0,
            y: r.y + 6.0 + s / 2.0 - grab / 2.0,
            w: grab,
            h: grab,
        };
        let size = Rect {
            x: r.x + r.w - 6.0 - s / 2.0 - grab / 2.0,
            y: r.y + r.h - 6.0 - s / 2.0 - grab / 2.0,
            w: grab,
            h: grab,
        };
        (del, size)
    }

    /// Size of the × and the size handle drawn in the tiles' corners.
    fn edit_knob(&self) -> f32 {
        (self.cfg.theme.font_size * 1.3).clamp(24.0, 40.0)
    }

    // ---------- Touch ----------

    pub(super) fn edit_target(&self, x: f32, y: f32) -> Target {
        let Some(ev) = &self.edit else {
            return Target::None;
        };
        if ev.drag.is_some() {
            return Target::Editor(EditHit::Nothing);
        }
        let (px, py) = self.layout.to_panel(x, y);
        if ev.grid_menu {
            let (frame, buttons, _) = self.edit_menu();
            if let Some((b, _)) = buttons.iter().find(|(_, r)| r.contains(px, py)) {
                return Target::Editor(EditHit::Button(*b));
            }
            if frame.contains(px, py) {
                return Target::Editor(EditHit::Nothing);
            }
        }
        if let Some((b, _)) = self.edit_bar().iter().find(|(_, r)| r.contains(px, py)) {
            return Target::Editor(EditHit::Button(*b));
        }
        if ev.sheet.is_some() {
            if self.sheet_rect().contains(px, py) {
                return Target::Editor(EditHit::Sheet);
            }
            if !self.layout.panel.contains(x, y) {
                return Target::Editor(EditHit::SheetOutside);
            }
        }
        let shown = |i: &usize| !self.edit_hidden(*i);
        let movable = |i: &usize| shown(i) && self.edit_movable(*i);
        let n = self.layout.widgets.len();
        // Corners first: they reach a little beyond the tile.
        for i in (0..n).rev().filter(movable) {
            let (del, size) = self.edit_corners(self.layout.widgets[i]);
            if del.contains(px, py) {
                return Target::Editor(EditHit::Delete(i));
            }
            if size.contains(px, py) {
                return Target::Editor(EditHit::Resize(i));
            }
        }
        // The sheet lies where the handle would be dragged to.
        if ev.sheet.is_none() && self.edit_handle().1.contains(x, y) {
            return Target::Editor(EditHit::PanelSize);
        }
        match (0..n)
            .rev()
            .filter(shown)
            .find(|&i| self.layout.widgets[i].contains(px, py))
        {
            Some(i) if !self.edit_movable(i) => Target::Editor(EditHit::Nothing),
            Some(i) => Target::Editor(EditHit::Widget(i)),
            None => {
                // An empty cell of the grid.
                let l = &self.layout;
                let stride = (l.cell.0 + l.gap, l.cell.1 + l.gap);
                let (c, r) = ev.ed.cell_at(px - l.area.x, py - l.area.y, stride);
                let cell = l.place(c, r, 1, 1);
                if cell.contains(px, py) && ev.ed.is_free(c, r) {
                    Target::Editor(EditHit::Cell(c, r))
                } else {
                    Target::Editor(EditHit::Nothing)
                }
            }
        }
    }

    pub(super) fn edit_down(&mut self, hit: EditHit, x: f32, y: f32) {
        let size = self.cfg.overlay.size;
        if !matches!(hit, EditHit::Sheet | EditHit::Button(_) | EditHit::Nothing) {
            // Typing ends with a touch of the grid.
            self.sheet_commit();
        }
        let Some(ev) = &mut self.edit else {
            return;
        };
        // Touching anything but the popup closes it; anything but Cancel disarms it.
        let in_menu = matches!(
            hit,
            EditHit::Button(
                Button::Grid
                    | Button::ColsLess
                    | Button::ColsMore
                    | Button::RowsLess
                    | Button::RowsMore
            )
        );
        if !in_menu && hit != EditHit::Nothing {
            ev.grid_menu = false;
        }
        if hit != EditHit::Button(Button::Cancel) {
            ev.cancel_armed = false;
        }
        let at = self.layout.to_panel(x, y);
        match hit {
            EditHit::Button(b) => ev.pressed = Some(b),
            EditHit::Delete(i) => ev.deleting = Some(i),
            EditHit::Widget(i) => {
                ev.drag = Some(Drag::Move {
                    i,
                    start: at,
                    cur: at,
                })
            }
            EditHit::Resize(i) => {
                ev.drag = Some(Drag::Resize {
                    i,
                    start: at,
                    cur: at,
                })
            }
            EditHit::PanelSize => ev.drag = Some(Drag::Size { from: size }),
            EditHit::Cell(..) | EditHit::SheetOutside | EditHit::Nothing => {}
            EditHit::Sheet => {
                self.sheet_down(x, y);
                return;
            }
        }
        self.edit_render();
        if let EditHit::Widget(i) | EditHit::Resize(i) = hit {
            self.sync(i);
        }
    }

    pub(super) fn edit_move(&mut self, hit: EditHit, x: f32, y: f32) {
        let at = self.layout.to_panel(x, y);
        let new_size = self.edit_size_at(x, y);
        let bar = self.edit_bar();
        let menu = self.edit_menu().1;
        let Some(ev) = &mut self.edit else {
            return;
        };
        match (hit, &mut ev.drag) {
            (EditHit::Button(b), _) => {
                let r = bar
                    .iter()
                    .chain(&menu)
                    .find(|(k, _)| *k == b)
                    .map(|(_, r)| *r);
                let inside = r.is_some_and(|r| r.contains(at.0, at.1));
                if inside != (ev.pressed == Some(b)) {
                    ev.pressed = inside.then_some(b);
                    self.edit_render();
                }
            }
            (EditHit::Widget(i), Some(Drag::Move { cur, .. }))
            | (EditHit::Resize(i), Some(Drag::Resize { cur, .. })) => {
                *cur = at;
                self.sync(i);
                self.edit_render();
            }
            (EditHit::PanelSize, Some(Drag::Size { .. })) => {
                let before = ev.ed.state().size;
                ev.ed.preview_size(new_size);
                if ev.ed.state().size != before {
                    self.edit_apply();
                }
                self.edit_render();
            }
            (EditHit::Sheet, _) => self.sheet_move(x, y),
            _ => {}
        }
    }

    pub(super) fn edit_up(&mut self, hit: EditHit, x: f32, y: f32) {
        let at = self.layout.to_panel(x, y);
        let bar = self.edit_bar();
        let menu = self.edit_menu().1;
        let corners: Option<Rect> = match hit {
            EditHit::Delete(i) => self.layout.widgets.get(i).map(|r| self.edit_corners(*r).0),
            _ => None,
        };
        let layout = self.layout.clone();
        let Some(ev) = &mut self.edit else {
            return;
        };
        let mut apply = false;
        let mut action = None;
        let mut form = None;
        let mut add = None;
        match hit {
            EditHit::Button(b) => {
                let r = bar
                    .iter()
                    .chain(&menu)
                    .find(|(k, _)| *k == b)
                    .map(|(_, r)| *r);
                if ev.pressed == Some(b) && r.is_some_and(|r| r.contains(at.0, at.1)) {
                    action = Some(b);
                }
                ev.pressed = None;
            }
            EditHit::Delete(i) => {
                let hit = ev.deleting == Some(i) && corners.is_some_and(|r| r.contains(at.0, at.1));
                ev.deleting = None;
                match ev.draft {
                    Some(d) if hit && d.i == i => {
                        self.draft_discard();
                        return;
                    }
                    // Another finger has started a new widget meanwhile.
                    Some(_) => {}
                    None if hit => apply = ev.ed.delete(i),
                    None => {}
                }
            }
            EditHit::Widget(i) | EditHit::Resize(i) => {
                if let Some(Drag::Move { start, cur, .. } | Drag::Resize { start, cur, .. }) =
                    ev.drag
                {
                    let moved = (cur.0 - start.0).hypot(cur.1 - start.1) >= TAP;
                    if moved {
                        if let Some(p) = ev.target(i, &layout) {
                            apply = ev.ed.put(i, p);
                            if let (true, EditHit::Resize(_), Some(d)) = (apply, hit, &mut ev.draft)
                            {
                                d.size = (p.w, p.h);
                            }
                        }
                    } else if hit == EditHit::Widget(i) {
                        // A tap: its properties.
                        form = Some(i);
                    }
                }
                ev.drag = None;
                self.sync(i);
            }
            EditHit::PanelSize => {
                if let Some(Drag::Size { from }) = ev.drag {
                    ev.ed.commit_size(from);
                }
                ev.drag = None;
            }
            EditHit::Cell(c, r) => {
                // Lifted on the same cell: a new widget there.
                let stride = (layout.cell.0 + layout.gap, layout.cell.1 + layout.gap);
                let under = ev
                    .ed
                    .cell_at(at.0 - layout.area.x, at.1 - layout.area.y, stride);
                if under == (c, r) {
                    match ev.draft {
                        // The new widget moves there.
                        Some(d) => {
                            let place = ev.ed.shrunk(d.i, (c, r), d.size);
                            apply = place.is_some_and(|p| ev.ed.put(d.i, p));
                        }
                        None => add = Some((c, r)),
                    }
                }
            }
            EditHit::SheetOutside => {
                // A new widget is not thrown away by a stray tap.
                if ev.draft.is_none() {
                    self.sheet_close();
                }
                return;
            }
            EditHit::Sheet => {
                self.sheet_up(x, y);
                return;
            }
            EditHit::Nothing => {}
        }
        if apply {
            self.edit_apply();
            self.sheet_check();
        }
        if let Some(b) = action {
            self.edit_button(b);
        }
        if let Some(i) = form {
            self.sheet_open_form(i);
        }
        if let Some(cell) = add {
            self.sheet_open_add(Some(cell));
        }
        self.edit_render();
    }

    fn edit_button(&mut self, b: Button) {
        if b == Button::Cancel {
            // Text being typed is a change too, so it asks before throwing it away.
            self.sheet_commit();
        }
        let Some(ev) = &mut self.edit else {
            return;
        };
        if !Self::edit_enabled(ev, b) {
            return;
        }
        if b == Button::Undo && ev.draft.is_some_and(|d| ev.ed.steps() <= d.steps + 1) {
            // Nothing done to the new widget yet: back to choosing one.
            self.draft_back();
            return;
        }
        let (c, r) = (ev.ed.state().columns, ev.ed.state().rows);
        let changed = match b {
            Button::Cancel => {
                if ev.ed.changed() && !ev.cancel_armed {
                    ev.cancel_armed = true;
                } else {
                    self.edit_end(false);
                    self.edit_left();
                }
                return;
            }
            Button::Done => {
                self.edit_done();
                return;
            }
            Button::Add => {
                self.sheet_open_add(None);
                return;
            }
            Button::Grid => {
                ev.grid_menu = !ev.grid_menu;
                false
            }
            Button::Undo => {
                // Typing is thrown away with it.
                let undone = ev.ed.undo();
                self.sheet_drop_focus();
                undone
            }
            Button::ColsLess => ev.ed.set_grid(c.saturating_sub(1), r),
            Button::ColsMore => ev.ed.set_grid(c + 1, r),
            Button::RowsLess => ev.ed.set_grid(c, r.saturating_sub(1)),
            Button::RowsMore => ev.ed.set_grid(c, r + 1),
        };
        if changed {
            self.edit_apply();
            self.sheet_check();
        }
    }

    pub(super) fn edit_release(&mut self) {
        let dragged = match &mut self.edit {
            Some(ev) => {
                ev.pressed = None;
                ev.deleting = None;
                let d = ev.drag.take();
                if let Some(Drag::Size { from }) = d {
                    ev.ed.commit_size(from);
                }
                d
            }
            None => return,
        };
        if let Some(Drag::Move { i, .. } | Drag::Resize { i, .. }) = dragged {
            self.sync(i);
        }
        self.edit_render();
    }

    // ---------- Drawing ----------

    /// Writes the editor's toolbar, grid, popup, ghost and handle into Slint.
    pub(super) fn edit_render(&mut self) {
        let Some(ev) = &self.edit else {
            return;
        };
        let l = &self.layout;
        let s = ev.ed.state();
        let rect = |r: Rect| -> Vec<(&'static str, Value)> {
            vec![
                ("x", num(r.x)),
                ("y", num(r.y)),
                ("w", num(r.w)),
                ("h", num(r.h)),
            ]
        };
        let strukt = |fields: Vec<(&'static str, Value)>| {
            Value::Struct(Struct::from_iter(
                fields.into_iter().map(|(k, v)| (k.to_string(), v)),
            ))
        };

        // Empty grid cells.
        let mut cells = Vec::new();
        for row in 1..=s.rows {
            for col in 1..=s.columns {
                let here = Place {
                    col,
                    row,
                    w: 1,
                    h: 1,
                };
                if !s.places.iter().flatten().any(|p| p.overlaps(&here)) {
                    cells.push(strukt(rect(l.place(col, row, 1, 1))));
                }
            }
        }
        self.set(
            "edit-cells",
            Value::Model(ModelRc::new(VecModel::from(cells))),
        );

        // Toolbar and grid popup.
        let button = |b: Button, r: Rect, text: String, enabled: bool, primary: bool| {
            let mut f = rect(r);
            f.extend([
                ("text", Value::String(text.into())),
                ("pressed", Value::Bool(ev.pressed == Some(b))),
                ("enabled", Value::Bool(enabled)),
                ("primary", Value::Bool(primary)),
                ("plain", Value::Bool(false)),
            ]);
            strukt(f)
        };
        let label = |r: Rect, text: String| {
            let mut f = rect(r);
            f.extend([
                ("text", Value::String(text.into())),
                ("pressed", Value::Bool(false)),
                ("enabled", Value::Bool(true)),
                ("primary", Value::Bool(false)),
                ("plain", Value::Bool(true)),
            ]);
            strukt(f)
        };
        let mut items = Vec::new();
        for (b, r) in self.edit_bar() {
            let text = match b {
                Button::Cancel if ev.cancel_armed => "Discard?".into(),
                Button::Cancel => "Cancel".into(),
                Button::Undo => "↶".into(),
                Button::Grid => format!("▦ {}×{}", s.columns, s.rows),
                Button::Add => "+ Widget".into(),
                _ => "Done".into(),
            };
            let enabled = Self::edit_enabled(ev, b);
            items.push(button(b, r, text, enabled, b == Button::Done));
        }
        let (frame, menu, labels) = self.edit_menu();
        if ev.grid_menu {
            let (c, r) = (s.columns, s.rows);
            items.push(label(labels[0], format!("Columns   {c}")));
            items.push(label(labels[1], format!("Rows   {r}")));
            for (b, rr) in menu {
                let (text, ok) = match b {
                    Button::ColsLess => ("−", ev.ed.grid_fits(c.saturating_sub(1), r)),
                    Button::ColsMore => ("+", ev.ed.grid_fits(c + 1, r)),
                    Button::RowsLess => ("−", ev.ed.grid_fits(c, r.saturating_sub(1))),
                    _ => ("+", ev.ed.grid_fits(c, r + 1)),
                };
                items.push(button(b, rr, text.into(), ok, false));
            }
        }
        self.set(
            "edit-items",
            Value::Model(ModelRc::new(VecModel::from(items))),
        );
        self.set("edit-menu-on", Value::Bool(ev.grid_menu));
        for (name, v) in [
            ("edit-menu-x", frame.x),
            ("edit-menu-y", frame.y),
            ("edit-menu-w", frame.w),
            ("edit-menu-h", frame.h),
        ] {
            self.set(name, num(v));
        }

        // Where the dragged widget would land; else the widget or cell the sheet is about.
        let ghost = match ev.drag {
            Some(Drag::Move { i, start, cur } | Drag::Resize { i, start, cur })
                if (cur.0 - start.0).hypot(cur.1 - start.1) >= TAP =>
            {
                ev.target(i, l).map(|p| {
                    let ok = ev.ed.drop_at(i, p) != Drop::Blocked;
                    (l.place(p.col, p.row, p.w, p.h), ok)
                })
            }
            _ => self.sheet_marks().map(|r| (r, true)),
        };
        self.set("edit-ghost-on", Value::Bool(ghost.is_some()));
        if let Some((r, ok)) = ghost {
            self.set("edit-ghost-ok", Value::Bool(ok));
            for (name, v) in [
                ("edit-ghost-x", r.x),
                ("edit-ghost-y", r.y),
                ("edit-ghost-w", r.w),
                ("edit-ghost-h", r.h),
            ] {
                self.set(name, num(v));
            }
        }

        // The panel size handle and, while it is dragged, the size in percent.
        let (h, _) = self.edit_handle();
        for (name, v) in [
            ("edit-handle-x", h.x),
            ("edit-handle-y", h.y),
            ("edit-handle-w", h.w),
            ("edit-handle-h", h.h),
        ] {
            self.set(name, num(v));
        }
        let sizing = matches!(ev.drag, Some(Drag::Size { .. }));
        self.set("edit-size-on", Value::Bool(sizing));
        // The percentage goes outside the panel, next to the handle.
        let side = match self.layout.side {
            Side::Right => 0,
            Side::Left => 1,
            Side::Bottom => 2,
            Side::Top => 3,
        };
        self.set("edit-size-side", Value::Number(side.into()));
        self.set(
            "edit-size-text",
            Value::String(format!("{:.0} %", s.size * 100.0).into()),
        );
        self.set("edit-knob", num(self.edit_knob()));
        self.sheet_render();
    }
}
