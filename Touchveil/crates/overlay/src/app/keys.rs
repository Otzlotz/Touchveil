//! Keys while the overlay has the keyboard (a scratchpad text box, a field of the
//! layout editor or the name of an app folder), including the repeat of held keys (`crate::keyrepeat`).

use super::{Msg, Overlay};
use crate::keyrepeat::{self, Held, Repeater};
use crate::scratchpad::clip::{self, Clip, Want};
use layer_shika::calloop::channel::Sender;
use std::sync::{Arc, Mutex};

/// Warning: nothing could be pasted into a field.
const PASTE_WARNING: &str = "paste";

pub(super) struct Keys {
    held: Held,
    repeater: Repeater,
    /// Number of the current hold (`Repeater::start`).
    gen: u64,
    /// Hyprland's rate and delay, read in the background when the keyboard is taken.
    hyprland: Arc<Mutex<Option<(u32, u32)>>>,
    /// Number of the field being typed into, so that a late paste does not end up in
    /// another one.
    field: u64,
    /// The clipboard is being read for this field.
    pasting: bool,
}

impl Keys {
    pub(super) fn new(tx: Sender<Msg>) -> Self {
        Self {
            held: Held::default(),
            repeater: Repeater::new(tx),
            gen: 0,
            hyprland: Arc::default(),
            field: 0,
            pasting: false,
        }
    }
}

impl Overlay {
    /// A key went down.
    pub(super) fn key_down(&mut self, key: &str, ctrl: bool) {
        self.type_key(key, ctrl);
        let k = &mut self.keys;
        if self.pad.keyboard && self.cfg.keyboard.repeat && k.held.press(key, ctrl) {
            let (rate, delay) = self.repeat_timing();
            self.keys.gen = self.keys.repeater.start(rate, delay);
        } else if self.keys.held.key.is_none() {
            self.keys.repeater.stop();
        }
    }

    /// A key went up.
    pub(super) fn key_up(&mut self, key: &str) {
        if self.keys.held.release(key) {
            self.keys.repeater.stop();
        }
    }

    /// The repeater says it is time to type the held key again.
    pub(super) fn key_repeat(&mut self, gen: u64) {
        self.keys.repeater.taken();
        if gen != self.keys.gen || !self.pad.keyboard {
            return;
        }
        if let Some((key, ctrl)) = self.keys.held.key.clone() {
            self.type_key(&key, ctrl);
        }
    }

    /// The overlay takes the keyboard (`on`) or gives it back: no key is held any more.
    pub(super) fn keys_focus(&mut self, on: bool) {
        self.keys.held.stop();
        self.keys.repeater.stop();
        self.keys.field += 1;
        self.keys.pasting = false;
        let cfg = &self.cfg.keyboard;
        if on && cfg.repeat && (cfg.repeat_rate == 0 || cfg.repeat_delay == 0) {
            // Read again each time, so a changed Hyprland setting applies without restart.
            let slot = self.keys.hyprland.clone();
            std::thread::spawn(move || {
                if let Some(v) = keyrepeat::hyprland() {
                    *slot.lock().unwrap() = Some(v);
                }
            });
        }
    }

    /// Repeats per second and delay in ms: `[keyboard]`, else Hyprland, else its defaults.
    fn repeat_timing(&self) -> (u32, u32) {
        let cfg = &self.cfg.keyboard;
        let hypr = *self.keys.hyprland.lock().unwrap();
        let (hr, hd) = hypr.unwrap_or((keyrepeat::DEFAULT_RATE, keyrepeat::DEFAULT_DELAY_MS));
        let rate = if cfg.repeat_rate > 0 {
            cfg.repeat_rate
        } else {
            hr
        };
        let delay = if cfg.repeat_delay > 0 {
            cfg.repeat_delay
        } else {
            hd
        };
        (rate, delay)
    }

    /// Ctrl+V in a field of the layout editor or the name of an app folder: reads the
    /// clipboard in the background (`Msg::FieldClip`).
    pub(super) fn field_paste(&mut self) {
        if self.keys.pasting {
            return;
        }
        self.keys.pasting = true;
        let (tx, field) = (self.tx.clone(), self.keys.field);
        std::thread::spawn(move || {
            let _ = tx.send(Msg::FieldClip(field, clip::get(Want::Text)));
        });
    }

    /// The clipboard's text for field number `field`.
    pub(super) fn field_clip(&mut self, field: u64, res: Result<Clip, String>) {
        if field != self.keys.field {
            return; // typing there has ended
        }
        self.keys.pasting = false;
        match res {
            Ok(Clip::Text(text)) => {
                self.unwarn(PASTE_WARNING);
                if self.sheet_typing() {
                    self.sheet_paste(&text);
                } else if self.apps_typing() {
                    self.apps_paste(&text);
                }
            }
            Ok(Clip::Image(_)) => {} // only text was asked for
            Err(e) => self.warn(PASTE_WARNING, &e),
        }
    }

    /// Applies one key to whatever is typed into.
    fn type_key(&mut self, key: &str, ctrl: bool) {
        if self.sheet_typing() {
            self.sheet_key(key, ctrl);
        } else if self.apps_typing() {
            self.apps_key(key, ctrl);
        } else {
            self.pad_key(key, ctrl);
        }
    }
}
