//! Widget commands: read state, set sliders, trigger buttons and toggles.

use super::workspaces::Tab;
use super::{Msg, Overlay};
use crate::config::{Kind, Purpose, CONFIRM_WINDOW};
use crate::exec;
use crate::ticker::TICK;
use std::time::{Duration, Instant};

/// Smallest number of decimals that represents `step` exactly (0.25 -> 2, 0.5 -> 1).
fn decimals(step: f64) -> usize {
    (0..6)
        .find(|&d| {
            let scaled = step * 10f64.powi(d as i32);
            (scaled - scaled.round()).abs() < 1e-6
        })
        .unwrap_or(6)
}

/// Height of a switch's label above its bar, in font sizes (must match overlay.slint).
const LABEL_ROW: f32 = 1.6;

impl Overlay {
    // ---------- Commands ----------

    /// Reads state/value/display of a widget in the background.
    pub(super) fn read(&mut self, i: usize) {
        let w = &self.widget(i);
        let (cmd, timeout) = match &w.kind {
            Kind::Toggle { state: Some(c), .. }
            | Kind::Slider { value: Some(c), .. }
            | Kind::Switch { state: Some(c), .. } => (c.clone(), w.timeout(Purpose::Read)),
            Kind::Display { exec, .. } => (exec.clone(), w.timeout(Purpose::Display)),
            _ => return,
        };
        if self.wstate(i).busy {
            return;
        }
        self.wstate_mut(i).busy = true;
        let (tx, gen) = (self.tx.clone(), self.gen);
        std::thread::spawn(move || {
            let _ = tx.send(Msg::Read {
                gen,
                idx: i,
                res: Some(exec::output(&cmd, timeout)),
            });
        });
    }

    pub(super) fn on_read(&mut self, gen: u64, i: usize, res: Option<exec::Output>) {
        if gen != self.gen || !self.has_widget(i) {
            return; // result for an old config
        }
        self.wstate_mut(i).busy = false;
        if let Kind::Display { interval_ms, .. } = self.widget(i).kind {
            // Keep polling even after an error, otherwise the display would freeze.
            let every = Duration::from_millis(interval_ms.max(TICK.as_millis() as u64));
            self.wstate_mut(i).next_poll = Some(Instant::now() + every);
        }
        let (ok, out) = match res {
            None => return,
            Some(exec::Output::Done(ok, out)) => (ok, out),
            // Timeout or start error: displays show it, otherwise the state stays as is.
            Some(exec::Output::TimedOut | exec::Output::Failed) => {
                if let Kind::Display { .. } = self.widget(i).kind {
                    self.wstate_mut(i).text = "–".into();
                    self.sync(i);
                }
                return;
            }
        };
        match self.widget(i).kind {
            Kind::Toggle { .. } => self.wstate_mut(i).on = exec::truthy(ok, &out),
            Kind::Switch { ref cases, .. } => {
                self.wstate_mut(i).case = crate::config::match_case(cases, &out)
            }
            Kind::Slider { min, max, .. } => {
                if self.wstate(i).pressed_by.is_some() {
                    return; // finger takes precedence
                }
                if let Some(v) = exec::number(&out) {
                    self.wstate_mut(i).value = v.clamp(min, max);
                    self.wstate_mut(i).text = self.slider_text(i);
                }
            }
            Kind::Display { .. } => {
                self.wstate_mut(i).text = if out.is_empty() && !ok {
                    "–".into()
                } else {
                    out
                };
            }
            Kind::Button { .. }
            | Kind::Graph { .. }
            | Kind::Mirror { .. }
            | Kind::Workspaces { .. }
            | Kind::Windows { .. }
            | Kind::Scratchpad { .. }
            | Kind::Apps { .. }
            | Kind::Streams { .. }
            | Kind::Touchapps { .. }
            | Kind::Volume { .. }
            | Kind::Stream { .. } => {}
        }
        self.sync(i);
    }

    pub(super) fn slider_text(&self, i: usize) -> String {
        self.slider_text_of(i, self.wstate(i).value)
    }

    /// Text of slider `i` at `value`.
    pub(super) fn slider_text_of(&self, i: usize, value: f64) -> String {
        let Kind::Slider { step, unit, .. } = &self.widget(i).kind else {
            return String::new();
        };
        format!("{:.*}{unit}", decimals(*step), value)
    }

    pub(super) fn slider_set(&mut self, i: usize, x: f32) {
        let Kind::Slider {
            exec,
            min,
            max,
            step,
            ..
        } = &self.widget(i).kind
        else {
            return;
        };
        let r = self.wrect(i);
        let f = ((x - r.x) / r.w.max(1.0)).clamp(0.0, 1.0) as f64;
        let v = (min + f * (max - min) - min) / step;
        let v = (min + v.round() * step).clamp(*min, *max);
        if v == self.wstate(i).value {
            return;
        }
        let cmd = exec.replace("{value}", &format!("{:.*}", decimals(*step), v));
        self.wstate_mut(i).value = v;
        self.wstate_mut(i).text = self.slider_text(i);
        if let Some(worker) = &self.wstate(i).slider {
            worker.run(cmd);
        }
        self.sync(i);
    }

    /// Tap on a button or toggle.
    pub(super) fn activate(&mut self, i: usize) {
        // `confirm = true`: the first tap only asks for confirmation, the second one triggers.
        if self.widget(i).confirm {
            let now = Instant::now();
            let armed = self
                .wstate(i)
                .armed
                .is_some_and(|t| now < t + CONFIRM_WINDOW);
            self.wstate_mut(i).armed = (!armed).then_some(now);
            if !armed {
                return;
            }
        }
        let kind = self.widget(i).kind.clone();
        // Another full-screen view takes the place of the touch app under the panel.
        if self.tapps.panel_over() && kind.opens_view() {
            self.leave_app();
        }
        match kind {
            // Over a touch app: press the app's button.
            Kind::Button { send: Some(id), .. } => self.sov_send_press(id),
            Kind::Button { exec, close, .. } => {
                exec::spawn(&exec);
                // Widgets over a touch app never close the overlay.
                let panel = i < crate::config::OVERLAY_WIDGETS;
                if panel && close.unwrap_or(self.cfg.overlay.close_after_action) {
                    self.close_panel();
                }
            }
            Kind::Toggle { on, off, state } => {
                // If the previous command is still running, the tap does not count: otherwise
                // processes pile up behind a hanging command and the state becomes unclear.
                if self.wstate(i).busy {
                    return;
                }
                let now_on = !self.wstate(i).on;
                self.wstate_mut(i).on = now_on; // show immediately, then read the real state
                let cmd = if now_on { on } else { off };
                let w = &self.widget(i);
                let (act, read) = (w.timeout(Purpose::Toggle), w.timeout(Purpose::Read));
                let (tx, gen) = (self.tx.clone(), self.gen);
                self.wstate_mut(i).busy = true;
                std::thread::spawn(move || {
                    exec::status(&cmd, act);
                    let res = state.map(|s| exec::output(&s, read));
                    let _ = tx.send(Msg::Read { gen, idx: i, res });
                });
            }
            Kind::Switch { cases, state, .. } => {
                let Some(j) = self.wstate(i).pick.filter(|&j| j < cases.len()) else {
                    return;
                };
                // As with toggles: no new command while the last one still runs.
                if self.wstate(i).busy {
                    return;
                }
                self.wstate_mut(i).case = Some(j); // show at once, then read the real state
                let cmd = cases[j].exec.clone();
                let w = &self.widget(i);
                let (act, read) = (w.timeout(Purpose::Toggle), w.timeout(Purpose::Read));
                let (tx, gen) = (self.tx.clone(), self.gen);
                self.wstate_mut(i).busy = true;
                std::thread::spawn(move || {
                    if let Some(c) = cmd {
                        exec::status(&c, act);
                    }
                    let res = state.map(|s| exec::output(&s, read));
                    let _ = tx.send(Msg::Read { gen, idx: i, res });
                });
            }
            Kind::Mirror { output } => self.open_mirror(false, output.clone()),
            Kind::Workspaces {} => self.open_overview(false, Some(Tab::Workspaces)),
            Kind::Windows {} => self.open_overview(false, Some(Tab::Windows)),
            Kind::Streams {} => {
                self.st.apps = false;
                self.open_streams(false, true)
            }
            // Always the list: a touch app has no ← to get back to it.
            Kind::Touchapps {} => {
                self.st.apps = true;
                self.open_streams(false, false)
            }
            Kind::Stream { .. } => self.open_widget_stream(i),
            Kind::Scratchpad {} => self.open_pad(false),
            Kind::Apps {} => self.open_overview(false, Some(Tab::Apps)),
            Kind::Volume {
                mode: crate::config::VolumeMode::Panel,
            } => self.open_volume(false),
            // The master slider already set its value while dragging.
            Kind::Volume {
                mode: crate::config::VolumeMode::Master,
            } => {}
            // The slider already sent its value while dragging.
            Kind::Slider { .. } | Kind::Display { .. } | Kind::Graph { .. } => {}
        }
    }

    /// The segment bar of switch `i` within its tile `tile` (relative to the tile): the
    /// label goes on top in a tile of two or more rows, else on the left.
    pub(super) fn switch_bar(&self, i: usize, tile: crate::layout::Rect) -> crate::layout::Rect {
        let w = &self.widget(i);
        let font = self.cfg.theme.font_size;
        let pad = 8.0;
        let bar_h = (font * 2.2).min(tile.h - 2.0 * pad).max(1.0);
        let labelled = !w.label.is_empty();
        if labelled && w.h >= 2 {
            // Label and bar together, centered in the tile.
            let head = font * LABEL_ROW;
            let h = bar_h.min(tile.h - head - 2.0 * pad).max(1.0);
            return crate::layout::Rect {
                x: pad,
                y: ((tile.h - head - h) / 2.0).max(pad) + head,
                w: tile.w - 2.0 * pad,
                h,
            };
        }
        let left = if labelled {
            (tile.w * 0.35).min(font * 8.0) + 16.0
        } else {
            pad
        };
        crate::layout::Rect {
            x: left,
            y: (tile.h - bar_h) / 2.0,
            w: (tile.w - left - pad).max(1.0),
            h: bar_h,
        }
    }

    /// Segment of switch `i` at panel x `px` (clamped to the bar), if it is a switch.
    pub(super) fn switch_segment(&self, i: usize, px: f32) -> Option<usize> {
        let Kind::Switch { cases, .. } = &self.widget(i).kind else {
            return None;
        };
        if !self.has_widget(i) {
            return None;
        }
        let tile = self.wrect(i);
        let bar = self.switch_bar(i, tile);
        let n = cases.len().max(1);
        let f = ((px - tile.x - bar.x) / bar.w.max(1.0)).clamp(0.0, 0.9999);
        Some(((f * n as f32) as usize).min(n - 1))
    }

    /// Discard pending confirmations (`confirm`), e.g. when closing.
    pub(super) fn disarm_all(&mut self) {
        for i in self.live_widgets() {
            if self.wstate_mut(i).armed.take().is_some() {
                self.sync(i);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slider_decimals_match_step() {
        assert_eq!(decimals(1.0), 0);
        assert_eq!(decimals(5.0), 0);
        assert_eq!(decimals(0.5), 1);
        assert_eq!(decimals(0.25), 2);
        assert_eq!(decimals(0.05), 2);
        assert_eq!(decimals(0.125), 3);
        assert_eq!(format!("{:.*}", decimals(0.25), 0.75), "0.75");
    }
}
