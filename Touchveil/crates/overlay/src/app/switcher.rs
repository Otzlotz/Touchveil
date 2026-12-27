//! The switcher: a bar with one card for the screen and one per touch app, to open one,
//! leave the one shown or go to another.
//!
//! - Over a touch app, `[switcher] app_fingers` fingers that start at the bottom edge
//!   (`edge`) and move inward open it (`touch_apps.rs` watches for that, like for the
//!   panel gesture); the program loses those fingers (`cancel`).
//! - With the overlay closed, the daemon recognizes the gesture (`fingers`) like the
//!   scratchpad's, and the bar comes alone over the screen (`alone`), following the
//!   fingers. Everything that goes back to the app otherwise closes the overlay then.
//! - "Screen" closes the overlay, another app's card shows that app, and the card of the
//!   app shown, a tap next to the bar or pushing the bar back to its edge returns to it.
//!   The cards scroll sideways.
//! - The app stays shown (and running) under the bar. Only leaving it tells its program
//!   `hidden`, which is when it should pause.

use super::view::{num, set_rows};
use super::{Overlay, Target};
use crate::layout::Rect;
use crate::link::send_to_daemon;
use layer_shika::slint::{ModelRc, VecModel};
use layer_shika::slint_interpreter::{Struct, Value};
use std::rc::Rc;
use touchveil_common::edge::Side;
use touchveil_common::{ToDaemon, ToOverlay};

/// A finger has to move this far (logical pixels) before it scrolls instead of tapping.
const SLOP: f32 = 12.0;

/// Pushed this part of the bar's height back to its edge, the bar goes away.
const PUSH_AWAY: f32 = 0.25;

/// What a card of the switcher stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Card {
    Screen,
    /// A touch app, by its stream's id.
    App(u32),
}

/// Where the bar and its cards are (window coordinates).
#[derive(Clone, Debug, Default, PartialEq)]
struct Bar {
    frame: Rect,
    /// The cards' pictures, moved by the scrolling; the names are below them.
    cards: Vec<Rect>,
    /// Height of the names.
    label_h: f32,
    max_scroll: f32,
}

impl Bar {
    /// A bar along the bottom (or `top`) edge with `n` cards (16:9) in one row, centered
    /// if they fit, otherwise scrolled by `scroll`.
    fn compute(win: (f32, f32), pad: f32, label_h: f32, n: usize, scroll: f32, top: bool) -> Self {
        // Large paddings and names may need more than the usual maximum.
        let h = (win.1 * 0.45).min(360.0).max(label_h + 2.0 * pad + 60.0);
        let h = h.min(win.1).round();
        let frame = Rect {
            x: 0.0,
            y: if top { 0.0 } else { win.1 - h },
            w: win.0,
            h,
        };
        let ch = (h - 2.0 * pad - label_h).max(1.0);
        let cw = (ch * 16.0 / 9.0).round();
        let total = n as f32 * cw + n.saturating_sub(1) as f32 * pad;
        let max_scroll = (total + 2.0 * pad - win.0).max(0.0);
        let x0 = if max_scroll > 0.0 {
            pad - scroll.clamp(0.0, max_scroll)
        } else {
            ((win.0 - total) / 2.0).round()
        };
        let cards = (0..n)
            .map(|i| Rect {
                x: x0 + i as f32 * (cw + pad),
                y: frame.y + pad,
                w: cw,
                h: ch,
            })
            .collect();
        Bar {
            frame,
            cards,
            label_h,
            max_scroll,
        }
    }

    /// Scroll position that brings card `i` to the middle.
    fn scroll_to(&self, i: usize) -> f32 {
        let (Some(first), Some(c)) = (self.cards.first(), self.cards.get(i)) else {
            return 0.0;
        };
        // Relative to the row, whatever it is scrolled by now.
        let pad = first.y - self.frame.y;
        let middle = pad + c.x - first.x + c.w / 2.0;
        (middle - self.frame.w / 2.0).clamp(0.0, self.max_scroll)
    }

    /// The card at x, y (its name counts too).
    fn card_at(&self, x: f32, y: f32) -> Option<usize> {
        self.cards.iter().position(|r| {
            let whole = Rect {
                h: r.h + self.label_h,
                ..*r
            };
            whole.contains(x, y)
        })
    }

    fn in_view(&self, i: usize) -> bool {
        self.cards
            .get(i)
            .is_some_and(|r| r.x + r.w > self.frame.x && r.x < self.frame.x + self.frame.w)
    }
}

pub(super) struct Switcher {
    on: bool,
    /// The bar lies over the screen, not over a touch app, and there is no panel. Stays
    /// set while the bar slides out, so that the panel does not flash up.
    alone: bool,
    cards: Vec<Card>,
    bar: Bar,
    scroll: f32,
    /// Card under a finger that may still become a tap.
    pressed: Option<usize>,
    model: Rc<VecModel<Value>>,
}

impl Switcher {
    pub fn new() -> Self {
        Self {
            on: false,
            alone: false,
            cards: Vec::new(),
            bar: Bar::default(),
            scroll: 0.0,
            pressed: None,
            model: Rc::new(VecModel::default()),
        }
    }

    pub fn install(&self, ui: &layer_shika::slint_interpreter::ComponentInstance) {
        let m = Value::Model(ModelRc::from(self.model.clone()));
        if let Err(e) = ui.set_property("sw-cards", m) {
            eprintln!("Property sw-cards: {e:?}");
        }
    }

    /// The bar is shown.
    pub fn on(&self) -> bool {
        self.on
    }

    /// The bar is (or was last) shown without an app under it.
    pub fn alone(&self) -> bool {
        self.alone
    }

    /// The apps whose cards are in view, and how large their pictures are.
    pub fn previews(&self) -> Option<(Vec<u32>, Rect)> {
        let size = *self.bar.cards.first().filter(|_| self.on)?;
        let ids = self.cards.iter().enumerate().filter_map(|(i, c)| match c {
            Card::App(id) if self.bar.in_view(i) => Some(*id),
            _ => None,
        });
        Some((ids.collect(), size))
    }
}

impl Overlay {
    /// Opens the bar over the touch app shown.
    pub(super) fn sw_open(&mut self) {
        if self.sw.on || !self.st_app_shown() {
            return;
        }
        self.sw_set_alone(false);
        self.sw_start();
    }

    /// Opens the bar over the screen (the switcher's gesture with the overlay closed).
    pub(super) fn sw_open_alone(&mut self) {
        self.close_overview();
        self.close_streams();
        self.close_volume();
        self.close_mirror();
        self.close_pad();
        self.release_all();
        self.disarm_all();
        self.sw_set_alone(true);
        self.sw_start();
    }

    fn sw_set_alone(&mut self, alone: bool) {
        self.sw.alone = alone;
        self.set("sw-alone", Value::Bool(alone));
    }

    /// Puts the bar away for another view of the open overlay.
    pub(super) fn sw_leave(&mut self) {
        self.sw_close();
        self.sw_set_alone(false);
    }

    /// The daemon opens something: a bar that was alone and is closed (maybe still sliding
    /// out) no longer hides the panel.
    pub(super) fn sw_make_way(&mut self, m: &ToOverlay) {
        let opens = match m {
            ToOverlay::Progress(p) | ToOverlay::MirrorProgress(p) | ToOverlay::PadProgress(p) => {
                *p > 0.0
            }
            ToOverlay::Open | ToOverlay::OpenMirror | ToOverlay::OpenPad => true,
            _ => false,
        };
        if opens && self.sw.alone {
            self.sw_leave();
        }
    }

    fn sw_start(&mut self) {
        self.sw.on = true;
        self.sw.scroll = 0.0;
        self.sw.pressed = None;
        self.sw_list();
        // The app shown is in the middle, if there are more cards than fit.
        let live = self.st.live;
        let at = self.sw.cards.iter().position(|c| match c {
            Card::App(id) => Some(*id) == live,
            Card::Screen => false,
        });
        self.sw.scroll = self.sw.bar.scroll_to(at.unwrap_or(0));
        self.sw_layout();
        self.set("sw-on", Value::Bool(true));
        self.st_want();
    }

    /// Puts the bar away; the app under it is as it was. Does nothing if it is not shown.
    pub(super) fn sw_close(&mut self) {
        if !self.sw.on {
            return;
        }
        self.sw.on = false;
        self.sw.pressed = None;
        for t in self.touches.values_mut() {
            if matches!(t.target, Target::Switcher { .. }) {
                t.target = Target::None;
            }
        }
        // The cards stay while the bar slides out.
        self.sw_render();
        self.set("sw-on", Value::Bool(false));
        self.st_want();
    }

    /// The list of streams changed while the bar is shown: new cards.
    pub(super) fn sw_refresh(&mut self) {
        if !self.sw.on {
            return;
        }
        let old = std::mem::take(&mut self.sw.cards);
        let pressed = self.sw.pressed.take();
        self.sw_list();
        // A finger on a card that is still in its place keeps it.
        if old == self.sw.cards && pressed.is_some() {
            self.sw.pressed = pressed;
            self.sw_render();
        }
    }

    fn sw_list(&mut self) {
        let c = &self.cfg.streams;
        let live = self.st.live;
        let mut apps: Vec<_> = self
            .st
            .sources_all()
            .iter()
            .filter(|s| c.shows_app(s) || Some(s.id) == live)
            .map(|s| (s.title.to_lowercase(), s.id))
            .collect();
        // As in the list of touch apps.
        apps.sort();
        self.sw.cards = std::iter::once(Card::Screen)
            .chain(apps.into_iter().map(|(_, id)| Card::App(id)))
            .collect();
        self.sw_layout();
    }

    /// Places the bar and its cards (new cards, scrolled, new window size).
    pub(super) fn sw_layout(&mut self) {
        if !self.sw.on {
            return;
        }
        let t = &self.cfg.theme;
        let bar = Bar::compute(
            self.size,
            t.padding.max(16.0),
            (t.font_size * 2.0).round(),
            self.sw.cards.len(),
            self.sw.scroll,
            self.cfg.switcher_edge().map(|e| e.side()) == Some(Side::Top),
        );
        self.sw.scroll = self.sw.scroll.clamp(0.0, bar.max_scroll);
        for (name, v) in [
            ("sw-y", bar.frame.y),
            ("sw-h", bar.frame.h),
            ("sw-label-h", bar.label_h),
        ] {
            self.set(name, num(v));
        }
        // Next to the only card.
        let only = bar.cards.first().filter(|_| bar.cards.len() == 1);
        self.set("sw-note-x", num(only.map_or(0.0, |r| r.x + r.w)));
        let note = match self.st.list_error() {
            _ if only.is_none() => "",
            // With [streams] ask = false the list only starts to load now.
            None => "Looking for touch apps …",
            Some(Err(e)) => e,
            Some(Ok(())) => "No touch apps are running.",
        };
        self.set("sw-note", Value::String(note.into()));
        self.sw.bar = bar;
        self.sw_render();
    }

    pub(super) fn sw_render(&mut self) {
        let sw = &self.sw;
        let rows: Vec<Value> = sw
            .cards
            .iter()
            .zip(&sw.bar.cards)
            .enumerate()
            .map(|(i, (card, r))| {
                let id = match card {
                    Card::Screen => None,
                    Card::App(id) => Some(*id),
                };
                let live = id.is_some() && id == self.st.live;
                let title = id.map_or("Screen", |id| {
                    self.st.source(id).map_or("", |s| s.title.as_str())
                });
                let image = id.and_then(|id| self.st.thumb(id)).cloned();
                Value::Struct(Struct::from_iter([
                    ("x".to_string(), num(r.x)),
                    // Relative to the bar.
                    ("y".into(), num(r.y - sw.bar.frame.y)),
                    ("w".into(), num(r.w)),
                    ("h".into(), num(r.h)),
                    ("label".into(), Value::String(title.into())),
                    ("has-image".into(), Value::Bool(image.is_some())),
                    ("image".into(), Value::Image(image.unwrap_or_default())),
                    ("screen".into(), Value::Bool(id.is_none())),
                    ("live".into(), Value::Bool(live)),
                    (
                        "active".into(),
                        Value::Bool(live || (id.is_none() && sw.alone)),
                    ),
                    ("pressed".into(), Value::Bool(sw.pressed == Some(i))),
                ]))
            })
            .collect();
        set_rows(&self.sw.model, rows);
    }

    // ---------- Touch ----------

    pub(super) fn sw_target(&self, x: f32, y: f32) -> Target {
        Target::Switcher {
            start: (x, y),
            scroll: self.sw.scroll,
            moved: false,
        }
    }

    pub(super) fn sw_down(&mut self, x: f32, y: f32) {
        // Only the first finger can tap.
        if self.sw.pressed.is_none() {
            self.sw.pressed = self.sw.bar.card_at(x, y);
            if self.sw.pressed.is_some() {
                self.sw_render();
            }
        }
    }

    /// A finger moved: past `SLOP` it scrolls (and is no tap any more).
    pub(super) fn sw_move(&mut self, slot: u32, x: f32, y: f32) {
        let Some(t) = self.touches.get_mut(&slot) else {
            return;
        };
        let Target::Switcher {
            start,
            scroll,
            moved,
        } = &mut t.target
        else {
            return;
        };
        let dx = x - start.0;
        *moved |= dx.abs() > SLOP || (y - start.1).abs() > SLOP;
        if !*moved {
            return;
        }
        let to = (*scroll - dx).clamp(0.0, self.sw.bar.max_scroll);
        if self.sw.pressed.take().is_none() && to == self.sw.scroll {
            return;
        }
        self.sw.scroll = to;
        self.sw_layout();
        self.st_want();
    }

    pub(super) fn sw_up(&mut self, target: Target, x: f32, y: f32) {
        let Target::Switcher { start, moved, .. } = target else {
            return;
        };
        let pressed = self.sw.pressed.take();
        let bar = &self.sw.bar;
        if moved {
            let (dx, dy) = (x - start.0, y - start.1);
            let out = if bar.frame.y > 0.0 { dy } else { -dy };
            if out > dx.abs() && out >= bar.frame.h * PUSH_AWAY {
                self.sw_back();
            }
            return;
        }
        match pressed {
            Some(i) if bar.card_at(x, y) == Some(i) => match self.sw.cards[i] {
                Card::Screen => {
                    self.sw_close();
                    send_to_daemon(&self.writer, ToDaemon::Close);
                }
                Card::App(id) if self.sw.alone => {
                    // Leaving the app closes the overlay, as nothing else was open.
                    self.mirror_direct = true;
                    self.st_open_live(id);
                }
                Card::App(id) => {
                    self.sw_close();
                    if self.st.live != Some(id) {
                        self.st_open_live(id);
                    }
                }
            },
            // Next to the bar: back to the app or the screen.
            None if !bar.frame.contains(start.0, start.1) => self.sw_back(),
            _ => self.sw_render(),
        }
    }

    /// Back to what the bar lies over.
    fn sw_back(&mut self) {
        if self.sw.alone {
            send_to_daemon(&self.writer, ToDaemon::Close);
        } else {
            self.sw_close();
        }
    }

    /// All fingers gone at once.
    pub(super) fn sw_release(&mut self) {
        if self.sw.pressed.take().is_some() {
            self.sw_render();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn few_cards_are_centered() {
        let b = Bar::compute((2560.0, 720.0), 20.0, 40.0, 3, 500.0, false);
        assert_eq!((b.frame.y, b.frame.h), (396.0, 324.0));
        assert_eq!(b.max_scroll, 0.0);
        let (first, last) = (b.cards[0], b.cards[2]);
        assert!((first.x - (2560.0 - last.x - last.w)).abs() <= 1.0);
        // Names belong to their cards, the gaps to none.
        assert_eq!(b.card_at(first.x + 5.0, first.y + first.h + 10.0), Some(0));
        assert_eq!(b.card_at(first.x + first.w + 5.0, first.y + 5.0), None);
    }

    #[test]
    fn large_paddings_fit_a_small_window() {
        let b = Bar::compute((640.0, 360.0), 300.0, 96.0, 3, 0.0, false);
        assert_eq!((b.frame.y, b.frame.h), (0.0, 360.0));
    }

    #[test]
    fn many_cards_scroll() {
        let at = |scroll| Bar::compute((1280.0, 720.0), 20.0, 40.0, 9, scroll, true);
        let b = at(0.0);
        assert_eq!((b.frame.y, b.cards[0].x), (0.0, 20.0));
        assert!(b.max_scroll > 0.0 && b.in_view(0) && !b.in_view(8));
        // At the end the last card is a margin away from the edge.
        let end = at(1e6);
        assert!((end.cards[8].x + end.cards[8].w - 1260.0).abs() < 0.01);
        assert!(!end.in_view(0) && end.in_view(8));
        // A card in the middle of the row comes to the middle of the bar, from anywhere.
        let mid = at(end.scroll_to(4));
        assert!((mid.cards[4].x + mid.cards[4].w / 2.0 - 640.0).abs() < 0.01);
        assert_eq!(b.scroll_to(0), 0.0);
        assert_eq!(b.scroll_to(8), b.max_scroll);
    }
}
