//! Dialog box after the start: offers to bring the explanations in config.toml up to date
//! (`crate::config_update`), when Touchveil was updated and the file still has the old
//! ones. The overlay opens for it. It is shown at most once, ever: that is noted before it
//! appears, so neither closing it nor a crash brings it back.

use super::view::num;
use super::{Overlay, Target};
use crate::config_update;
use crate::layout::Rect;
use crate::link::send_to_daemon;
use layer_shika::slint::{ModelRc, VecModel};
use layer_shika::slint_interpreter::{ComponentInstance, Struct, Value};
use std::path::Path;
use std::rc::Rc;
use touchveil_common::ToDaemon;

/// Part of the box under a finger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hit {
    /// "Leave it", or "OK" once it is done.
    Close,
    Update,
    /// Anywhere else (nothing: a stray tap must not use up the one offer).
    Elsewhere,
}

#[derive(Clone, Debug, PartialEq)]
enum State {
    /// Nothing to offer, or done.
    Off,
    /// To be shown when the overlay is open.
    Waiting,
    Asking,
    /// Title and text of the result.
    Done(String, String),
}

pub(super) struct ConfigBox {
    state: State,
    /// The overlay was asked to open for the box.
    opening: bool,
    /// It opened for the box, and closes with it.
    opened: bool,
    pressed: Option<Hit>,
    buttons: Vec<(Hit, Rect)>,
    model: Rc<VecModel<Value>>,
}

/// A button of a dialog box (`box_draw`).
pub(super) struct BoxButton<H> {
    pub hit: H,
    pub label: String,
    /// Drawn in the accent color.
    pub active: bool,
    pub pressed: bool,
}

impl ConfigBox {
    pub fn new(config: Option<&Path>) -> Self {
        let offer = config.is_some_and(config_update::should_offer);
        Self {
            state: if offer { State::Waiting } else { State::Off },
            opening: false,
            opened: false,
            pressed: None,
            buttons: Vec::new(),
            model: Rc::new(VecModel::default()),
        }
    }

    pub fn install(&self, ui: &ComponentInstance) {
        let m = Value::Model(ModelRc::from(self.model.clone()));
        if let Err(e) = ui.set_property("cfgbox-buttons", m) {
            eprintln!("Property cfgbox-buttons: {e:?}");
        }
    }

    pub fn shown(&self) -> bool {
        matches!(self.state, State::Asking | State::Done(..))
    }

    pub fn hit(&self, x: f32, y: f32) -> Hit {
        self.buttons
            .iter()
            .find(|(_, r)| r.contains(x, y))
            .map_or(Hit::Elsewhere, |(h, _)| *h)
    }
}

impl Overlay {
    /// Connected to the daemon: opens the overlay if the box is waiting. If the daemon does
    /// not open it now, the box comes when the overlay is opened next.
    pub(super) fn config_box_ask(&mut self) {
        if self.config_box.state == State::Waiting && !self.open {
            self.config_box.opening = send_to_daemon(&self.writer, ToDaemon::Open);
        }
    }

    /// The overlay opened.
    pub(super) fn config_box_opened(&mut self) {
        let opening = std::mem::take(&mut self.config_box.opening);
        // Not over another question or the layout editor: next time then.
        let busy = self.tapps.asking() || self.editing() || self.mirror_box.shown();
        if self.config_box.state != State::Waiting || busy {
            return;
        }
        if !config_update::claim_offer() {
            self.config_box.state = State::Off;
            if opening {
                send_to_daemon(&self.writer, ToDaemon::Close);
            }
            return;
        }
        self.release_all();
        self.config_box.opened = opening;
        self.config_box.state = State::Asking;
        self.config_box_draw();
    }

    /// The overlay closed or shows something else.
    pub(super) fn config_box_closed(&mut self) {
        self.config_box.opening = false;
        self.config_box.opened = false;
        if self.config_box.shown() {
            self.config_box.state = State::Off;
            self.config_box.pressed = None;
            self.config_box_draw();
        }
    }

    pub(super) fn config_box_press(&mut self, hit: Option<Hit>) {
        if self.config_box.pressed != hit {
            self.config_box.pressed = hit;
            self.config_box_draw();
        }
    }

    pub(super) fn config_box_up(&mut self, hit: Hit, x: f32, y: f32) {
        self.config_box_press(None);
        if self.config_box.hit(x, y) != hit {
            return;
        }
        match hit {
            Hit::Elsewhere => {}
            Hit::Update => {
                self.config_box_update();
                // Another finger may still hold a button that is gone now.
                for t in self.touches.values_mut() {
                    t.target = Target::None;
                }
                self.config_box_draw();
            }
            Hit::Close => {
                let opened = self.config_box.opened;
                self.config_box_closed();
                if opened && !self.tapps.asking() && !self.mirror_on {
                    send_to_daemon(&self.writer, ToDaemon::Close);
                }
            }
        }
    }

    fn config_box_update(&mut self) {
        let res = match &self.watched.path {
            Some(p) => config_update::update_file(p),
            None => Err("No config.toml found.".into()),
        };
        let (title, text) = match res {
            Ok(old) => {
                self.reload();
                let kept = old.map_or_else(String::new, |p| {
                    format!(" The old file is kept as {}.", p.display())
                });
                (
                    "Config updated",
                    format!("The new explanations are in config.toml.{kept}"),
                )
            }
            Err(e) => {
                eprintln!("Config not updated: {e}");
                ("Config not updated", e)
            }
        };
        self.config_box.state = State::Done(title.into(), text);
    }

    /// Writes the box into the Slint properties (or hides it).
    pub(super) fn config_box_draw(&mut self) {
        let (title, text, labels) = match &self.config_box.state {
            State::Off | State::Waiting => {
                // The other box may be shown in its place.
                if !self.mirror_box.shown() {
                    self.box_hide();
                }
                return;
            }
            State::Asking => (
                "Update the explanations in your config?".to_string(),
                "Touchveil has new options that your config.toml does not explain yet. \
                 Your settings, widgets and own comments stay, and the old file is kept.\n\
                 You are only asked once. Later: touchveil-overlay --update-config"
                    .to_string(),
                &[(Hit::Close, "Leave it"), (Hit::Update, "Update")][..],
            ),
            State::Done(title, text) => (title.clone(), text.clone(), &[(Hit::Close, "OK")][..]),
        };
        let pressed = self.config_box.pressed;
        let row = labels
            .iter()
            .enumerate()
            .map(|(i, (hit, label))| BoxButton {
                hit: *hit,
                label: (*label).into(),
                active: i + 1 == labels.len(),
                pressed: pressed == Some(*hit),
            })
            .collect();
        self.config_box.buttons = self.box_draw(&title, &text, &[row]);
    }

    pub(super) fn box_hide(&self) {
        self.set("cfgbox-on", Value::Bool(false));
    }

    /// Shows a dialog box with rows of buttons, and returns where they are. Used by the box
    /// above and the one that asks for the monitor to mirror; only one is shown at a time.
    pub(super) fn box_draw<H: Copy>(
        &self,
        title: &str,
        text: &str,
        rows: &[Vec<BoxButton<H>>],
    ) -> Vec<(H, Rect)> {
        let t = &self.cfg.theme;
        let (pad, gap) = (t.padding.max(16.0) * 1.25, t.gap.max(8.0));
        let button_h = self.layout.mirror_close.h;
        let w = (self.size.0 * 0.6)
            .clamp(button_h * 8.0, button_h * 12.0)
            .min(self.size.0 - 2.0 * pad);
        let inner = w - 2.0 * pad;
        // Room for the text, estimated from the width of its letters.
        let lines = |s: &str, font: f32| {
            s.lines()
                .map(|l| {
                    (l.chars().count() as f32 * font * 0.58 / inner)
                        .ceil()
                        .max(1.0)
                })
                .sum::<f32>()
                * font
                * 1.35
        };
        let text_h =
            lines(title, t.font_size * 1.3) + lines(text, t.font_size * 0.85) + t.font_size * 0.5;
        let buttons_h = rows.len() as f32 * (button_h + gap) - gap;
        let h = pad + text_h + pad + buttons_h + pad;
        let frame = Rect {
            x: ((self.size.0 - w) / 2.0).round(),
            y: ((self.size.1 - h) / 2.0).max(0.0).round(),
            w,
            h,
        };
        let mut places = Vec::new();
        let mut model = Vec::new();
        for (j, row) in rows.iter().enumerate() {
            let n = row.len() as f32;
            let bw = (inner - (n - 1.0) * gap) / n;
            for (i, b) in row.iter().enumerate() {
                let r = Rect {
                    x: frame.x + pad + i as f32 * (bw + gap),
                    y: frame.y + h - pad - buttons_h + j as f32 * (button_h + gap),
                    w: bw,
                    h: button_h,
                };
                model.push(Value::Struct(Struct::from_iter([
                    ("x".to_string(), num(r.x)),
                    ("y".into(), num(r.y)),
                    ("w".into(), num(r.w)),
                    ("h".into(), num(r.h)),
                    ("label".into(), Value::String(b.label.as_str().into())),
                    ("sub".into(), Value::String("".into())),
                    ("active".into(), Value::Bool(b.active)),
                    ("pressed".into(), Value::Bool(b.pressed)),
                ])));
                places.push((b.hit, r));
            }
        }
        for (name, v) in [
            ("cfgbox-x", frame.x),
            ("cfgbox-y", frame.y),
            ("cfgbox-w", frame.w),
            ("cfgbox-h", frame.h),
            ("cfgbox-pad", pad),
            ("cfgbox-text-h", text_h),
        ] {
            self.set(name, num(v));
        }
        self.set("cfgbox-title", Value::String(title.into()));
        self.set("cfgbox-text", Value::String(text.into()));
        self.config_box.model.set_vec(model);
        self.set("cfgbox-on", Value::Bool(true));
        places
    }
}
