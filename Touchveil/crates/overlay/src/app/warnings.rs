//! Warning cards in the overlay: show them, push them away, bring them back
//! (state and geometry in `crate::warnings`).

use super::view::num;
use super::Overlay;
use crate::warnings::{Hit, Metrics};
use layer_shika::slint::{ModelRc, VecModel};
use layer_shika::slint_interpreter::{Struct, Value};
use std::time::Instant;

impl Overlay {
    /// Shows a warning (or changes its text). The same text again changes nothing, so a
    /// warning that was put away stays away.
    pub(super) fn warn(&mut self, id: &str, text: &str) {
        self.warnings.push(id, text, self.open, Instant::now());
        self.warn_sync();
        if self.open && self.warnings.needs_tick(&self.cfg.warnings) {
            self.ticker.start();
        }
    }

    /// A warning only shown in `view`; `key` decides whether it is new (see
    /// `Warnings::push_in`).
    pub(super) fn warn_in(&mut self, id: &str, view: Option<&str>, key: &str, text: &str) {
        self.warnings
            .push_in(id, view, key, text, self.open, Instant::now());
        self.warn_sync();
        if self.open && self.warnings.needs_tick(&self.cfg.warnings) {
            self.ticker.start();
        }
    }

    /// The view that is open now, for warnings that belong to one.
    pub(super) fn warn_view(&mut self, view: Option<&str>) {
        self.warnings.set_view(view, self.open, Instant::now());
        self.warn_sync();
        if self.open && self.warnings.needs_tick(&self.cfg.warnings) {
            self.ticker.start();
        }
    }

    /// Removes a warning: its cause is gone.
    pub(super) fn unwarn(&mut self, id: &str) {
        self.warnings.clear(id);
        self.warn_sync();
    }

    /// Window size or theme changed.
    pub(super) fn warn_layout(&mut self) {
        let t = &self.cfg.theme;
        let metrics = Metrics {
            font: t.font_size * 0.75,
            pad: t.padding,
        };
        self.set("warn-font", num(metrics.font));
        // The badge sits in the bottom corner on the overlay's side.
        let corner = self.cfg.gesture.edge.side();
        self.warnings.set_size(self.size, metrics, corner);
        self.warn_sync();
    }

    pub(super) fn warn_sync(&self) {
        let cards: Vec<Value> = self
            .warnings
            .cards()
            .into_iter()
            .map(|c| {
                let r = c.rect;
                let s: Struct = [
                    ("text", Value::String(c.text.into())),
                    ("x", num(r.x)),
                    ("y", num(r.y)),
                    ("w", num(r.w)),
                    ("h", num(r.h)),
                    ("opacity", num(c.opacity)),
                    ("dragging", Value::Bool(c.dragging)),
                    ("slow", Value::Bool(c.slow)),
                ]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect();
                Value::Struct(s)
            })
            .collect();
        let badges: Vec<Value> = self
            .warnings
            .badge()
            .into_iter()
            .map(|b| {
                let r = b.rect;
                let s: Struct = [
                    ("x", num(r.x)),
                    ("y", num(r.y)),
                    ("size", num(r.w)),
                    ("count", Value::Number(b.count as f64)),
                ]
                .into_iter()
                .map(|(k, v)| (k.to_string(), v))
                .collect();
                Value::Struct(s)
            })
            .collect();
        self.set(
            "warn-cards",
            Value::Model(ModelRc::new(VecModel::from(cards))),
        );
        self.set(
            "warn-badges",
            Value::Model(ModelRc::new(VecModel::from(badges))),
        );
    }

    /// The overlay opened: fade timers start.
    pub(super) fn warn_opened(&mut self) {
        self.warnings.opened(Instant::now());
    }

    pub(super) fn warn_closed(&mut self) {
        self.warnings.closed();
        self.warn_sync();
    }

    pub(super) fn warn_needs_tick(&self) -> bool {
        self.warnings.needs_tick(&self.cfg.warnings)
    }

    /// Clock tick: cards whose time is up fade out.
    pub(super) fn warn_tick(&mut self, now: Instant) {
        if self.warnings.tick(&self.cfg.warnings, now) {
            self.warn_sync();
        }
    }

    /// What a touch at (x, y) hits among the cards and badges.
    pub(super) fn warn_hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.warnings.hit(x, y)
    }

    pub(super) fn warn_down(&mut self, hit: Hit, x: f32, y: f32) {
        if let Hit::Card(i) = hit {
            self.warnings.drag_start(i, x, y);
            self.warn_sync();
        }
    }

    pub(super) fn warn_move(&mut self, hit: Hit, x: f32, y: f32) {
        if let Hit::Card(i) = hit {
            if self.warnings.drag_move(i, x, y) {
                self.warn_sync();
            }
        }
    }

    pub(super) fn warn_up(&mut self, hit: Hit, x: f32, y: f32) {
        match hit {
            Hit::Card(i) => self.warnings.drag_end(i, &self.cfg.warnings),
            // Lifted on the badge: bring the warnings back.
            Hit::Badge => {
                if self.warnings.hit(x, y) == Some(Hit::Badge) {
                    self.warnings.restore(self.open, Instant::now());
                    if self.warn_needs_tick() {
                        self.ticker.start();
                    }
                }
            }
        }
        self.warn_sync();
    }

    pub(super) fn warn_release(&mut self) {
        self.warnings.drag_cancel();
        self.warn_sync();
    }
}
