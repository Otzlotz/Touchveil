//! The volume panel: fullscreen like the list of streams. The default output is a wide
//! slider at the top; below it every app that plays sound gets a tall column like on a
//! mixing desk (icon, name, what it plays, percent, slider, mute), then the other
//! outputs and, with `[volume] inputs`, what records. Sliders move relative to where the
//! finger came down (touching does not jump), a double tap sets 100 %, the columns
//! scroll sideways when there are more than fit. A `volume` widget in `master` mode is a
//! slider of the default output in the panel.

use super::view::num;
use super::{Overlay, Target};
use crate::config::{Kind, VolumeMode};
use crate::layout::Rect;
use crate::volume::{Channel, Class, Cmd};
use layer_shika::slint::{Image, ModelRc, VecModel};
use layer_shika::slint_interpreter::{Struct, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// A finger has to move this far (logical pixels) before it drags or scrolls.
const SLOP: f32 = 12.0;
/// Two taps on the same slider within this time set it to 100 %.
const DOUBLE_TAP: Duration = Duration::from_millis(350);
/// A value set by a finger is shown until PipeWire reports it, at most this long.
const HOLD: Duration = Duration::from_millis(1500);

/// What a finger touched in the volume panel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum VolHit {
    /// A slider (of node `id`).
    Track(u32),
    /// A mute button.
    Mute(u32),
    /// Elsewhere: moving sideways scrolls the columns.
    Area,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    /// Not moved past `SLOP` yet: may still become a tap.
    Undecided,
    Volume,
    Scroll,
}

#[derive(Clone, Copy, Debug)]
struct Drag {
    slot: u32,
    hit: VolHit,
    start: (f32, f32),
    /// Volume when the finger came down.
    from: f32,
    scroll_from: f32,
    mode: Mode,
    /// The slider lies (the master's), not stands.
    wide: bool,
    /// Length of the slider (logical pixels).
    len: f32,
}

/// A channel as shown, with its place in the window.
#[derive(Clone, Debug)]
struct Shown {
    ch: Channel,
    rect: Rect,
    wide: bool,
}

/// Places inside a column or the wide master band, relative to it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Geo {
    pub icon: Rect,
    /// Name and title.
    pub text: Rect,
    pub pct: Rect,
    pub track: Rect,
    pub mute: Rect,
}

/// Places in a standing column of `w` x `h`.
pub(super) fn column_geo(w: f32, h: f32, font: f32) -> Geo {
    let p = 10.0;
    let s = font * 2.4;
    let icon = Rect {
        x: (w - s) / 2.0,
        y: p,
        w: s,
        h: s,
    };
    let text = Rect {
        x: 6.0,
        y: icon.y + s + 6.0,
        w: (w - 12.0).max(1.0),
        h: font * 2.5,
    };
    let pct = Rect {
        x: 6.0,
        y: text.y + text.h + 4.0,
        w: (w - 12.0).max(1.0),
        h: font * 1.5,
    };
    let (mw, mh) = ((w - 2.0 * p).min(font * 5.0).max(1.0), font * 2.6);
    let mute = Rect {
        x: (w - mw) / 2.0,
        y: (h - p - mh).max(pct.y + pct.h + 30.0),
        w: mw,
        h: mh,
    };
    let tw = (font * 2.4).max(36.0).min(w - 2.0 * p);
    let ty = pct.y + pct.h + 8.0;
    let track = Rect {
        x: (w - tw) / 2.0,
        y: ty,
        w: tw,
        h: (mute.y - 10.0 - ty).max(20.0),
    };
    Geo {
        icon,
        text,
        pct,
        track,
        mute,
    }
}

/// Places in the wide band of the master (default output), `w` x `h`.
pub(super) fn wide_geo(w: f32, h: f32, font: f32) -> Geo {
    let p = 12.0;
    let s = (h - 2.0 * p).min(font * 2.6).max(1.0);
    let icon = Rect {
        x: p,
        y: (h - s) / 2.0,
        w: s,
        h: s,
    };
    let text = Rect {
        x: icon.x + s + 12.0,
        y: p,
        w: (font * 10.0).min(w * 0.25),
        h: h - 2.0 * p,
    };
    let (mw, mh) = (font * 5.0, (h - 2.0 * p).min(font * 2.6));
    let mute = Rect {
        x: w - p - mw,
        y: (h - mh) / 2.0,
        w: mw,
        h: mh,
    };
    let pw = font * 4.0;
    let pct = Rect {
        x: mute.x - 8.0 - pw,
        y: p,
        w: pw,
        h: h - 2.0 * p,
    };
    let th = (font * 2.2).max(32.0).min(h - 2.0 * p);
    let tx = text.x + text.w + 12.0;
    let track = Rect {
        x: tx,
        y: (h - th) / 2.0,
        w: (pct.x - 8.0 - tx).max(20.0),
        h: th,
    };
    Geo {
        icon,
        text,
        pct,
        track,
        mute,
    }
}

fn offset(r: Rect, by: Rect) -> Rect {
    Rect {
        x: r.x + by.x,
        y: r.y + by.y,
        ..r
    }
}

pub(super) struct VolView {
    /// The panel is shown.
    pub on: bool,
    /// Opened by the tray: ✕ closes the overlay.
    direct: bool,
    /// Latest list from PipeWire, or why there is none.
    listing: Option<Result<Vec<Channel>, String>>,
    master: Option<Shown>,
    cols: Vec<Shown>,
    scroll: f32,
    max_scroll: f32,
    images: HashMap<PathBuf, Option<Image>>,
    /// Volumes set by a finger that PipeWire has not reported yet.
    held: HashMap<u32, (f32, Instant)>,
    drag: Option<Drag>,
    last_tap: Option<(u32, Instant)>,
    pressed_mute: Option<u32>,
    /// Open the panel once the daemon has opened the overlay (tray).
    pub open_on_open: bool,
    model: Rc<VecModel<Value>>,
}

impl VolView {
    pub fn new() -> Self {
        Self {
            on: false,
            direct: false,
            listing: None,
            master: None,
            cols: Vec::new(),
            scroll: 0.0,
            max_scroll: 0.0,
            images: HashMap::new(),
            held: HashMap::new(),
            drag: None,
            last_tap: None,
            pressed_mute: None,
            open_on_open: false,
            model: Rc::new(VecModel::default()),
        }
    }

    pub fn install(&self, ui: &layer_shika::slint_interpreter::ComponentInstance) {
        let m = Value::Model(ModelRc::from(self.model.clone()));
        if let Err(e) = ui.set_property("vol-cols", m) {
            eprintln!("Property vol-cols: {e:?}");
        }
    }

    fn channels(&self) -> &[Channel] {
        match &self.listing {
            Some(Ok(l)) => l,
            _ => &[],
        }
    }

    /// The default output.
    pub fn master(&self) -> Option<&Channel> {
        self.channels()
            .iter()
            .find(|c| c.class == Class::Output && c.default)
    }

    /// Volume shown for a channel: the finger's, else PipeWire's.
    fn level(&self, c: &Channel) -> Option<f32> {
        match self.held.get(&c.id) {
            Some(&(v, t)) if t.elapsed() < HOLD => Some(v),
            _ => c.volume,
        }
    }
}

impl Overlay {
    /// Opens the volume panel. `direct`: from the tray (✕ then closes the overlay).
    pub(super) fn open_volume(&mut self, direct: bool) {
        self.sw_leave();
        if self.mirror_on {
            self.close_mirror();
        }
        self.close_overview();
        self.close_streams();
        self.close_pad();
        self.release_all();
        self.disarm_all();
        self.vol.on = true;
        self.vol.direct = direct;
        self.vol.scroll = 0.0;
        self.set("vol-on", Value::Bool(true));
        self.vol_layout();
        self.vol_want();
    }

    /// Hides the panel. Does nothing if it is not shown.
    pub(super) fn close_volume(&mut self) {
        if !self.vol.on {
            return;
        }
        self.vol.on = false;
        self.vol.drag = None;
        self.vol.pressed_mute = None;
        self.set("vol-on", Value::Bool(false));
        self.vol_want();
    }

    /// ✕ of the panel.
    pub(super) fn vol_close_button(&mut self) {
        if self.vol.direct {
            crate::link::send_to_daemon(&self.writer, touchveil_common::ToDaemon::Close);
        } else {
            self.close_volume();
        }
    }

    /// Indices of the `volume` widgets in `master` mode.
    fn master_widgets(&self) -> Vec<usize> {
        self.cfg
            .widget
            .iter()
            .enumerate()
            .filter(|(_, w)| {
                matches!(
                    w.kind,
                    Kind::Volume {
                        mode: VolumeMode::Master
                    }
                )
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// Connected to PipeWire only while the panel or a master slider is shown.
    pub(super) fn vol_want(&self) {
        let panel = self.open
            && !self.mirror_on
            && !self.ws.on
            && !self.st.on
            && !self.pad.on
            && !self.vol.on;
        let on = self.open && (self.vol.on || (panel && !self.master_widgets().is_empty()));
        self.volume.set_on(on);
    }

    pub(super) fn vol_listing(&mut self, l: Result<Vec<Channel>, String>) {
        if let Err(e) = &l {
            eprintln!("Volume: {e}");
        }
        let v = &mut self.vol;
        v.listing = Some(l);
        // PipeWire caught up with the finger (or the node is gone).
        let dragging = v.drag.and_then(|d| match d.hit {
            VolHit::Track(id) => Some(id),
            _ => None,
        });
        let now: HashMap<u32, Option<f32>> =
            v.channels().iter().map(|c| (c.id, c.volume)).collect();
        v.held.retain(|id, (val, t)| {
            let reported = now.get(id).copied().flatten();
            match reported {
                None if !now.contains_key(id) => false,
                Some(r) if (r - *val).abs() < 0.006 && dragging != Some(*id) => false,
                _ => t.elapsed() < HOLD || dragging == Some(*id),
            }
        });
        if self.vol.on {
            self.vol_layout();
        }
        for i in self.master_widgets() {
            self.sync(i);
        }
    }

    /// Positions of the master band and the columns, and the model for the UI.
    pub(super) fn vol_layout(&mut self) {
        let c = &self.cfg.volume;
        let font = self.cfg.theme.font_size;
        let pad = (font * 0.8).max(12.0);
        let full = self.vol_area();
        let mut area = full;
        let shows = |ch: &Channel| !c.exclude.iter().any(|p| ch.matches(p));
        let mut list: Vec<Channel> = self
            .vol
            .channels()
            .iter()
            .filter(|ch| shows(ch))
            .cloned()
            .collect();
        list.sort_by(|a, b| {
            let key = |c: &Channel| (c.class, !c.default, c.name.to_lowercase(), c.id);
            key(a).cmp(&key(b))
        });
        let master = list
            .iter()
            .position(|ch| ch.class == Class::Output && ch.default)
            .map(|i| list.remove(i));
        let band_h = (font * 4.2).max(72.0).min(area.h * 0.4);
        self.vol.master = master.map(|ch| {
            let rect = Rect { h: band_h, ..area };
            area.y += band_h + pad;
            area.h = (area.h - band_h - pad).max(1.0);
            Shown {
                ch,
                rect,
                wide: true,
            }
        });
        list.retain(|ch| match ch.class {
            Class::App => true,
            Class::Output => c.outputs,
            Class::Recorder | Class::Input => c.inputs,
        });
        let col_w = (font * 6.5).max(120.0).min(area.w);
        let gap = font;
        let n = list.len() as f32;
        let content = (n * col_w + (n - 1.0).max(0.0) * gap).max(0.0);
        let v = &mut self.vol;
        v.max_scroll = (content - area.w).max(0.0);
        v.scroll = v.scroll.clamp(0.0, v.max_scroll);
        let left = if content <= area.w {
            area.x + (area.w - content) / 2.0
        } else {
            area.x - v.scroll
        };
        v.cols = list
            .into_iter()
            .enumerate()
            .map(|(i, ch)| Shown {
                ch,
                rect: Rect {
                    x: left + i as f32 * (col_w + gap),
                    y: area.y,
                    w: col_w,
                    h: area.h,
                },
                wide: false,
            })
            .collect();
        for (name, val) in [
            ("vol-area-x", full.x),
            ("vol-area-y", full.y),
            ("vol-area-w", full.w),
            ("vol-area-h", full.h),
        ] {
            self.set(name, num(val));
        }
        let status = match &self.vol.listing {
            None => "Looking for sound …".to_string(),
            Some(Err(e)) => e.clone(),
            Some(Ok(_)) if self.vol.cols.is_empty() => "No app is playing sound.".into(),
            Some(Ok(_)) => String::new(),
        };
        self.set("vol-status", Value::String(status.into()));
        self.vol_model();
    }

    /// The UI's rows (master first) from the current state.
    fn vol_model(&mut self) {
        let shown: Vec<Shown> = self
            .vol
            .master
            .iter()
            .chain(self.vol.cols.iter())
            .cloned()
            .collect();
        for s in &shown {
            if let Some(p) = &s.ch.icon {
                self.vol
                    .images
                    .entry(p.clone())
                    .or_insert_with_key(|p| Image::load_from_path(p).ok());
            }
        }
        let rows: Vec<Value> = shown.iter().map(|s| self.vol_row(s)).collect();
        self.vol.model.set_vec(rows);
    }

    fn vol_row(&self, s: &Shown) -> Value {
        let font = self.cfg.theme.font_size;
        let maxv = self.cfg.volume.max as f32 / 100.0;
        let r = s.rect;
        let g = if s.wide {
            wide_geo(r.w, r.h, font)
        } else {
            column_geo(r.w, r.h, font)
        };
        let v = &self.vol;
        let level = v.level(&s.ch);
        let image =
            s.ch.icon
                .as_ref()
                .and_then(|p| v.images.get(p))
                .cloned()
                .flatten();
        let glyph = match s.ch.class {
            Class::App | Class::Recorder => 0,
            Class::Output => 1,
            Class::Input => 2,
        };
        let letter: String =
            s.ch.name
                .chars()
                .next()
                .unwrap_or('?')
                .to_uppercase()
                .collect();
        let sub = match s.ch.class {
            _ if !s.ch.title.is_empty() => s.ch.title.clone(),
            Class::Output if s.ch.default => "Default output".into(),
            Class::Output => "Output".into(),
            Class::Input if s.ch.default => "Default input".into(),
            Class::Input => "Input".into(),
            Class::Recorder => "Recording".into(),
            Class::App => String::new(),
        };
        let active = v
            .drag
            .is_some_and(|d| d.hit == VolHit::Track(s.ch.id) && d.mode == Mode::Volume);
        let pct = match level {
            Some(l) => format!("{:.0} %", l * 100.0),
            None => "…".into(),
        };
        let rect = |name: &str, r: Rect| {
            [
                (format!("{name}x"), num(r.x)),
                (format!("{name}y"), num(r.y)),
                (format!("{name}w"), num(r.w)),
                (format!("{name}h"), num(r.h)),
            ]
        };
        let mut fields: Vec<(String, Value)> = vec![
            ("x".into(), num(r.x - self.vol_area().x)),
            ("y".into(), num(r.y - self.vol_area().y)),
            ("w".into(), num(r.w)),
            ("h".into(), num(r.h)),
            ("wide".into(), Value::Bool(s.wide)),
            ("label".into(), Value::String(s.ch.name.as_str().into())),
            ("sub".into(), Value::String(sub.into())),
            ("glyph".into(), Value::Number(glyph.into())),
            ("letter".into(), Value::String(letter.into())),
            (
                "image".into(),
                Value::Image(image.clone().unwrap_or_default()),
            ),
            ("has-image".into(), Value::Bool(image.is_some())),
            (
                "level".into(),
                Value::Number(f64::from((level.unwrap_or(0.0) / maxv).clamp(0.0, 1.0))),
            ),
            // Where 100 % is on the slider (1 when the slider ends there).
            (
                "full".into(),
                Value::Number(f64::from((1.0 / maxv).min(1.0))),
            ),
            ("pct".into(), Value::String(pct.into())),
            ("muted".into(), Value::Bool(s.ch.mute)),
            (
                "mute-pressed".into(),
                Value::Bool(v.pressed_mute == Some(s.ch.id)),
            ),
            ("active".into(), Value::Bool(active)),
            ("default".into(), Value::Bool(s.ch.default)),
        ];
        fields.extend(rect("i", g.icon));
        fields.extend(rect("t", g.text));
        fields.extend(rect("p", g.pct));
        fields.extend(rect("k", g.track));
        fields.extend(rect("m", g.mute));
        Value::Struct(Struct::from_iter(fields))
    }

    /// The area the rows are placed in (the master band is in it, at the top).
    fn vol_area(&self) -> Rect {
        let font = self.cfg.theme.font_size;
        let pad = (font * 0.8).max(12.0);
        let head = self.layout.mirror_close;
        Rect {
            x: pad,
            y: head.y + head.h + pad,
            w: (self.size.0 - 2.0 * pad).max(1.0),
            h: (self.size.1 - head.y - head.h - 2.0 * pad).max(1.0),
        }
    }

    // ---------- Touch ----------

    pub(super) fn vol_target(&self, x: f32, y: f32) -> Target {
        if self.layout.mirror_close.contains(x, y) {
            return Target::MirrorClose;
        }
        let font = self.cfg.theme.font_size;
        let v = &self.vol;
        for s in v.master.iter().chain(v.cols.iter()) {
            if !s.rect.contains(x, y) {
                continue;
            }
            let g = if s.wide {
                wide_geo(s.rect.w, s.rect.h, font)
            } else {
                column_geo(s.rect.w, s.rect.h, font)
            };
            if offset(g.mute, s.rect).contains(x, y) {
                return Target::Vol(VolHit::Mute(s.ch.id));
            }
            // The slider takes touches a little beside it too.
            let k = offset(g.track, s.rect);
            let wider = Rect {
                x: k.x - 16.0,
                y: k.y - 16.0,
                w: k.w + 32.0,
                h: k.h + 32.0,
            };
            if wider.contains(x, y) {
                return Target::Vol(VolHit::Track(s.ch.id));
            }
        }
        Target::Vol(VolHit::Area)
    }

    fn vol_shown(&self, id: u32) -> Option<&Shown> {
        let v = &self.vol;
        v.master.iter().chain(v.cols.iter()).find(|s| s.ch.id == id)
    }

    pub(super) fn vol_down(&mut self, slot: u32, hit: VolHit, x: f32, y: f32) {
        // One finger at a time.
        if self.vol.drag.is_some() {
            return;
        }
        let font = self.cfg.theme.font_size;
        let (from, wide, len) = match hit {
            VolHit::Track(id) => match self.vol_shown(id) {
                Some(s) => {
                    let g = if s.wide {
                        wide_geo(s.rect.w, s.rect.h, font)
                    } else {
                        column_geo(s.rect.w, s.rect.h, font)
                    };
                    let len = if s.wide { g.track.w } else { g.track.h };
                    (self.vol.level(&s.ch).unwrap_or(0.0), s.wide, len.max(1.0))
                }
                None => return,
            },
            VolHit::Mute(id) => {
                self.vol.pressed_mute = Some(id);
                (0.0, false, 1.0)
            }
            VolHit::Area => (0.0, false, 1.0),
        };
        self.vol.drag = Some(Drag {
            slot,
            hit,
            start: (x, y),
            from,
            scroll_from: self.vol.scroll,
            mode: Mode::Undecided,
            wide,
            len,
        });
        self.vol_model();
    }

    pub(super) fn vol_move(&mut self, slot: u32, x: f32, y: f32) {
        let Some(mut d) = self.vol.drag.filter(|d| d.slot == slot) else {
            return;
        };
        let (dx, dy) = (x - d.start.0, y - d.start.1);
        if d.mode == Mode::Undecided {
            d.mode = match d.hit {
                VolHit::Track(_) if d.wide && dx.abs() > SLOP => Mode::Volume,
                VolHit::Track(_) if !d.wide && dy.abs() > SLOP && dy.abs() >= dx.abs() => {
                    Mode::Volume
                }
                VolHit::Track(_) | VolHit::Area if !d.wide && dx.abs() > SLOP => Mode::Scroll,
                VolHit::Mute(_) => {
                    let inside = self.vol_hit_at(x, y) == Some(d.hit);
                    let pressed = inside.then_some(d.hit).and_then(|h| match h {
                        VolHit::Mute(id) => Some(id),
                        _ => None,
                    });
                    if pressed != self.vol.pressed_mute {
                        self.vol.pressed_mute = pressed;
                        self.vol_model();
                    }
                    Mode::Undecided
                }
                _ => Mode::Undecided,
            };
        }
        self.vol.drag = Some(d);
        match (d.mode, d.hit) {
            (Mode::Volume, VolHit::Track(id)) => {
                let maxv = self.cfg.volume.max as f32 / 100.0;
                let moved = if d.wide { dx } else { -dy };
                let v = (d.from + moved / d.len * maxv).clamp(0.0, maxv);
                self.vol_set(id, (v * 100.0).round() / 100.0);
            }
            (Mode::Scroll, _) => {
                self.vol.scroll = (d.scroll_from - dx).clamp(0.0, self.vol.max_scroll);
                self.vol_layout();
            }
            _ => {}
        }
    }

    pub(super) fn vol_up(&mut self, slot: u32, x: f32, y: f32) {
        let Some(d) = self.vol.drag.filter(|d| d.slot == slot) else {
            return;
        };
        self.vol.drag = None;
        self.vol.pressed_mute = None;
        match (d.mode, d.hit) {
            (Mode::Undecided, VolHit::Mute(id)) if self.vol_hit_at(x, y) == Some(d.hit) => {
                let muted = self.vol_shown(id).is_some_and(|s| s.ch.mute);
                self.volume.send(Cmd::Mute(id, !muted));
            }
            (Mode::Undecided, VolHit::Track(id)) => {
                let now = Instant::now();
                let double = self
                    .vol
                    .last_tap
                    .is_some_and(|(i, t)| i == id && now.duration_since(t) < DOUBLE_TAP);
                if double {
                    self.vol.last_tap = None;
                    self.vol_set(id, 1.0);
                } else {
                    self.vol.last_tap = Some((id, now));
                }
            }
            _ => {}
        }
        self.vol_model();
    }

    /// What lies under (x, y) in the panel, if anything that reacts.
    fn vol_hit_at(&self, x: f32, y: f32) -> Option<VolHit> {
        match self.vol_target(x, y) {
            Target::Vol(h) => Some(h),
            _ => None,
        }
    }

    /// All fingers gone at once (closing, switching views).
    pub(super) fn vol_release(&mut self) {
        let had = self.vol.drag.take().is_some() | self.vol.pressed_mute.take().is_some();
        if had && self.vol.on {
            self.vol_model();
        }
    }

    /// Sets a volume (cubic, 1.0 = 100 %) and shows it right away.
    fn vol_set(&mut self, id: u32, v: f32) {
        self.vol.held.insert(id, (v, Instant::now()));
        self.volume.send(Cmd::Volume(id, v));
        if self.vol.on {
            self.vol_model();
        }
        for i in self.master_widgets() {
            self.sync(i);
        }
    }

    // ---------- The master slider widget ----------

    /// Value (0..1 of the slider) and text of a `volume` widget in `master` mode.
    pub(super) fn vol_widget(&self) -> (f64, String) {
        let maxv = self.cfg.volume.max as f32 / 100.0;
        match self.vol.master() {
            Some(c) => {
                let l = self.vol.level(c).unwrap_or(0.0);
                let text = if c.mute {
                    "muted".to_string()
                } else {
                    format!("{:.0} %", l * 100.0)
                };
                (f64::from((l / maxv).clamp(0.0, 1.0)), text)
            }
            None => (0.0, "–".into()),
        }
    }

    /// A finger on a master slider widget at panel x `px` (it jumps there, like the
    /// other sliders of the panel).
    pub(super) fn vol_widget_set(&mut self, i: usize, px: f32) {
        let Some(id) = self.vol.master().map(|c| c.id) else {
            return;
        };
        let r = self.wrect(i);
        let f = ((px - r.x) / r.w.max(1.0)).clamp(0.0, 1.0);
        let maxv = self.cfg.volume.max as f32 / 100.0;
        let v = (f * maxv * 100.0).round() / 100.0;
        if self.vol.master().and_then(|c| self.vol.level(c)) != Some(v) {
            self.vol_set(id, v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn column_places_do_not_overlap() {
        let g = column_geo(130.0, 600.0, 18.0);
        assert!(g.icon.y + g.icon.h <= g.text.y);
        assert!(g.text.y + g.text.h <= g.pct.y);
        assert!(g.pct.y + g.pct.h <= g.track.y);
        assert!(g.track.y + g.track.h <= g.mute.y);
        assert!(g.mute.y + g.mute.h <= 600.0);
        assert!(g.track.h > 300.0, "the slider gets the room: {}", g.track.h);
        // A short column still keeps a usable slider below the text.
        let short = column_geo(130.0, 200.0, 18.0);
        assert!(short.track.h >= 20.0);
    }

    #[test]
    fn wide_places_from_left_to_right() {
        let g = wide_geo(2400.0, 76.0, 18.0);
        assert!(g.icon.x + g.icon.w <= g.text.x);
        assert!(g.text.x + g.text.w <= g.track.x);
        assert!(g.track.x + g.track.w <= g.pct.x);
        assert!(g.pct.x + g.pct.w <= g.mute.x);
        assert!(g.mute.x + g.mute.w <= 2400.0);
        assert!(g.track.w > 1500.0);
    }
}
