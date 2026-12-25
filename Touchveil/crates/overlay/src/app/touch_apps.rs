//! Touch apps: programs that show a picture on the touchscreen through the Touchveil SDK,
//! that is a PipeWire stream with `touchveil.mode = app` (see `streams`), and take
//! every finger on it (`stream_input.rs`).
//!
//! - They are listed under "Touch apps" (the streams' list with its own filter).
//! - Shown fullscreen, Touchveil's buttons are hidden, nothing zooms, and every finger on
//!   the picture goes straight to the program. Only the edge gestures stay Touchveil's:
//!   fingers that start in an edge strip and move inward are taken back from the program
//!   (`cancel`), and show the panel, the mirror, the scratchpad (edges and fingers as
//!   without an app) or the switcher (`switcher.rs`, [switcher] edge and
//!   app_fingers).
//! - The panel lies over the app ([streams] panel = "over"): the app stays shown and
//!   running, and closing the panel leads back to it. "Leave app" in the panel's header, or
//!   a widget that opens another full-screen view, leaves the app.
//! - A program that is left hears `hidden` and should pause; the list says "paused" then.
//! - A program that asks to be shown (`touchveil.show = ask`) gets a dialog box, once per
//!   stream: Show, Always show (writes its title into `[streams] always_show`) or Not
//!   now. Is the overlay closed, it opens for the box (and closes again after Not now, or
//!   when the program is left). Programs in `always_show` are shown without asking.

use super::view::num;
use super::{Overlay, Target};
use crate::config::{AppPanel, OVERLAY_WIDGETS};
use crate::layout::Rect;
use crate::link::send_to_daemon;
use layer_shika::slint::{Model, ModelRc, VecModel};
use layer_shika::slint_interpreter::{Struct, Value};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::rc::Rc;
use touchveil_common::edge::Edge;
use touchveil_common::ToDaemon;

/// How far (fraction of the screen) the fingers of a gesture that leaves a touch app move
/// inward before the program loses them.
const LEAVE_TRAVEL: f32 = 0.06;

/// Id of the warning when `always_show` could not be saved.
const ALWAYS_WARNING: &str = "touchapps-always";

/// A gesture that leaves a touch app.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leave {
    Panel,
    Mirror,
    Pad,
    Switcher,
}

/// Part of the dialog box under a finger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TappHit {
    Show,
    Always,
    NotNow,
    /// The box's frame (nothing).
    Frame,
    /// Next to the box: like Not now.
    Outside,
}

pub(super) struct TouchApps {
    /// Streams that asked already (each asks once while it exists).
    asked: HashSet<u32>,
    /// Streams waiting for their box (or to be shown, `true`: without asking).
    queue: VecDeque<(u32, bool)>,
    /// The box shown now: the stream it asks for.
    ask: Option<u32>,
    card: Card,
    /// Part of the box under the finger.
    hit: Option<TappHit>,
    /// The overlay was opened for a box; it closes again when the program is not shown.
    opened_for_ask: bool,
    /// Waiting for the daemon to open the overlay for a box.
    opening: bool,
    /// Fingers that came down in a gesture's edge strip while a touch app was shown:
    /// slot -> which gesture, and where (normalized).
    edge: BTreeMap<u32, (Leave, (f32, f32))>,
    /// Touch apps that were shown and heard `hidden` when they were left.
    paused: HashSet<u32>,
    /// The panel lies over the touch app shown.
    panel: bool,
    buttons: Rc<VecModel<Value>>,
}

/// Where the parts of the box are (window coordinates).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Card {
    pub frame: Rect,
    pub preview: Rect,
    pub text: Rect,
    /// Not now, Always show, Show.
    pub buttons: [Rect; 3],
}

impl Card {
    /// A card in the middle of the window: the preview (16:9) left of the text, the
    /// buttons in one row below. `button_h` is the height of a touch button.
    pub fn compute(win: (f32, f32), pad: f32, gap: f32, button_h: f32) -> Self {
        let w = (win.0 * 0.6)
            .clamp(button_h * 8.0, button_h * 12.0)
            .min(win.0 - 2.0 * pad);
        let inner = w - 2.0 * pad;
        let pw = (inner * 0.4).round();
        let ph = (pw * 9.0 / 16.0).round();
        let h = pad + ph + pad + button_h + pad;
        let frame = Rect {
            x: ((win.0 - w) / 2.0).round(),
            y: ((win.1 - h) / 2.0).max(0.0).round(),
            w,
            h,
        };
        let preview = Rect {
            x: frame.x + pad,
            y: frame.y + pad,
            w: pw,
            h: ph,
        };
        let text = Rect {
            x: preview.x + pw + pad,
            y: preview.y,
            w: (inner - pw - pad).max(0.0),
            h: ph,
        };
        let bw = (inner - 2.0 * gap) / 3.0;
        let by = preview.y + ph + pad;
        let button = |i: f32| Rect {
            x: frame.x + pad + i * (bw + gap),
            y: by,
            w: bw,
            h: button_h,
        };
        Card {
            frame,
            preview,
            text,
            buttons: [button(0.0), button(1.0), button(2.0)],
        }
    }
}

impl TouchApps {
    pub fn new() -> Self {
        Self {
            asked: HashSet::new(),
            queue: VecDeque::new(),
            ask: None,
            card: Card::default(),
            hit: None,
            opened_for_ask: false,
            opening: false,
            edge: BTreeMap::new(),
            paused: HashSet::new(),
            panel: false,
            buttons: Rc::new(VecModel::default()),
        }
    }

    pub fn install(&self, ui: &layer_shika::slint_interpreter::ComponentInstance) {
        let m = Value::Model(ModelRc::from(self.buttons.clone()));
        if let Err(e) = ui.set_property("tapp-buttons", m) {
            eprintln!("Property tapp-buttons: {e:?}");
        }
    }

    /// The panel lies over the touch app shown.
    pub fn panel_over(&self) -> bool {
        self.panel
    }

    /// The dialog box is shown.
    pub fn asking(&self) -> bool {
        self.ask.is_some()
    }

    /// Touch app `id` was left (and told so) and not shown again since.
    pub fn paused(&self, id: u32) -> bool {
        self.paused.contains(&id)
    }

    /// The stream the box asks for, and how large its preview is.
    pub fn preview(&self) -> Option<(u32, Rect)> {
        self.ask.map(|id| (id, self.card.preview))
    }
}

impl Overlay {
    /// A touch app is shown fullscreen: every finger on it is the program's.
    pub(super) fn st_app_shown(&self) -> bool {
        self.mirror_on
            && self
                .st
                .live
                .and_then(|id| self.st.source(id))
                .is_some_and(|s| self.cfg.streams.is_app(s))
    }

    /// The list of streams changed: forget streams that are gone, queue the new ones that
    /// ask to be shown.
    pub(super) fn tapp_listing(&mut self, ids: &[u32]) {
        let t = &mut self.tapps;
        t.asked.retain(|id| ids.contains(id));
        t.paused.retain(|id| ids.contains(id));
        t.queue.retain(|(id, _)| ids.contains(id));
        if t.ask.is_some_and(|id| !ids.contains(&id)) {
            t.ask = None;
            t.hit = None;
            self.tapp_box();
            self.tapp_after_ask();
        }
        let c = &self.cfg.streams;
        if !c.app_mode || !c.ask {
            return;
        }
        let new: Vec<(u32, bool)> = self
            .st
            .sources_all()
            .iter()
            .filter(|s| s.ask && c.shows_app(s) && !self.tapps.asked.contains(&s.id))
            .map(|s| (s.id, c.always(s)))
            .collect();
        for (id, always) in new {
            self.tapps.asked.insert(id);
            // Already on the screen.
            if self.mirror_on && self.st.live == Some(id) {
                continue;
            }
            self.tapps.queue.push_back((id, always));
        }
        self.tapp_next();
    }

    /// Asks for the next stream in the queue (opening the overlay first if needed).
    pub(super) fn tapp_next(&mut self) {
        if self.tapps.ask.is_some() || self.editing() {
            return;
        }
        if self.tapps.queue.is_empty() {
            return;
        }
        if !self.open {
            if !self.tapps.opening {
                self.tapps.opening = true;
                send_to_daemon(&self.writer, ToDaemon::Open);
            }
            return;
        }
        let Some((id, always)) = self.tapps.queue.pop_front() else {
            return;
        };
        if always {
            let direct = self.tapps.opened_for_ask;
            self.tapp_show(id, direct);
        } else {
            self.release_all();
            self.tapps.ask = Some(id);
            self.tapps.hit = None;
            self.tapp_box();
        }
    }

    /// The overlay opened: was it for a box?
    pub(super) fn tapp_opened(&mut self) {
        if std::mem::take(&mut self.tapps.opening) {
            self.tapps.opened_for_ask = !self.tapps.queue.is_empty();
        }
        self.tapp_next();
    }

    /// The overlay closed: the box goes (like Not now), and so does the rest of the queue.
    pub(super) fn tapp_closed(&mut self) {
        let t = &mut self.tapps;
        t.ask = None;
        t.hit = None;
        t.queue.clear();
        t.opening = false;
        t.opened_for_ask = false;
        t.edge.clear();
        self.tapp_box();
    }

    /// Shows touch app `id` fullscreen. `direct`: leaving it closes the overlay.
    pub(super) fn tapp_show(&mut self, id: u32, direct: bool) {
        if self.st.source(id).is_none() {
            return;
        }
        self.edit_end(false);
        self.close_pad();
        self.close_volume();
        self.close_overview();
        self.close_streams();
        self.close_mirror();
        self.release_all();
        self.disarm_all();
        self.mirror_direct = direct;
        self.st_open_live(id);
    }

    /// The box was answered or went away: a box opened for nothing else closes the
    /// overlay again, otherwise the next one asks.
    fn tapp_after_ask(&mut self) {
        if !self.tapps.queue.is_empty() {
            self.tapp_next();
            return;
        }
        if std::mem::take(&mut self.tapps.opened_for_ask) && !self.mirror_on {
            send_to_daemon(&self.writer, ToDaemon::Close);
        }
    }

    /// Writes the box into the Slint properties (or hides it).
    pub(super) fn tapp_box(&mut self) {
        let Some(id) = self.tapps.ask else {
            self.set("tapp-ask", Value::Bool(false));
            if self.tapps.buttons.row_count() > 0 {
                self.tapps.buttons.set_vec(Vec::new());
                self.tapps.card = Card::default();
                self.st_want(); // no preview needed any more
            }
            return;
        };
        let t = &self.cfg.theme;
        let card = Card::compute(
            self.size,
            t.padding.max(16.0) * 1.25,
            t.gap.max(8.0),
            self.layout.mirror_close.h,
        );
        let changed = card != self.tapps.card;
        self.tapps.card = card;
        for (prefix, r) in [
            ("tapp-card", card.frame),
            ("tapp-prev", card.preview),
            ("tapp-text", card.text),
        ] {
            for (k, v) in [("x", r.x), ("y", r.y), ("w", r.w), ("h", r.h)] {
                self.set(&format!("{prefix}-{k}"), num(v));
            }
        }
        let (title, app) = self
            .st
            .source(id)
            .map_or_else(Default::default, |s| (s.title.clone(), s.app.clone()));
        let sub = if app.is_empty() || app == title {
            "wants to be shown on the touchscreen. It gets every finger there; the panel \
             gesture works there too."
                .to_string()
        } else {
            format!(
                "{app} wants to show this on the touchscreen. It gets every finger there; \
                 the panel gesture works there too."
            )
        };
        self.set("tapp-title", Value::String(title.into()));
        self.set("tapp-sub", Value::String(sub.into()));
        let image = self.st.thumb(id).cloned();
        self.set("tapp-has-image", Value::Bool(image.is_some()));
        self.set("tapp-image", Value::Image(image.unwrap_or_default()));
        let hit = self.tapps.hit;
        let rows: Vec<Value> = [
            (TappHit::NotNow, "Not now"),
            (TappHit::Always, "Always show"),
            (TappHit::Show, "Show"),
        ]
        .iter()
        .zip(&card.buttons)
        .map(|(&(h, label), r)| {
            Value::Struct(Struct::from_iter([
                ("x".to_string(), num(r.x)),
                ("y".into(), num(r.y)),
                ("w".into(), num(r.w)),
                ("h".into(), num(r.h)),
                ("label".into(), Value::String(label.into())),
                ("sub".into(), Value::String("".into())),
                ("active".into(), Value::Bool(h == TappHit::Show)),
                ("pressed".into(), Value::Bool(hit == Some(h))),
            ]))
        })
        .collect();
        self.tapps.buttons.set_vec(rows);
        self.set("tapp-ask", Value::Bool(true));
        // The preview's size may have changed: ask for previews of that size.
        if changed {
            self.st_want();
        }
    }

    // ---------- The panel over a touch app ----------

    /// The panel gesture shows the panel over the touch app shown, instead of leaving it.
    /// Not when nothing would lead out of the app then (no header for "Leave app", and
    /// the switcher's gesture is off).
    pub(super) fn panel_over_apps(&self) -> bool {
        self.st_app_shown()
            && self.cfg.streams.panel == AppPanel::Over
            && (self.layout.leave.is_some() || self.cfg.switcher_edge().is_some())
    }

    /// Shows the panel over the touch app.
    pub(super) fn open_app_panel(&mut self) {
        if self.tapps.panel {
            return;
        }
        self.release_all();
        self.tapps.panel = true;
        self.move_panel(1.0, false);
        self.graph_seen = u64::MAX; // draw the graphs right away
        for i in 0..self.states.len() {
            self.read(i);
        }
        self.st_want();
    }

    /// Closes the panel: over a touch app only the panel, else the overlay.
    pub(super) fn close_panel(&mut self) {
        if !self.tapps.panel {
            send_to_daemon(&self.writer, ToDaemon::Close);
            return;
        }
        // Fingers on or next to the panel are nobody's now; the app keeps its own.
        for t in self.touches.values_mut() {
            let app = match t.target {
                Target::StApp | Target::AppButton(_) => true,
                Target::Widget(i) => i >= OVERLAY_WIDGETS,
                _ => false,
            };
            if !app {
                t.target = Target::None;
            }
        }
        for i in 0..self.states.len() {
            let s = &mut self.states[i];
            if s.pressed_by.take().is_some() | s.armed.take().is_some() {
                self.sync(i);
            }
        }
        for name in ["close-pressed", "edit-pressed", "leave-pressed"] {
            self.set(name, Value::Bool(false));
        }
        self.move_panel(0.0, false);
        self.tapps.panel = false;
        self.st_want();
    }

    /// Leaves the touch app for the panel (also when the app was opened directly).
    pub(super) fn leave_app(&mut self) {
        self.tapps.opened_for_ask = false;
        self.mirror_direct = false;
        self.leave_fullscreen();
    }

    /// The touch app goes: the panel over it, if any, is the plain panel from now on.
    pub(super) fn app_panel_gone(&mut self) {
        if self.tapps.panel {
            // At once, so that it does not slide out over the next view.
            self.move_panel(0.0, true);
            self.tapps.panel = false;
        }
    }

    // ---------- Touch: the box ----------

    pub(super) fn tapp_hit(&self, x: f32, y: f32) -> TappHit {
        let c = &self.tapps.card;
        match c.buttons.iter().position(|r| r.contains(x, y)) {
            Some(0) => TappHit::NotNow,
            Some(1) => TappHit::Always,
            Some(_) => TappHit::Show,
            None if c.frame.contains(x, y) => TappHit::Frame,
            None => TappHit::Outside,
        }
    }

    pub(super) fn tapp_down(&mut self, hit: TappHit) {
        if self.tapps.hit.is_none() {
            self.tapps.hit = Some(hit);
            self.tapp_box();
        }
    }

    pub(super) fn tapp_move(&mut self, hit: TappHit, x: f32, y: f32) {
        let now = (self.tapp_hit(x, y) == hit).then_some(hit);
        if self.tapps.hit.is_some() && now != self.tapps.hit {
            self.tapps.hit = now;
            self.tapp_box();
        }
    }

    pub(super) fn tapp_up(&mut self, hit: TappHit, x: f32, y: f32) {
        let pressed = self.tapps.hit.take() == Some(hit) && self.tapp_hit(x, y) == hit;
        let Some(id) = self.tapps.ask.filter(|_| pressed) else {
            self.tapp_box();
            return;
        };
        match hit {
            TappHit::Show | TappHit::Always => {
                if hit == TappHit::Always {
                    self.tapp_always(id);
                }
                self.tapps.ask = None;
                self.tapp_box();
                let direct = self.tapps.opened_for_ask;
                self.tapps.opened_for_ask = false;
                self.tapp_show(id, direct);
                self.tapp_next();
            }
            TappHit::NotNow | TappHit::Outside => {
                self.tapps.ask = None;
                self.tapp_box();
                self.tapp_after_ask();
            }
            TappHit::Frame => self.tapp_box(),
        }
    }

    /// Always show: the stream's title goes into `[streams] always_show`.
    fn tapp_always(&mut self, id: u32) {
        let Some(title) = self.st.source(id).map(|s| s.title.clone()) else {
            return;
        };
        let mut list = self.cfg.streams.always_show.clone();
        if !list.iter().any(|p| p == &title) {
            list.push(title);
        }
        let saved = match &self.watched.path {
            Some(p) => crate::config::save_always_show(p, &list),
            None => Err("No config file to keep it in.".into()),
        };
        match saved {
            Ok(()) => {
                self.unwarn(ALWAYS_WARNING);
                self.reload();
            }
            Err(e) => {
                eprintln!("Saving [streams] always_show: {e}");
                // Keep it for this run anyway.
                self.cfg.streams.always_show = list;
                self.warn(ALWAYS_WARNING, &format!("\"Always show\" not saved: {e}"));
            }
        }
    }

    // ---------- Touch: leaving a touch app ----------

    /// The program listening on `path` was told that it is not shown any more.
    pub(super) fn tapp_left(&mut self, path: &str) {
        let c = &self.cfg.streams;
        let left = self
            .st
            .sources_all()
            .iter()
            .filter(|s| c.is_app(s) && s.input.as_deref() == Some(path))
            .map(|s| s.id);
        self.tapps.paused.extend(left);
    }

    /// The fullscreen stream's program is told that it is shown.
    pub(super) fn tapp_entered(&mut self) {
        if let Some(id) = self.st.live {
            self.tapps.paused.remove(&id);
        }
    }

    /// A finger came down while a touch app is shown: remember it if it starts a gesture
    /// that leaves it.
    pub(super) fn tapp_edge_down(&mut self, slot: u32, x: f32, y: f32) {
        // With the panel over the app, only the panel's own ways lead back or out.
        if !self.st_app_shown() || self.tapps.panel {
            return;
        }
        let n = self.normalized(x, y);
        let strip = self.cfg.gesture.strip_width;
        let hit = self.leave_gestures().into_iter().find(|(l, e, _)| {
            e.in_zone(n.0, n.1, strip) && !(*l == Leave::Switcher && self.sw.on())
        });
        if let Some((gesture, ..)) = hit {
            self.tapps.edge.insert(slot, (gesture, n));
        }
    }

    /// The gestures that work over a touch app, with their edges and fingers. As in the
    /// daemon, corners win where zones overlap, then the order here.
    fn leave_gestures(&self) -> Vec<(Leave, Edge, u32)> {
        let c = &self.cfg;
        let mut all = vec![(Leave::Panel, c.gesture.edge, c.gesture.fingers.max(1))];
        all.extend(c.mirror_gesture().map(|(e, n)| (Leave::Mirror, e, n)));
        all.extend(c.pad_gesture().map(|(e, n)| (Leave::Pad, e, n)));
        let n = c.switcher.app_fingers;
        all.extend(c.switcher_edge().map(|e| (Leave::Switcher, e, n)));
        all.sort_by_key(|(_, e, _)| !e.is_corner());
        all
    }

    /// A finger moved: once a gesture's fingers all moved inward far enough, the program
    /// loses its fingers and what the gesture opens shows. Returns whether that happened.
    pub(super) fn tapp_edge_move(&mut self) -> bool {
        if self.tapps.edge.is_empty() {
            return false;
        }
        let done = self
            .leave_gestures()
            .into_iter()
            .find(|&(gesture, edge, fingers)| {
                let mut n = 0;
                let all = self
                    .tapps
                    .edge
                    .iter()
                    .filter(|(_, (l, _))| *l == gesture)
                    .all(|(slot, &(_, start))| {
                        n += 1;
                        self.touches.get(slot).is_some_and(|f| {
                            let cur = self.normalized(f.x, f.y);
                            edge.inward(start, cur) >= LEAVE_TRAVEL
                        })
                    });
                all && n >= fingers
            });
        let Some((gesture, ..)) = done else {
            return false;
        };
        self.tapps.edge.clear();
        self.st_input_end();
        self.sov_release();
        for t in self.touches.values_mut() {
            t.target = Target::None;
        }
        if gesture == Leave::Switcher {
            self.sw_open();
            return true;
        }
        if gesture == Leave::Panel && self.panel_over_apps() {
            self.open_app_panel();
            return true;
        }
        self.tapps.opened_for_ask = false;
        match gesture {
            // As opened by their gestures without an app: ✕ closes the overlay.
            Leave::Mirror => {
                self.close_mirror(); // the app
                self.open_mirror(true, None);
            }
            Leave::Pad => self.open_pad(true),
            _ => self.leave_app(),
        }
        true
    }

    /// All fingers gone at once.
    pub(super) fn tapp_release(&mut self) {
        self.tapps.edge.clear();
        if self.tapps.hit.take().is_some() {
            self.tapp_box();
        }
    }

    pub(super) fn tapp_edge_up(&mut self, slot: u32) {
        self.tapps.edge.remove(&slot);
    }

    fn normalized(&self, x: f32, y: f32) -> (f32, f32) {
        (x / self.size.0.max(1.0), y / self.size.1.max(1.0))
    }
}
