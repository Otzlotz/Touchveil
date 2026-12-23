//! Warning cards: messages that stay until they are put away (config errors and the like).
//!
//! A card can be pushed away with a finger towards any edge (or fades out by itself with
//! `dismiss = "fade"`). Put away, it shrinks into a small yellow badge in the bottom corner
//! on the overlay's side; a tap on the badge brings the warnings back. A warning whose
//! text changes shows up again (or, with [`Warnings::push_in`], whose key changes).
//!
//! A warning can belong to a view (the scratchpad, for example): it only shows, and only
//! counts in the badge, while that view is open.
//!
//! This module only holds the state and the geometry; `app/warnings.rs` draws it and feeds
//! it the touches.

use crate::config::{Dismiss, Warnings as Cfg};
use crate::layout::Rect;
use std::time::{Duration, Instant};
use touchveil_common::Side;

/// Size of the badge in the corner.
pub const BADGE: f32 = 48.0;
/// Gap between the badge and the screen edges.
const BADGE_GAP: f32 = 10.0;
/// Extra margin around the badge for hits (fingers are wide).
const BADGE_SLOP: f32 = 14.0;
/// Widest card.
const MAX_W: f32 = 720.0;
/// Space left of the text for the "!" mark.
pub const MARK_W: f32 = 64.0;
/// Room above and below the text.
const PAD_Y: f32 = 14.0;
/// Gap between stacked cards.
const GAP: f32 = 10.0;
/// A finger that moves less than this is a tap.
const TAP: f32 = 12.0;

/// How the cards and badges are drawn: the text size and the outer padding.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Metrics {
    pub font: f32,
    pub pad: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    Shown,
    /// Put away into the badge.
    Away,
    /// Put away without a badge (`badge = false`).
    Gone,
}

#[derive(Clone, Debug)]
struct Item {
    id: String,
    /// What makes it the same warning: a new key shows it again, a new text alone not.
    key: String,
    text: String,
    /// Only shown in this view (`None`: everywhere).
    view: Option<String>,
    state: State,
    /// Since when the card is visible to the user (fade timer); `None` while the overlay
    /// is closed.
    since: Option<Instant>,
    /// It faded out (slow animation) rather than being pushed.
    faded: bool,
}

/// A finger on a card.
#[derive(Clone, Copy, Debug)]
struct Drag {
    idx: usize,
    start: (f32, f32),
    now: (f32, f32),
}

/// What a card looks like right now (window coordinates).
#[derive(Clone, Debug, PartialEq)]
pub struct Card {
    pub text: String,
    pub rect: Rect,
    pub opacity: f32,
    /// Follows a finger: no animation.
    pub dragging: bool,
    /// Fading out by itself: slow animation.
    pub slow: bool,
}

/// The badge in the corner with the number of warnings put away.
#[derive(Clone, Debug, PartialEq)]
pub struct Badge {
    pub rect: Rect,
    pub count: usize,
}

/// What a touch hit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hit {
    Card(usize),
    Badge,
}

#[derive(Default)]
pub struct Warnings {
    items: Vec<Item>,
    drag: Option<Drag>,
    /// Bottom corner of the badge: `Left` or `Right` (the overlay's side).
    corner: Side,
    /// Window size.
    size: (f32, f32),
    metrics: Option<Metrics>,
    /// The view that is open (see [`Warnings::set_view`]).
    view: Option<String>,
}

impl Warnings {
    /// Window size, text metrics and the bottom corner of the badge (`Left` = bottom left,
    /// anything else = bottom right).
    pub fn set_size(&mut self, size: (f32, f32), metrics: Metrics, corner: Side) {
        self.size = size;
        self.metrics = Some(metrics);
        self.corner = corner;
    }

    /// Shows a warning, or changes its text. The same text again changes nothing, so a
    /// warning that was put away stays away.
    pub fn push(&mut self, id: &str, text: &str, open: bool, now: Instant) {
        self.push_in(id, None, text, text, open, now);
    }

    /// Like [`Warnings::push`], but only shown in `view` (if given), and `key` decides
    /// whether it is a new warning: the same key with another text only updates the text
    /// (a warning put away stays away), a new key shows it again.
    pub fn push_in(
        &mut self,
        id: &str,
        view: Option<&str>,
        key: &str,
        text: &str,
        open: bool,
        now: Instant,
    ) {
        let since = open.then_some(now);
        let view = view.map(str::to_string);
        if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
            it.text = text.to_string();
            it.view = view;
            if it.key == key {
                return;
            }
            it.key = key.to_string();
            it.state = State::Shown;
            it.since = since;
            it.faded = false;
        } else {
            self.items.push(Item {
                id: id.to_string(),
                key: key.to_string(),
                text: text.to_string(),
                view,
                state: State::Shown,
                since,
                faded: false,
            });
        }
    }

    /// The view that is open now (`None`: none of the views with their own warnings).
    /// Warnings of a view that opens start their fade timer.
    pub fn set_view(&mut self, view: Option<&str>, open: bool, now: Instant) {
        if self.view.as_deref() == view {
            return;
        }
        self.view = view.map(str::to_string);
        self.drag = None;
        for it in &mut self.items {
            if it.view.is_some() && it.view == self.view {
                it.since = open.then_some(now);
            }
        }
    }

    fn visible(&self, it: &Item) -> bool {
        it.view.is_none() || it.view == self.view
    }

    /// Removes a warning (its cause is gone).
    pub fn clear(&mut self, id: &str) {
        if let Some(i) = self.items.iter().position(|i| i.id == id) {
            self.items.remove(i);
            self.drag = None;
        }
    }

    /// The overlay opened: the fade timers of visible cards start now.
    pub fn opened(&mut self, now: Instant) {
        for it in &mut self.items {
            if it.state == State::Shown && it.since.is_none() {
                it.since = Some(now);
            }
        }
    }

    /// The overlay closed: fade timers start again on the next opening.
    pub fn closed(&mut self) {
        self.drag = None;
        for it in &mut self.items {
            it.since = None;
        }
    }

    /// A card is waiting to fade out (the overlay's clock must run).
    pub fn needs_tick(&self, cfg: &Cfg) -> bool {
        cfg.dismiss == Dismiss::Fade
            && self
                .items
                .iter()
                .any(|i| i.state == State::Shown && self.visible(i))
    }

    /// Fades out cards whose time is up. Returns whether anything changed.
    pub fn tick(&mut self, cfg: &Cfg, now: Instant) -> bool {
        if cfg.dismiss != Dismiss::Fade {
            return false;
        }
        let after = Duration::from_secs_f32(cfg.fade_after);
        let dragged = self.drag.map(|d| d.idx);
        let mut changed = false;
        for i in 0..self.items.len() {
            let it = &self.items[i];
            let due = it.state == State::Shown
                && self.visible(it)
                && dragged != Some(i)
                && it.since.is_some_and(|t| now >= t + after);
            if due {
                self.put_away(i, cfg);
                self.items[i].faded = true;
                changed = true;
            }
        }
        changed
    }

    fn put_away(&mut self, i: usize, cfg: &Cfg) {
        self.items[i].state = if cfg.badge { State::Away } else { State::Gone };
        self.items[i].faded = false;
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        let rects = self.card_rects();
        // Cards lie above badges; the newest card on top.
        for (i, r) in rects.iter().enumerate().rev() {
            if r.is_some_and(|r| r.contains(x, y)) {
                return Some(Hit::Card(i));
            }
        }
        self.badge().and_then(|b| {
            let r = b.rect;
            let big = Rect {
                x: r.x - BADGE_SLOP,
                y: r.y - BADGE_SLOP,
                w: r.w + 2.0 * BADGE_SLOP,
                h: r.h + 2.0 * BADGE_SLOP,
            };
            big.contains(x, y).then_some(Hit::Badge)
        })
    }

    pub fn drag_start(&mut self, idx: usize, x: f32, y: f32) {
        self.drag = Some(Drag {
            idx,
            start: (x, y),
            now: (x, y),
        });
    }

    /// Returns whether the card moved.
    pub fn drag_move(&mut self, idx: usize, x: f32, y: f32) -> bool {
        match &mut self.drag {
            Some(d) if d.idx == idx => {
                d.now = (x, y);
                true
            }
            _ => false,
        }
    }

    /// The finger was lifted: pushed far enough (in any direction), the card goes into the
    /// badge; otherwise it snaps back.
    pub fn drag_end(&mut self, idx: usize, cfg: &Cfg) {
        let Some(d) = self.drag.take().filter(|d| d.idx == idx) else {
            return;
        };
        let Some(r) = self.card_rects().get(idx).copied().flatten() else {
            return;
        };
        let (dx, dy) = (d.now.0 - d.start.0, d.now.1 - d.start.1);
        if dx.hypot(dy) < TAP {
            return;
        }
        let horizontal = dx.abs() >= dy.abs();
        let (dist, need) = if horizontal {
            (dx.abs(), (r.w * 0.25).min(160.0))
        } else {
            (dy.abs(), (r.h * 0.6).clamp(40.0, 160.0))
        };
        if dist >= need {
            self.put_away(idx, cfg);
        }
    }

    /// A finger left without being lifted normally (overlay closed): snap back.
    pub fn drag_cancel(&mut self) {
        self.drag = None;
    }

    /// Brings back the warnings put away into the badge.
    pub fn restore(&mut self, open: bool, now: Instant) {
        let view = self.view.clone();
        for it in &mut self.items {
            if it.state == State::Away && (it.view.is_none() || it.view == view) {
                it.state = State::Shown;
                it.since = open.then_some(now);
                it.faded = false;
            }
        }
    }

    /// Height of a card for its text: lines are estimated from the average glyph width,
    /// a little generously, so the text fits.
    fn card_h(&self, text: &str, w: f32) -> f32 {
        let m = self.metrics.unwrap_or(Metrics {
            font: 16.0,
            pad: 24.0,
        });
        let per_line = ((w - MARK_W - 16.0) / (m.font * 0.56)).max(8.0) as usize;
        let lines: usize = text
            .lines()
            .map(|l| l.chars().count().div_ceil(per_line).max(1))
            .sum::<usize>()
            .max(1);
        let h = lines as f32 * m.font * 1.45 + 2.0 * PAD_Y;
        h.max(MARK_W).min(self.size.1 * 0.4)
    }

    fn card_w(&self) -> f32 {
        let pad = self.metrics.map_or(24.0, |m| m.pad);
        (self.size.0 - 2.0 * pad).clamp(120.0, MAX_W)
    }

    /// Resting places of the cards that are shown, stacked upwards from the bottom center
    /// (newest at the bottom); `None` for cards that are put away.
    fn card_rects(&self) -> Vec<Option<Rect>> {
        let pad = self.metrics.map_or(24.0, |m| m.pad);
        let w = self.card_w();
        let x = (self.size.0 - w) / 2.0;
        let mut bottom = self.size.1 - pad;
        let mut out = vec![None; self.items.len()];
        for (i, it) in self.items.iter().enumerate().rev() {
            if it.state != State::Shown || !self.visible(it) {
                continue;
            }
            let h = self.card_h(&it.text, w);
            out[i] = Some(Rect {
                x,
                y: bottom - h,
                w,
                h,
            });
            bottom -= h + GAP;
        }
        out
    }

    fn badge_rect(&self) -> Rect {
        let (w, h) = self.size;
        let x = if self.corner == Side::Left {
            BADGE_GAP
        } else {
            w - BADGE - BADGE_GAP
        };
        Rect {
            x,
            y: h - BADGE - BADGE_GAP,
            w: BADGE,
            h: BADGE,
        }
    }

    /// The badge, while warnings are put away.
    pub fn badge(&self) -> Option<Badge> {
        let count = self
            .items
            .iter()
            .filter(|i| i.state == State::Away && self.visible(i))
            .count();
        (count > 0).then(|| Badge {
            rect: self.badge_rect(),
            count,
        })
    }

    /// All cards with their current look; put away ones shrink into the badge (or
    /// sink into the bottom edge without one), so they come back out of it.
    pub fn cards(&self) -> Vec<Card> {
        let rects = self.card_rects();
        self.items
            .iter()
            .enumerate()
            .map(|(i, it)| {
                let (rect, opacity, dragging) = match (it.state, rects[i]) {
                    (State::Shown, Some(r)) => match self.drag.filter(|d| d.idx == i) {
                        Some(d) => {
                            let (dx, dy) = (d.now.0 - d.start.0, d.now.1 - d.start.1);
                            let far = dx.hypot(dy) / r.w.max(1.0);
                            let moved = Rect {
                                x: r.x + dx,
                                y: r.y + dy,
                                ..r
                            };
                            (moved, (1.0 - far).clamp(0.35, 1.0), true)
                        }
                        None => (r, 1.0, false),
                    },
                    (State::Away, _) if self.visible(it) => (self.badge_rect(), 0.0, false),
                    _ => {
                        let w = self.card_w();
                        let r = Rect {
                            x: (self.size.0 - w) / 2.0,
                            y: self.size.1,
                            w,
                            h: MARK_W,
                        };
                        (r, 0.0, false)
                    }
                };
                Card {
                    text: it.text.clone(),
                    rect,
                    opacity,
                    dragging,
                    slow: it.faded,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(corner: Side) -> (Warnings, Cfg, Instant) {
        let mut w = Warnings::default();
        w.set_size(
            (1920.0, 1080.0),
            Metrics {
                font: 16.0,
                pad: 24.0,
            },
            corner,
        );
        (w, Cfg::default(), Instant::now())
    }

    fn shown(w: &Warnings) -> usize {
        w.cards().iter().filter(|c| c.opacity > 0.0).count()
    }

    /// Pushes card `i` by (dx, dy) and lets go.
    fn push(w: &mut Warnings, cfg: &Cfg, i: usize, dx: f32, dy: f32) {
        let r = w.cards()[i].rect;
        let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        w.drag_start(i, x, y);
        w.drag_move(i, x + dx, y + dy);
        w.drag_end(i, cfg);
    }

    #[test]
    fn pushed_away_into_the_corner_badge_and_back() {
        let (mut w, cfg, now) = setup(Side::Right);
        w.push("config", "Config error", true, now);
        let r = w.cards()[0].rect;
        assert_eq!(w.hit(r.x + r.w / 2.0, r.y + r.h / 2.0), Some(Hit::Card(0)));

        // A short push snaps back.
        let (x, y) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
        w.drag_start(0, x, y);
        w.drag_move(0, x + 40.0, y);
        assert!(w.cards()[0].dragging);
        w.drag_end(0, &cfg);
        assert_eq!(shown(&w), 1);

        // Pushed far enough to the left: away, badge in the bottom right corner anyway
        // (the overlay's side).
        push(&mut w, &cfg, 0, -300.0, 5.0);
        assert_eq!(shown(&w), 0);
        let b = w.badge().unwrap();
        assert_eq!(b.count, 1);
        assert_eq!(b.rect.x + b.rect.w + BADGE_GAP, 1920.0);
        assert_eq!(b.rect.y + b.rect.h + BADGE_GAP, 1080.0);
        // The card shrinks into the badge.
        assert_eq!(w.cards()[0].rect, b.rect);

        // The same text again keeps it away; a tap on the badge brings it back.
        w.push("config", "Config error", true, now);
        assert_eq!(shown(&w), 0);
        let br = b.rect;
        assert_eq!(
            w.hit(br.x + br.w / 2.0, br.y + br.h / 2.0),
            Some(Hit::Badge)
        );
        w.restore(true, now);
        assert_eq!(shown(&w), 1);
        assert!(w.badge().is_none());
    }

    #[test]
    fn badge_on_the_left_for_an_overlay_on_the_left() {
        let (mut w, cfg, now) = setup(Side::Left);
        w.push("a", "one", true, now);
        push(&mut w, &cfg, 0, 0.0, -200.0);
        let b = w.badge().unwrap();
        assert_eq!(
            (b.rect.x, b.rect.y),
            (BADGE_GAP, 1080.0 - BADGE - BADGE_GAP)
        );
    }

    #[test]
    fn new_text_shows_again_and_clear_removes() {
        let (mut w, cfg, now) = setup(Side::Right);
        w.push("a", "one", true, now);
        push(&mut w, &cfg, 0, 0.0, -200.0);
        assert!(w.badge().is_some());
        w.push("a", "two", true, now);
        assert_eq!(shown(&w), 1);
        assert!(w.badge().is_none());
        w.clear("a");
        assert!(w.cards().is_empty());
    }

    #[test]
    fn cards_stack_and_the_badge_counts() {
        let (mut w, cfg, now) = setup(Side::Right);
        w.push("a", "one", true, now);
        w.push("b", "two\nlines", true, now);
        let c = w.cards();
        // Newest at the bottom, the older one above it.
        assert!(c[0].rect.y + c[0].rect.h <= c[1].rect.y);
        assert!(c[1].rect.h > c[0].rect.h - 1.0);
        push(&mut w, &cfg, 1, 400.0, 0.0);
        push(&mut w, &cfg, 0, -400.0, 0.0);
        assert_eq!(w.badge().unwrap().count, 2);
        w.restore(true, now);
        assert_eq!(shown(&w), 2);
    }

    #[test]
    fn fade_mode_and_no_badge() {
        let (mut w, mut cfg, now) = setup(Side::Right);
        // The default: fades out by itself (and can be pushed away, see above).
        assert_eq!(cfg.dismiss, Dismiss::Fade);
        cfg.fade_after = 2.0;
        // Pushed while closed: the timer starts on opening.
        w.push("a", "one", false, now);
        assert!(!w.tick(&cfg, now + Duration::from_secs(10)));
        w.opened(now + Duration::from_secs(10));
        assert!(w.needs_tick(&cfg));
        assert!(!w.tick(&cfg, now + Duration::from_secs(11)));
        assert!(w.tick(&cfg, now + Duration::from_secs(12)));
        assert!(w.cards()[0].slow);
        assert_eq!(w.badge().unwrap().count, 1);
        assert!(!w.needs_tick(&cfg));

        // Without a badge it is gone until its text changes.
        cfg.badge = false;
        w.push("b", "two", true, now);
        assert!(w.tick(&cfg, now + Duration::from_secs(3)));
        assert_eq!(w.badge().unwrap().count, 1);
        assert_eq!(shown(&w), 0);
        w.push("b", "three", true, now);
        assert_eq!(shown(&w), 1);
    }

    #[test]
    fn view_warnings_and_keys() {
        let (mut w, cfg, now) = setup(Side::Right);
        w.push_in("md", Some("pad"), "large", "4 screens", true, now);
        // Not shown outside its view.
        assert_eq!(shown(&w), 0);
        assert!(w.hit(960.0, 1040.0).is_none());
        w.set_view(Some("pad"), true, now);
        assert_eq!(shown(&w), 1);
        push(&mut w, &cfg, 0, 300.0, 0.0);
        assert_eq!(w.badge().unwrap().count, 1);
        // Another text with the same key keeps it away; a new key shows it again.
        w.push_in("md", Some("pad"), "large", "5 screens", true, now);
        assert_eq!(shown(&w), 0);
        assert_eq!(w.cards()[0].text, "5 screens");
        // Its badge only counts in its view.
        w.set_view(None, true, now);
        assert!(w.badge().is_none());
        w.set_view(Some("pad"), true, now);
        w.push_in(
            "md",
            Some("pad"),
            "large+islands",
            "5 screens, 2 groups",
            true,
            now,
        );
        assert_eq!(shown(&w), 1);
        // A global warning shows in the view too.
        w.push("config", "Config error", true, now);
        assert_eq!(shown(&w), 2);
        w.set_view(None, true, now);
        assert_eq!(shown(&w), 1);
    }

    #[test]
    fn swipe_mode_never_fades() {
        let (mut w, mut cfg, now) = setup(Side::Right);
        cfg.dismiss = Dismiss::Swipe;
        w.push("a", "one", true, now);
        assert!(!w.needs_tick(&cfg));
        assert!(!w.tick(&cfg, now + Duration::from_secs(3600)));
        assert_eq!(shown(&w), 1);
    }
}
