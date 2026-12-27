//! Widgets over a touch app shown fullscreen.
//!
//! Two kinds lie over the app's picture, drawn like the panel's tiles:
//!
//! - **The app's own buttons** (touch protocol version 3, see `stream_input.rs`): the
//!   program sends `button` lines over its touch connection, with a rectangle on its
//!   picture; presses go back to it as `button <id> down / up / cancel` (or
//!   `button <id> toggle <0|1>` for toggles). They live as long as the connection: the
//!   program sends them again on every new one.
//! - **Widgets of `[[streams.overlay]]`**, the user's, per app (title pattern): the
//!   panel's widget types on a grid of their own over the whole touchscreen. They run
//!   their commands like the panel's widgets (`widgets.rs`); a button with `send` presses
//!   the app's button of that number instead. Their numbers start at
//!   [`OVERLAY_WIDGETS`], their states are kept here.
//!
//! A finger that comes down on one of them is Touchveil's until it lifts: it never
//! reaches the picture. Where they overlap, the user's widgets win over the app's.

use super::view::{num, set_rows};
use super::{Overlay, Target, WState};
use crate::config::{Kind, StreamOverlay, Widget, OVERLAY_WIDGETS};
use crate::layout::Rect;
use layer_shika::slint::{Model, ModelRc, VecModel};
use layer_shika::slint_interpreter::Value;
use std::rc::Rc;

/// Most buttons an app can have.
const MAX_APP_BUTTONS: usize = 64;
/// Longest label of an app's button, in characters.
const MAX_LABEL: usize = 64;
/// Smallest side of an app's button, as a fraction of the picture.
const MIN_SIDE: f32 = 0.01;
/// Opacity of the app's buttons when no `[[streams.overlay]]` sets one.
const APP_OPACITY: f32 = 0.85;

/// A line a version 3 program sends.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum AppLine {
    /// `button <id> <x> <y> <w> <h> <flags> <label…>`: adds or changes a button (flags:
    /// 1 toggle, 2 on).
    Button {
        id: u32,
        rect: [f32; 4],
        toggle: bool,
        on: bool,
        label: String,
    },
    /// `button-on <id> <0|1>`: switches a toggle.
    On { id: u32, on: bool },
    /// `unbutton <id>`: takes a button away.
    Remove { id: u32 },
}

/// Parses a line from a program; `None` for anything else (ignored).
pub(super) fn parse_app_line(line: &str) -> Option<AppLine> {
    let line = line.trim_end_matches(['\n', '\r']);
    let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
    let mut w = rest.splitn(7, ' ');
    let id = w.next()?.parse::<u32>().ok().filter(|&id| id > 0)?;
    match word {
        "button" => {
            let mut f = || w.next()?.parse::<f32>().ok().filter(|v| v.is_finite());
            let (x, y, bw, bh) = (f()?, f()?, f()?, f()?);
            let flags = w.next()?.parse::<u32>().ok()?;
            let label: String = w
                .next()
                .unwrap_or("")
                .chars()
                .filter(|c| !c.is_control())
                .take(MAX_LABEL)
                .collect();
            // On the picture and not too small.
            let x = x.clamp(0.0, 1.0 - MIN_SIDE);
            let y = y.clamp(0.0, 1.0 - MIN_SIDE);
            // Rounding can leave a hair less than MIN_SIDE at the far edges.
            let bw = bw.clamp(MIN_SIDE, (1.0 - x).max(MIN_SIDE));
            let bh = bh.clamp(MIN_SIDE, (1.0 - y).max(MIN_SIDE));
            Some(AppLine::Button {
                id,
                rect: [x, y, bw, bh],
                toggle: flags & 1 != 0,
                on: flags & 2 != 0,
                label: label.trim().to_string(),
            })
        }
        "button-on" => match w.next()? {
            "0" => Some(AppLine::On { id, on: false }),
            "1" => Some(AppLine::On { id, on: true }),
            _ => None,
        },
        "unbutton" => Some(AppLine::Remove { id }),
        _ => None,
    }
}

/// Where the widgets of overlay `o` lie in a window of `win`: its grid over the whole
/// window, `pad` from the edges, `gap` between the cells.
pub(super) fn overlay_rects(o: &StreamOverlay, win: (f32, f32), pad: f32, gap: f32) -> Vec<Rect> {
    let (cols, rows) = (o.columns.max(1) as f32, o.rows.max(1) as f32);
    let cell_w = ((win.0 - 2.0 * pad - gap * (cols - 1.0)) / cols).max(0.0);
    let cell_h = ((win.1 - 2.0 * pad - gap * (rows - 1.0)) / rows).max(0.0);
    o.widget
        .iter()
        .map(|w: &Widget| {
            let (c, r) = ((w.col - 1) as f32, (w.row - 1) as f32);
            let (sw, sh) = (w.w as f32, w.h as f32);
            Rect {
                x: pad + c * (cell_w + gap),
                y: pad + r * (cell_h + gap),
                w: sw * cell_w + (sw - 1.0) * gap,
                h: sh * cell_h + (sh - 1.0) * gap,
            }
        })
        .collect()
}

/// A button of the app.
struct AppButton {
    id: u32,
    label: String,
    /// x, y, width, height on the picture (0..1).
    rect: [f32; 4],
    toggle: bool,
    on: bool,
    /// The finger pressing it.
    pressed_by: Option<u32>,
}

pub(super) struct SovView {
    /// The overlay (`[[streams.overlay]]`) over the touch app shown now.
    active: Option<usize>,
    /// States of all overlays' widgets, by number - `OVERLAY_WIDGETS`.
    pub states: Vec<WState>,
    /// Where the active overlay's widgets are (window coordinates), by number -
    /// `OVERLAY_WIDGETS`.
    rects: Vec<Rect>,
    /// The app's buttons, in the order they came.
    app: Vec<AppButton>,
    /// The picture on the screen the app's buttons were placed on.
    picture: Option<[f32; 4]>,
    model: Rc<VecModel<Value>>,
}

impl SovView {
    pub fn new() -> Self {
        Self {
            active: None,
            states: Vec::new(),
            rects: Vec::new(),
            app: Vec::new(),
            picture: None,
            model: Rc::new(VecModel::default()),
        }
    }

    pub fn install(&self, ui: &layer_shika::slint_interpreter::ComponentInstance) {
        let m = Value::Model(ModelRc::from(self.model.clone()));
        if let Err(e) = ui.set_property("sov-widgets", m) {
            eprintln!("Property sov-widgets: {e:?}");
        }
    }
}

impl Overlay {
    // ---------- Widget numbers: the panel's and the overlays' ----------

    /// Widget `i` (panel, or from `OVERLAY_WIDGETS` on an overlay's).
    pub(super) fn widget(&self, i: usize) -> &Widget {
        self.cfg.widget_at(i).expect("widget number")
    }

    pub(super) fn has_widget(&self, i: usize) -> bool {
        if i < OVERLAY_WIDGETS {
            i < self.states.len()
        } else {
            i - OVERLAY_WIDGETS < self.sov.states.len()
        }
    }

    pub(super) fn wstate(&self, i: usize) -> &WState {
        if i < OVERLAY_WIDGETS {
            &self.states[i]
        } else {
            &self.sov.states[i - OVERLAY_WIDGETS]
        }
    }

    pub(super) fn wstate_mut(&mut self, i: usize) -> &mut WState {
        if i < OVERLAY_WIDGETS {
            &mut self.states[i]
        } else {
            &mut self.sov.states[i - OVERLAY_WIDGETS]
        }
    }

    /// Tile of widget `i` in its own coordinates (the panel's, or the window's).
    pub(super) fn wrect(&self, i: usize) -> Rect {
        if i < OVERLAY_WIDGETS {
            self.layout.widgets.get(i).copied().unwrap_or_default()
        } else {
            self.sov
                .rects
                .get(i - OVERLAY_WIDGETS)
                .copied()
                .unwrap_or_default()
        }
    }

    /// Window point -> the coordinates of widget `i`'s tile.
    pub(super) fn wpoint(&self, i: usize, x: f32, y: f32) -> (f32, f32) {
        if i < OVERLAY_WIDGETS {
            self.layout.to_panel(x, y)
        } else {
            (x, y)
        }
    }

    /// Numbers of the widgets over the touch app shown now.
    fn sov_widgets(&self) -> std::ops::Range<usize> {
        match self.sov.active {
            Some(k) => self.cfg.streams.overlay_widgets(k),
            None => OVERLAY_WIDGETS..OVERLAY_WIDGETS,
        }
    }

    /// Widgets that run now: the panel's, and those over the touch app shown.
    pub(super) fn live_widgets(&self) -> Vec<usize> {
        (0..self.states.len()).chain(self.sov_widgets()).collect()
    }

    // ---------- Config and showing ----------

    /// A new config: fresh states for the overlays' widgets, shown again if needed.
    pub(super) fn sov_config(&mut self) {
        let n: usize = self
            .cfg
            .streams
            .overlay
            .iter()
            .map(|o| o.widget.len())
            .sum();
        self.sov.states = (0..n)
            .map(|j| self.new_state(OVERLAY_WIDGETS + j))
            .collect();
        self.sov.rects = vec![Rect::default(); n];
        self.sov.active = None;
        self.sov_update();
    }

    /// The fullscreen stream may have changed: shows the overlay of the touch app shown
    /// now (or none), and forgets the app's buttons when it went away.
    pub(super) fn sov_update(&mut self) {
        let shown = self
            .st_app_shown()
            .then(|| self.st.live.and_then(|id| self.st.source(id)))
            .flatten();
        let active = shown.and_then(|s| self.cfg.streams.overlay_for(s));
        if shown.is_none() {
            self.sov_release();
            self.sov.app.clear();
        }
        if active != self.sov.active {
            self.sov_release();
            self.sov.active = active;
            self.sov_layout();
            if self.open {
                for i in self.sov_widgets() {
                    self.read(i);
                }
            }
        }
        let opacity = active.map_or(APP_OPACITY, |k| self.cfg.streams.overlay[k].opacity);
        self.set("sov-opacity", Value::Number(opacity.into()));
        self.sov_render();
    }

    /// Places the active overlay's widgets in the window (size changed, new overlay).
    pub(super) fn sov_layout(&mut self) {
        let Some(k) = self.sov.active else {
            return;
        };
        let t = &self.cfg.theme;
        let rects = overlay_rects(
            &self.cfg.streams.overlay[k],
            self.size,
            t.padding.max(0.0),
            t.gap.max(0.0),
        );
        let start = self.cfg.streams.overlay_widgets(k).start - OVERLAY_WIDGETS;
        for (j, r) in rects.into_iter().enumerate() {
            self.sov.rects[start + j] = r;
        }
        self.sov_render();
    }

    /// The picture may have moved (first frame, new size): the app's buttons follow.
    pub(super) fn sov_picture_moved(&mut self) {
        let p = self.viewport.placement().map(|p| p.screen);
        if p != self.sov.picture {
            self.sov.picture = p;
            if !self.sov.app.is_empty() {
                self.sov_render();
            }
        }
    }

    /// An app's button on the screen (window coordinates).
    fn app_rect(&self, b: &AppButton) -> Option<Rect> {
        let [px, py, pw, ph] = self.sov.picture?;
        let [x, y, w, h] = b.rect;
        Some(Rect {
            x: px + x * pw,
            y: py + y * ph,
            w: w * pw,
            h: h * ph,
        })
    }

    /// Everything over the touch app for Slint: the app's buttons, then the overlay's
    /// widgets.
    pub(super) fn sov_render(&mut self) {
        let mut rows: Vec<Value> = self
            .sov
            .app
            .iter()
            .filter_map(|b| Some(self.app_row(b, self.app_rect(b)?)))
            .collect();
        rows.extend(self.sov_widgets().map(|i| self.row(i)));
        set_rows(&self.sov.model, rows);
    }

    /// Passes only widget `i`'s changed row to Slint.
    pub(super) fn sov_sync(&self, i: usize) {
        let range = self.sov_widgets();
        if !range.contains(&i) {
            return;
        }
        let shown_app = self
            .sov
            .app
            .iter()
            .filter(|b| self.app_rect(b).is_some())
            .count();
        let at = shown_app + (i - range.start);
        if at < self.sov.model.row_count() {
            self.sov.model.set_row_data(at, self.row(i));
        }
    }

    fn app_row(&self, b: &AppButton, r: Rect) -> Value {
        let t = &self.cfg.theme;
        let mut row = super::view::blank_row();
        for (k, v) in [
            ("kind", Value::Number(if b.toggle { 1.0 } else { 0.0 })),
            ("x", num(r.x)),
            ("y", num(r.y)),
            ("w", num(r.w)),
            ("h", num(r.h)),
            ("label", Value::String(b.label.as_str().into())),
            ("on", Value::Bool(b.on)),
            ("pressed", Value::Bool(b.pressed_by.is_some())),
            ("accent", super::view::color(t.accent)),
            // A small tile has no room for the switch.
            ("indicator", Value::Bool(r.w >= t.font_size * 7.0)),
        ] {
            row.set_field(k.into(), v);
        }
        Value::Struct(row)
    }

    // ---------- The app's lines ----------

    /// A line from the program of the fullscreen stream (protocol version 3).
    pub(super) fn sov_app_line(&mut self, line: &str) {
        let Some(l) = parse_app_line(line) else {
            return;
        };
        let app = &mut self.sov.app;
        match l {
            AppLine::Button {
                id,
                rect,
                toggle,
                on,
                label,
            } => match app.iter().position(|b| b.id == id) {
                Some(k) => {
                    let b = &mut app[k];
                    (b.rect, b.toggle, b.on, b.label) = (rect, toggle, on, label);
                }
                None if app.len() < MAX_APP_BUTTONS => app.push(AppButton {
                    id,
                    label,
                    rect,
                    toggle,
                    on,
                    pressed_by: None,
                }),
                None => return,
            },
            AppLine::On { id, on } => match app.iter_mut().find(|b| b.id == id) {
                Some(b) => b.on = on,
                None => return,
            },
            AppLine::Remove { id } => {
                // A finger on it is just Touchveil's until it lifts.
                app.retain(|b| b.id != id);
            }
        }
        self.sov_render();
    }

    /// The program's connection ended: its buttons go (a new one sends them again).
    pub(super) fn sov_app_gone(&mut self) {
        if !self.sov.app.is_empty() {
            self.sov.app.clear();
            self.sov_render();
        }
    }

    // ---------- Touch ----------

    /// What a finger at window point x, y touches over the touch app, if anything.
    pub(super) fn sov_target(&self, x: f32, y: f32) -> Option<Target> {
        for i in self.sov_widgets().rev() {
            if !self.wrect(i).contains(x, y) {
                continue;
            }
            let busy = self.wstate(i).pressed_by.is_some();
            let shows = matches!(
                self.widget(i).kind,
                Kind::Display { .. } | Kind::Graph { .. }
            );
            return Some(if busy || shows {
                Target::None
            } else {
                Target::Widget(i)
            });
        }
        let b = self
            .sov
            .app
            .iter()
            .rev()
            .find(|b| self.app_rect(b).is_some_and(|r| r.contains(x, y)))?;
        Some(if b.pressed_by.is_some() {
            Target::None
        } else {
            Target::AppButton(b.id)
        })
    }

    fn app_button(&mut self, id: u32) -> Option<&mut AppButton> {
        self.sov.app.iter_mut().find(|b| b.id == id)
    }

    pub(super) fn app_button_down(&mut self, slot: u32, id: u32) {
        let Some(b) = self.app_button(id) else {
            return;
        };
        b.pressed_by = Some(slot);
        if !b.toggle {
            self.st_app_send(&format!("button {id} down\n"));
        }
        self.sov_render();
    }

    pub(super) fn app_button_move(&mut self, slot: u32, id: u32, x: f32, y: f32) {
        let Some(r) = self
            .sov
            .app
            .iter()
            .find(|b| b.id == id)
            .and_then(|b| self.app_rect(b))
        else {
            return;
        };
        let inside = r.contains(x, y);
        let Some(b) = self.app_button(id) else {
            return;
        };
        let pressed = b.pressed_by == Some(slot);
        if inside == pressed {
            return;
        }
        if b.toggle {
            // Sliding back on still switches it.
            b.pressed_by = inside.then_some(slot);
        } else if pressed {
            // Slid off: no press (and none when it comes back).
            b.pressed_by = None;
            self.st_app_send(&format!("button {id} cancel\n"));
        } else {
            return;
        }
        self.sov_render();
    }

    pub(super) fn app_button_up(&mut self, slot: u32, id: u32) {
        let Some(b) = self.app_button(id) else {
            return;
        };
        if b.pressed_by != Some(slot) {
            return;
        }
        b.pressed_by = None;
        let line = if b.toggle {
            b.on = !b.on;
            format!("button {id} toggle {}\n", u8::from(b.on))
        } else {
            format!("button {id} up\n")
        };
        self.st_app_send(&line);
        self.sov_render();
    }

    /// All fingers on the widgets and buttons over the touch app are gone (or taken):
    /// pressed app buttons are cancelled.
    pub(super) fn sov_release(&mut self) {
        let mut lines = String::new();
        let mut changed = false;
        for b in &mut self.sov.app {
            if b.pressed_by.take().is_some() {
                changed = true;
                if !b.toggle {
                    lines.push_str(&format!("button {} cancel\n", b.id));
                }
            }
        }
        if !lines.is_empty() {
            self.st_app_send(&lines);
        }
        for i in self.sov_widgets() {
            let s = self.wstate_mut(i);
            if s.pressed_by.take().is_some() || s.pick.take().is_some() {
                changed = true;
            }
        }
        if changed {
            self.sov_render();
        }
    }

    /// A button of `[[streams.overlay]]` with `send`: presses the app's button `id`.
    pub(super) fn sov_send_press(&mut self, id: u32) {
        self.st_app_send(&format!("button {id} down\nbutton {id} up\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_lines() {
        assert_eq!(
            parse_app_line("button 3 0.5 0.25 0.125 0.1 0 Jump high\n"),
            Some(AppLine::Button {
                id: 3,
                rect: [0.5, 0.25, 0.125, 0.1],
                toggle: false,
                on: false,
                label: "Jump high".into(),
            })
        );
        // Flags, and a rectangle pulled onto the picture.
        assert_eq!(
            parse_app_line("button 4 0.9 -1 0.5 0.0001 3 "),
            Some(AppLine::Button {
                id: 4,
                rect: [0.9, 0.0, 0.100000024, MIN_SIDE],
                toggle: true,
                on: true,
                label: String::new(),
            })
        );
        // Completely past the far corner.
        match parse_app_line("button 4 5 1 0.5 0.5 0 x") {
            Some(AppLine::Button { rect, .. }) => assert_eq!(rect[2..], [MIN_SIDE; 2]),
            other => panic!("{other:?}"),
        }
        assert_eq!(
            parse_app_line("button-on 4 1"),
            Some(AppLine::On { id: 4, on: true })
        );
        assert_eq!(
            parse_app_line("unbutton 4"),
            Some(AppLine::Remove { id: 4 })
        );
        assert_eq!(parse_app_line("button 0 0 0 1 1 0 Zero"), None);
        assert_eq!(parse_app_line("button 1 0 0 NaN 1 0 x"), None);
        assert_eq!(parse_app_line("button 1 0 0 1"), None);
        assert_eq!(parse_app_line("button-on 4 2"), None);
        assert_eq!(parse_app_line("hello"), None);
        assert_eq!(parse_app_line(""), None);
        let long = format!("button 1 0 0 1 1 0 {}", "x".repeat(200));
        match parse_app_line(&long) {
            Some(AppLine::Button { label, .. }) => assert_eq!(label.len(), MAX_LABEL),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn overlay_grid_covers_the_window() {
        let o: StreamOverlay = toml::from_str(
            "match = \"x\"\ncolumns = 4\nrows = 2\n\
             [[widget]]\ntype = \"button\"\nexec = \"a\"\ncol = 1\nrow = 1\n\
             [[widget]]\ntype = \"button\"\nexec = \"b\"\ncol = 3\nrow = 2\nw = 2\n",
        )
        .unwrap();
        let r = overlay_rects(&o, (1000.0, 500.0), 20.0, 20.0);
        // Cells: (1000 - 40 - 60) / 4 = 225 wide, (500 - 40 - 20) / 2 = 220 high.
        assert_eq!(
            r[0],
            Rect {
                x: 20.0,
                y: 20.0,
                w: 225.0,
                h: 220.0
            }
        );
        assert_eq!(
            r[1],
            Rect {
                x: 510.0,
                y: 260.0,
                w: 470.0,
                h: 220.0
            }
        );
    }
}
