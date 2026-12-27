//! Rendering: write theme, layout and widget state into the Slint properties.

use super::{Overlay, WState, CONFIG_WARNING};
use crate::config::{Color, Config, HintStyle, Kind, Purpose};
use crate::contrast;
use crate::exec;
use crate::fog;
use crate::layout::Layout;
use crate::layout::Rect;
use crate::link::send_to_daemon;
use crate::workspaces::appicon;
use layer_shika::slint::{
    self, ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel,
};
use layer_shika::slint_interpreter::{Struct, Value};
use std::time::Instant;
use touchveil_common::{Edge, ToDaemon};

/// Stands for "no color given" in the rows for Slint.
const NO_COLOR: Color = Color([0; 4]);

pub(super) fn color(c: Color) -> Value {
    let [r, g, b, a] = c.0;
    Value::from(slint::Color::from_argb_u8(a, r, g, b))
}

pub(super) fn num(v: f32) -> Value {
    Value::Number(v as f64)
}

/// Puts `rows` into `model`, passing on only the rows that changed. Slint then keeps its
/// items instead of building all of them again, as after `set_vec`; that is only needed
/// for another number of rows.
pub(super) fn set_rows(model: &VecModel<Value>, rows: Vec<Value>) {
    if model.row_count() != rows.len() {
        model.set_vec(rows);
        return;
    }
    for (i, row) in rows.into_iter().enumerate() {
        if model.row_data(i).as_ref() != Some(&row) {
            model.set_row_data(i, row);
        }
    }
}

impl Overlay {
    pub(super) fn set(&self, name: &str, v: Value) {
        if let Err(e) = self.ui.set_property(name, v) {
            eprintln!("Property {name}: {e:?}");
        }
    }

    /// Window size in logical pixels (that is what Slint uses too).
    pub(super) fn window_size(&self) -> (f32, f32) {
        let win = self.ui.window();
        let s = win.size();
        let k = win.scale_factor();
        (s.width as f32 / k, s.height as f32 / k)
    }

    // ---------- Config ----------

    pub(super) fn reload(&mut self) {
        match self.watched.poll() {
            None => {}
            Some(Ok(cfg)) => {
                self.unwarn(CONFIG_WARNING);
                self.apply_config(cfg);
                send_to_daemon(&self.writer, ToDaemon::Reload);
            }
            Some(Err(e)) => {
                eprintln!("Config: {e}");
                let text = format!("Config error, previous settings stay active:\n{e}");
                self.warn(CONFIG_WARNING, &text);
            }
        }
    }

    pub(super) fn apply_config(&mut self, cfg: Config) {
        let old_rows = self.cfg.apps.rows;
        self.cfg = cfg;
        // Keep the rows chosen with + / - unless the config changes them.
        if self.cfg.apps.rows != old_rows {
            self.apps.set_rows(self.cfg.apps.rows);
        }
        let streams = self.cfg.streams.tray;
        let touchapps = self.cfg.streams.touchapps_tray && self.cfg.streams.app_mode;
        let volume = self.cfg.volume.tray;
        let pad = self.cfg.scratchpad.tray;
        let shot = self.cfg.scratchpad.screenshot_tray;
        self.tray.update(move |t| {
            t.screenshot = shot;
            t.streams = streams;
            t.touchapps = touchapps;
            t.volume = volume;
            t.pad = pad;
        });
        self.bind_outputs();
        if let Some(b) = &self.binder {
            let o = &self.cfg.overlay;
            // Not to a guess: normal touches would land on the wrong monitor.
            let bind = o.bind_touchscreen && !self.monitor_guessed;
            b.set_touchscreen(bind.then(|| self.monitor.clone()));
        }
        self.sync_veil();
        if self.cfg.overlay.edge_hint != HintStyle::Fog {
            self.fog_clock.stop();
            self.set("fog-on", Value::Bool(false));
            self.set("fog-back-on", Value::Bool(false));
        }
        self.fog.invalidate();
        self.icons.borrow_mut().clear();
        self.icon_colors.borrow_mut().clear();
        self.gen += 1;
        self.gestures_config();
        self.graphs_config();
        self.states = (0..self.cfg.widget.len())
            .map(|i| self.new_state(i))
            .collect();
        self.sov_config();

        let t = &self.cfg.theme;
        let o = &self.cfg.overlay;
        for (name, v) in [
            ("panel-color", color(t.panel)),
            ("dim", num(t.dim)),
            ("dim-color", color(t.dim_color)),
            ("text-color", color(t.text)),
            ("muted-color", color(t.muted)),
            ("widget-color", color(t.widget)),
            ("pressed-color", color(t.pressed)),
            ("accent-color", color(t.accent)),
            ("border-color", color(t.border)),
            ("border-w", num(t.border_width)),
            ("radius", num(t.radius)),
            ("font-size", num(t.font_size)),
            ("pad", num(t.padding)),
            ("anim", Value::Number(t.animation_ms as f64)),
            ("shadow-color", color(t.shadow)),
            ("raised", num(t.raised)),
            ("heading", Value::String(o.title.as_str().into())),
            ("has-close", Value::Bool(o.close_button)),
            ("has-edit", Value::Bool(o.edit_button)),
            ("show-touches", Value::Bool(o.show_touches)),
        ] {
            self.set(name, v);
        }

        // The gallery's tiles point into the folders of the config: rebuild them before
        // the layout below draws them.
        self.apps_items();
        self.model.set_vec(Vec::new());
        self.size = (0.0, 0.0);
        self.relayout();
        // [streams] ask may keep the list of streams connected while closed.
        self.st_want();
    }

    /// Runtime state of widget `i` as it starts.
    pub(super) fn new_state(&self, i: usize) -> WState {
        let w = self.widget(i);
        let mut s = match w.kind {
            Kind::Slider { min, .. } => WState {
                value: min,
                slider: Some(exec::Coalescer::new(w.timeout(Purpose::Slider))),
                ..WState::default()
            },
            _ => WState::default(),
        };
        match &w.kind {
            Kind::Slider { .. } => s.text = self.slider_text_of(i, s.value),
            Kind::Switch {
                cases,
                state: None,
                initial: Some(init),
            } => s.case = crate::config::match_case(cases, init),
            _ => {}
        }
        s
    }

    /// Mirror devices to bind in Hyprland: the configured monitors and those that a
    /// workspace was moved to.
    pub(super) fn bind_outputs(&self) {
        if let Some(b) = &self.binder {
            let m = &self.cfg.mirror;
            b.set(if m.bind {
                m.outputs
                    .iter()
                    .chain(&self.ws.extra_outputs)
                    .cloned()
                    .collect()
            } else {
                Vec::new()
            });
        }
    }

    /// Recompute the layout when the window size has changed.
    pub(super) fn relayout(&mut self) {
        let size = self.window_size();
        if size == self.size || size.0 <= 1.0 {
            return;
        }
        self.size = size;
        self.layout = Layout::compute(&self.cfg, size.0, size.1);
        if self.sheet_shown() {
            self.layout.open_sheet(&self.cfg);
        }
        if self.tapps.asking() {
            self.tapp_box();
        }
        self.config_box_draw();
        self.mirror_box_draw();
        self.sw_layout();
        let l = &self.layout;
        for (name, v) in [
            ("panel-x", l.panel.x),
            ("panel-y", l.panel.y),
            ("panel-w", l.panel.w),
            ("panel-h", l.panel.h),
            ("slide-x", l.slide.0),
            ("slide-y", l.slide.1),
        ] {
            self.set(name, num(v));
        }
        self.set("header-h", num(l.header_h));
        let m = l.mirror_close;
        for (name, v) in [
            ("mclose-x", m.x),
            ("mclose-y", m.y),
            ("mclose-w", m.w),
            ("mclose-h", m.h),
            ("mswitch-x", l.mirror_switch.x),
            ("mswitch-y", l.mirror_switch.y),
            ("mswitch-w", l.mirror_switch.w),
            ("mswitch-h", l.mirror_switch.h),
        ] {
            self.set(name, num(v));
        }
        let c = l.close.unwrap_or_default();
        for (name, v) in [
            ("close-x", c.x),
            ("close-y", c.y),
            ("close-w", c.w),
            ("close-h", c.h),
        ] {
            self.set(name, num(v));
        }
        let e = l.edit.unwrap_or_default();
        for (name, v) in [
            ("edit-x", e.x),
            ("edit-y", e.y),
            ("edit-w", e.w),
            ("edit-h", e.h),
        ] {
            self.set(name, num(v));
        }
        let b = l.leave.unwrap_or_default();
        for (name, v) in [
            ("leave-x", b.x),
            ("leave-y", b.y),
            ("leave-w", b.w),
            ("leave-h", b.h),
        ] {
            self.set(name, num(v));
        }
        let rows: Vec<Value> = (0..self.states.len()).map(|i| self.row(i)).collect();
        self.model.set_vec(rows);
        self.sov_layout();
        self.edit_render();
        self.hint_geometry();
        self.warn_layout();
        self.viewport.set_screen(size);
        self.apply_view();
        self.mirror_bar();
        if self.ws.on {
            self.ws_layout();
            self.ws_want();
        }
        if self.pad.on {
            self.pad_layout();
            self.pad_render();
        }
        if self.vol.on {
            self.vol_layout();
        }
    }

    /// Position of the edge hint: a strip as wide as the start zone of the gesture,
    /// for corners a glow around the corner.
    fn hint_geometry(&self) {
        let (w, h) = self.size;
        let strip = self.cfg.gesture.strip_width;
        let corner = |cx: f32, cy: f32| (4, strip * 3.0 * w.max(h), cx, cy);
        let (dir, thick, cx, cy) = match self.cfg.gesture.edge {
            Edge::Left => (0, strip * w, 0.0, 0.0),
            Edge::Right => (1, strip * w, 0.0, 0.0),
            Edge::Top => (2, strip * h, 0.0, 0.0),
            Edge::Bottom => (3, strip * h, 0.0, 0.0),
            Edge::TopLeft => corner(0.0, 0.0),
            Edge::TopRight => corner(w, 0.0),
            Edge::BottomLeft => corner(0.0, h),
            Edge::BottomRight => corner(w, h),
        };
        self.set("hint-dir", Value::Number(f64::from(dir)));
        for (name, v) in [("hint-thick", thick), ("hint-cx", cx), ("hint-cy", cy)] {
            self.set(name, num(v));
        }
    }

    /// Show the edge hint at the finger position (normalized) or hide it. Only while the
    /// overlay is closed; while dragging, the glow fades out as the panel comes in and the
    /// fog turns into the wall that the panel comes out of.
    pub(super) fn set_hint(&mut self, at: Option<(f32, f32)>) {
        let style = self.cfg.overlay.edge_hint;
        let at = at.filter(|_| style != HintStyle::Off && !self.open);
        let at = at.map(|(x, y)| {
            self.relayout();
            self.to_window(x, y)
        });
        if style == HintStyle::Fog {
            let shape = self.fog_shape();
            self.fog.set_hint(at, &shape);
            self.fog_start();
            return;
        }
        if let Some((x, y)) = at {
            self.set("hint-x", num(x));
            self.set("hint-y", num(y));
        }
        self.set("hint-on", Value::Bool(at.is_some()));
    }

    /// Blur behind the overlay only while it is open. Closed, the edge hint's fog would
    /// otherwise get a blurred, hard-edged patch of desktop behind it: Hyprland blurs
    /// wherever the surface is more than `ignore_alpha` opaque, with a sharp border.
    pub(super) fn sync_veil(&self) {
        if let Some(b) = &self.binder {
            b.set_veil(self.cfg.overlay.veil_blur && self.open);
        }
    }

    // ---------- Fog ----------

    fn fog_shape(&self) -> fog::Shape {
        let t = &self.cfg.theme;
        let [r, g, b, _] = t.fog.0;
        fog::Shape {
            edge: self.cfg.gesture.edge,
            w: self.size.0,
            h: self.size.1,
            strip: self.cfg.gesture.strip_width,
            color: [r, g, b],
            density: t.fog_density,
        }
    }

    /// A full-screen view lies over the panel (and hides it).
    pub(super) fn panel_covered(&self) -> bool {
        self.mirror_on || self.ws.on || self.st.on || self.pad.on || self.vol.on || self.sw.alone()
    }

    /// Where the panel is right now: Slint animates `shown`, so read it back.
    /// Covered by a full-screen view, there is no panel for the fog to follow.
    fn fog_panel(&self) -> fog::Panel {
        if self.panel_covered() {
            return fog::Panel::default();
        }
        let get = |name: &str| self.ui.get_property(name).ok();
        let shown = match get("shown") {
            Some(Value::Number(v)) => v as f32,
            _ => 0.0,
        };
        let dragging = matches!(get("dragging"), Some(Value::Bool(true)));
        let l = &self.layout;
        fog::Panel {
            shown,
            dragging,
            open: self.open,
            rect: Rect {
                x: l.panel.x + l.slide.0 * (1.0 - shown),
                y: l.panel.y + l.slide.1 * (1.0 - shown),
                ..l.panel
            },
        }
    }

    /// Run the fog's frames (only with `edge_hint = "fog"`); they stop by themselves.
    pub(super) fn fog_start(&self) {
        if self.cfg.overlay.edge_hint == HintStyle::Fog {
            self.fog_clock.start();
        }
    }

    /// A full-screen view opened or closed: the fog has to follow, even though it has
    /// stopped drawing. Otherwise the still haze of the open panel stays where the panel
    /// was, e.g. on the desktop after closing from the app gallery.
    pub(super) fn fog_follow_views(&mut self) {
        let covered = self.panel_covered();
        if covered != self.fog_covered {
            self.fog_covered = covered;
            self.fog.invalidate();
            self.fog_start();
        }
    }

    pub(super) fn fog_frame(&mut self) {
        self.fog_clock.done();
        if std::mem::take(&mut self.fog_skip) {
            return;
        }
        let started = Instant::now();
        let panel = self.fog_panel();
        self.fog.step(Instant::now(), &panel);
        if !self.fog.moving(&panel) {
            self.fog_clock.stop();
            if self.fog.clear(&panel) {
                self.set("fog-on", Value::Bool(false));
                self.set("fog-back-on", Value::Bool(false));
            }
            return;
        }
        let shape = self.fog_shape();
        let frame = self.fog.render(&shape, &panel);
        let (w, h) = frame.as_ref().map_or((0, 0), |f| f.size);
        let (front, back) = frame.map_or((None, None), |f| (f.front, f.back));
        // Front fog above the panel, haze behind it.
        for (layer, on, px) in [
            ("fog-image", "fog-on", front),
            ("fog-back-image", "fog-back-on", back),
        ] {
            let shown = px.is_some();
            if let Some(px) = px {
                let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(&px, w, h);
                self.set(layer, Value::Image(Image::from_rgba8(buf)));
            }
            self.set(on, Value::Bool(shown));
        }
        // Slow machine or huge window: half the frame rate rather than a stuck panel.
        self.fog_skip = started.elapsed() > crate::ticker::FRAME / 2;
    }

    /// Data of a widget for Slint.
    pub(super) fn row(&self, i: usize) -> Value {
        let w = self.widget(i);
        let s = self.wstate(i);
        let r = self.wrect(i);
        let panel = i < crate::config::OVERLAY_WIDGETS;
        let hidden = self.edit_hidden(i);
        let (r, dragged) = self.edit_rect(i, if hidden { Rect::default() } else { r });
        let (kind, value) = match w.kind {
            Kind::Button { .. } => (0, 0.0),
            Kind::Toggle { .. } => (1, 0.0),
            Kind::Slider { min, max, .. } => (2, ((s.value - min) / (max - min)).clamp(0.0, 1.0)),
            Kind::Display { .. } => (3, 0.0),
            Kind::Graph { .. } => (5, 0.0),
            Kind::Switch { .. } => (6, 0.0),
            // Look like buttons.
            Kind::Mirror { .. }
            | Kind::Workspaces { .. }
            | Kind::Windows { .. }
            | Kind::Scratchpad { .. }
            | Kind::Apps { .. }
            | Kind::Streams { .. }
            | Kind::Touchapps { .. } => (0, 0.0),
            Kind::Stream { .. } => (4, 0.0),
            Kind::Volume {
                mode: crate::config::VolumeMode::Panel,
            } => (0, 0.0),
            // A slider of the default output.
            Kind::Volume {
                mode: crate::config::VolumeMode::Master,
            } => (2, self.vol_widget().0),
        };
        let master_text;
        // A stream widget shows the stream's latest preview.
        let stream = self.widget_stream(i);
        let image = match &w.icon {
            Some(icon) => self.widget_icon(icon),
            None => stream.and_then(|s| self.st.thumb(s.id)).cloned(),
        };
        let text = match (&w.kind, stream) {
            (Kind::Stream { .. }, None) => "not there",
            (Kind::Stream { .. }, Some(_)) if image.is_none() => "…",
            (
                Kind::Volume {
                    mode: crate::config::VolumeMode::Master,
                },
                _,
            ) => {
                master_text = self.vol_widget().1;
                master_text.as_str()
            }
            _ => s.text.as_str(),
        };
        // Waiting for the second tap (`confirm`): say what to do.
        let label = if s.armed.is_some() {
            "Tap again"
        } else if w.label.is_empty() && image.is_none() {
            // An icon that is missing: better its name than an empty tile.
            w.icon.as_deref().unwrap_or_default()
        } else {
            w.label.as_str()
        };
        let (lines, plot) = match kind {
            5 => self.graph_lines(i, r),
            6 => (super::graphs::empty_lines(), self.switch_bar(i, r)),
            _ => (super::graphs::empty_lines(), Rect::default()),
        };
        let cases: Vec<Value> = match &w.kind {
            Kind::Switch { cases, .. } => cases
                .iter()
                .map(|c| {
                    Value::Struct(Struct::from_iter([
                        ("label".to_string(), Value::String(c.label.as_str().into())),
                        (
                            "accent".into(),
                            color(c.accent.or(w.accent).unwrap_or(self.cfg.theme.accent)),
                        ),
                    ]))
                })
                .collect(),
            _ => Vec::new(),
        };
        let index = |v: Option<usize>| Value::Number(v.map_or(-1.0, |v| v as f64));
        Value::Struct(Struct::from_iter([
            ("lines".to_string(), lines),
            ("indicator".into(), Value::Bool(w.indicator)),
            (
                "cases".into(),
                Value::Model(ModelRc::new(VecModel::from(cases))),
            ),
            ("active".into(), index(s.case)),
            (
                "pick".into(),
                index(s.pick.filter(|_| s.pressed_by.is_some())),
            ),
            ("plot-x".into(), num(plot.x)),
            ("plot-y".into(), num(plot.y)),
            ("plot-w".into(), num(plot.w)),
            ("plot-h".into(), num(plot.h)),
            ("kind".into(), Value::Number(kind as f64)),
            ("hidden".into(), Value::Bool(hidden)),
            ("editing".into(), Value::Bool(panel && self.edit_movable(i))),
            ("dragged".into(), Value::Bool(dragged)),
            ("invalid".into(), Value::Bool(self.edit_invalid(i))),
            ("x".into(), num(r.x)),
            ("y".into(), num(r.y)),
            ("w".into(), num(r.w)),
            ("h".into(), num(r.h)),
            ("label".into(), Value::String(label.into())),
            ("icon-color".into(), color(w.icon_color.unwrap_or(NO_COLOR))),
            ("font-size".into(), num(w.label_size(&self.cfg.theme))),
            ("text".into(), Value::String(text.into())),
            ("has-image".into(), Value::Bool(image.is_some())),
            ("image".into(), Value::Image(image.unwrap_or_default())),
            ("value".into(), Value::Number(value)),
            ("on".into(), Value::Bool(s.on)),
            ("pressed".into(), Value::Bool(s.pressed_by.is_some())),
            ("armed".into(), Value::Bool(s.armed.is_some())),
            (
                "accent".into(),
                color(w.accent.unwrap_or(self.cfg.theme.accent)),
            ),
        ]))
    }

    /// The picture of a widget's `icon`, looked up and loaded once per config.
    fn widget_icon(&self, spec: &str) -> Option<Image> {
        if let Some(known) = self.icons.borrow().get(spec) {
            return known.clone();
        }
        let image = match appicon::widget_icon(&appicon::data_dirs(), spec) {
            None => {
                eprintln!(
                    "icon = \"{spec}\": not found (a name in the icon theme, or the full path \
                     of a PNG or SVG)"
                );
                None
            }
            Some(p) => match Image::load_from_path(&p) {
                Ok(i) => Some(i),
                Err(_) => {
                    eprintln!("icon = \"{spec}\": cannot read {}", p.display());
                    None
                }
            },
        };
        self.icons
            .borrow_mut()
            .insert(spec.to_string(), image.clone());
        image
    }

    /// Contrast of an icon with its tile if that is low; `tint`: its `icon_color`.
    pub(super) fn low_contrast(&self, icon: &str, tint: Option<Color>) -> Option<f32> {
        let image = self.widget_icon(icon)?;
        let average = *self
            .icon_colors
            .borrow_mut()
            .entry(icon.to_string())
            .or_insert_with(|| {
                let px = image.to_rgba8()?;
                contrast::average(px.as_slice().iter().map(|p| [p.r, p.g, p.b, p.a]))
            });
        Some(contrast::with_tile(tint.or(average)?, &self.cfg.theme)).filter(|c| *c < contrast::LOW)
    }

    /// Pass only the changed row to Slint.
    pub(super) fn sync(&self, i: usize) {
        if i >= crate::config::OVERLAY_WIDGETS {
            self.sov_sync(i);
        } else if i < self.model.row_count() {
            self.model.set_row_data(i, self.row(i));
        }
    }

    /// A finger is moving the panel: follow without delay.
    pub(super) fn follow(&self, p: f64) {
        self.set_progress(p, true);
    }

    /// Glide to the target (opening, closing, snapping back), duration from `theme.animation_ms`.
    pub(super) fn glide_to(&self, p: f64) {
        self.set_progress(p, false);
    }

    fn set_progress(&self, p: f64, dragging: bool) {
        // `dragging` first: Slint reads the animation duration when `progress` changes.
        self.set("dragging", Value::Bool(dragging));
        self.set("progress", Value::Number(p.clamp(0.0, 1.0)));
    }

    /// Like `follow` and `glide_to`, for the panel itself: over a touch app it moves on its
    /// own, and the app's picture stays.
    pub(super) fn move_panel(&self, p: f64, dragging: bool) {
        if self.tapps.panel_over() {
            self.set("over-dragging", Value::Bool(dragging));
            self.set("over-progress", Value::Number(p.clamp(0.0, 1.0)));
        } else {
            self.set_progress(p, dragging);
        }
    }

    pub(super) fn push_touches(&self) {
        if !self.cfg.overlay.show_touches {
            return;
        }
        let xy: Vec<Value> = self
            .touches
            .values()
            .flat_map(|t| [num(t.x), num(t.y)])
            .collect();
        self.set("touch-count", Value::Number(self.touches.len() as f64));
        self.set("touches", Value::Model(ModelRc::new(VecModel::from(xy))));
    }
}

/// A widget row for Slint with every field at its default (see `WidgetData`).
pub(super) fn blank_row() -> Struct {
    let none = |v: f32| num(v);
    Struct::from_iter([
        ("kind".to_string(), Value::Number(0.0)),
        ("x".into(), none(0.0)),
        ("y".into(), none(0.0)),
        ("w".into(), none(0.0)),
        ("h".into(), none(0.0)),
        ("label".into(), Value::String("".into())),
        ("icon-color".into(), color(NO_COLOR)),
        ("font-size".into(), none(0.0)),
        ("text".into(), Value::String("".into())),
        ("value".into(), Value::Number(0.0)),
        ("on".into(), Value::Bool(false)),
        ("pressed".into(), Value::Bool(false)),
        ("armed".into(), Value::Bool(false)),
        ("accent".into(), color(Color([0, 0, 0, 0xff]))),
        ("image".into(), Value::Image(Default::default())),
        ("has-image".into(), Value::Bool(false)),
        ("lines".into(), super::graphs::empty_lines()),
        ("plot-x".into(), none(0.0)),
        ("plot-y".into(), none(0.0)),
        ("plot-w".into(), none(0.0)),
        ("plot-h".into(), none(0.0)),
        ("indicator".into(), Value::Bool(true)),
        (
            "cases".into(),
            Value::Model(ModelRc::new(VecModel::<Value>::default())),
        ),
        ("active".into(), Value::Number(-1.0)),
        ("pick".into(), Value::Number(-1.0)),
        ("hidden".into(), Value::Bool(false)),
        ("editing".into(), Value::Bool(false)),
        ("dragged".into(), Value::Bool(false)),
        ("invalid".into(), Value::Bool(false)),
    ])
}
