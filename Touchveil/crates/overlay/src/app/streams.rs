//! Streams: the list of live pictures that other programs send through PipeWire, as
//! tiles with previews, and one of them fullscreen in the mirror view (zoom like the
//! mirror, ← back to the list, a button pauses, a swipe with `switch_fingers` fingers
//! shows the next stream). A `stream` widget shows one of them as a live tile in the
//! panel.

use super::view::{num, set_rows};
use super::{Overlay, Target};
use crate::config::Kind;
use crate::layout::WsGrid;
use crate::link::send_to_daemon;
use crate::mirror::Picture;
use crate::streams::{Source, Want};
use layer_shika::slint::{ComponentHandle, Image, ModelRc, VecModel};
use layer_shika::slint_interpreter::{Struct, Value};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;
use touchveil_common::ToDaemon;

/// A finger has to move this far (logical pixels) before it scrolls instead of tapping.
const SLOP: f32 = 12.0;

/// State of the list and the fullscreen stream.
pub(super) struct StView {
    /// The list is shown.
    pub on: bool,
    /// The list shows touch apps (`touchveil.mode = app`), not plain streams.
    pub apps: bool,
    /// Latest list from PipeWire (all streams), or why there is none.
    listing: Option<Result<Vec<Source>, String>>,
    /// The tiles as shown (filtered by [streams]).
    tiles: Vec<Source>,
    thumbs: HashMap<u32, Image>,
    /// Why a stream cannot be shown, until its next frame.
    errors: HashMap<u32, String>,
    /// Height / width of the tiles (from the first preview).
    aspect: Option<f32>,
    scroll: f32,
    grid: WsGrid,
    /// Tile under a finger that may still become a tap.
    pressed: Option<usize>,
    /// Stream shown fullscreen in the mirror view.
    pub live: Option<u32>,
    /// The fullscreen stream is paused (its last frame stays).
    pub paused: bool,
    /// Title and name of the stream shown last, to show it again on the next open.
    last: Option<(String, String)>,
    /// Show `last` as soon as the list arrives.
    resume: bool,
    /// Open the list once the daemon has opened the overlay (tray).
    pub open_on_open: bool,
    /// Open the list of touch apps once the daemon has opened the overlay (tray).
    pub apps_on_open: bool,
    model: Rc<VecModel<Value>>,
    /// Touches passed back to the program of the fullscreen stream.
    pub input: super::stream_input::StInput,
}

impl StView {
    pub fn new() -> Self {
        Self {
            on: false,
            apps: false,
            listing: None,
            tiles: Vec::new(),
            thumbs: HashMap::new(),
            errors: HashMap::new(),
            aspect: None,
            scroll: 0.0,
            grid: WsGrid::default(),
            pressed: None,
            live: None,
            paused: false,
            last: None,
            resume: false,
            open_on_open: false,
            apps_on_open: false,
            model: Rc::new(VecModel::default()),
            input: Default::default(),
        }
    }

    pub fn install(&self, ui: &layer_shika::slint_interpreter::ComponentInstance) {
        let m = Value::Model(ModelRc::from(self.model.clone()));
        if let Err(e) = ui.set_property("st-tiles", m) {
            eprintln!("Property st-tiles: {e:?}");
        }
    }

    fn sources(&self) -> &[Source] {
        match &self.listing {
            Some(Ok(l)) => l,
            _ => &[],
        }
    }

    /// Whether the list is there: `None` before the first one, or why there is none.
    pub(super) fn list_error(&self) -> Option<Result<(), &str>> {
        let l = self.listing.as_ref()?;
        Some(l.as_ref().map(|_| ()).map_err(|e| e.as_str()))
    }

    /// Every stream PipeWire lists (plain ones and touch apps, before any filter).
    pub(super) fn sources_all(&self) -> &[Source] {
        self.sources()
    }

    pub(super) fn source(&self, id: u32) -> Option<&Source> {
        self.sources().iter().find(|s| s.id == id)
    }

    /// The stream a `stream` widget shows: the first whose title or name matches.
    pub fn widget_source(&self, pattern: &str) -> Option<&Source> {
        self.sources().iter().find(|s| s.matches(pattern))
    }

    pub fn thumb(&self, id: u32) -> Option<&Image> {
        self.thumbs.get(&id)
    }
}

impl Overlay {
    /// Opens the list. From the mirror view, ✕ keeps behaving as it did there; from the
    /// panel it goes back to the panel. `resume`: show the stream shown last right away,
    /// if it is still there.
    pub(super) fn open_streams(&mut self, direct: bool, resume: bool) {
        if self.mirror_on {
            self.close_mirror();
        } else {
            self.mirror_direct = direct;
        }
        self.close_overview();
        self.close_pad();
        self.close_volume();
        self.release_all();
        self.disarm_all();
        let v = &mut self.st;
        v.on = true;
        v.pressed = None;
        v.resume = resume && v.last.is_some();
        self.set("st-on", Value::Bool(true));
        self.st_refresh();
        self.st_resume();
    }

    /// Hides the list (not the fullscreen stream). Does nothing if it is not shown.
    pub(super) fn close_streams(&mut self) {
        if !self.st.on {
            return;
        }
        self.st.on = false;
        self.st.pressed = None;
        self.st.resume = false;
        self.set("st-on", Value::Bool(false));
        self.st_want();
    }

    /// The panel is shown (not the mirror, the workspaces or the streams).
    fn panel_shown(&self) -> bool {
        self.open && !self.panel_covered()
    }

    /// Indices of the `stream` widgets.
    fn stream_widgets(&self) -> impl Iterator<Item = usize> + '_ {
        self.cfg
            .widget
            .iter()
            .enumerate()
            .filter(|(_, w)| matches!(w.kind, Kind::Stream { .. }))
            .map(|(i, _)| i)
    }

    /// Stream of widget `i`, if it is a `stream` widget and the stream is there.
    pub(super) fn widget_stream(&self, i: usize) -> Option<&Source> {
        match &self.cfg.widget.get(i)?.kind {
            Kind::Stream { source } => self.st.widget_source(source),
            _ => None,
        }
    }

    /// Tells the thread what is needed now.
    pub(super) fn st_want(&self) {
        let v = &self.st;
        let k = self.ui.window().scale_factor();
        let px = |w: f32, h: f32| ((w * k).ceil() as u32, (h * k).ceil() as u32);
        let mut thumbs: Vec<u32> = Vec::new();
        let mut size = (0, 0);
        if self.open && v.on {
            thumbs.extend(
                (0..v.tiles.len())
                    .filter(|&i| v.grid.near_view(i))
                    .map(|i| v.tiles[i].id),
            );
            if let Some(r) = v.grid.tiles.first() {
                size = px(r.w, r.h);
            }
        }
        let widgets: Vec<usize> = self.stream_widgets().collect();
        if self.panel_shown() {
            for i in widgets.iter().copied() {
                if let Some(s) = self.widget_stream(i) {
                    thumbs.push(s.id);
                }
                if let Some(r) = self.layout.widgets.get(i) {
                    let p = px(r.w, r.h);
                    size = (size.0.max(p.0), size.1.max(p.1));
                }
            }
        }
        // The touch app that the box asks for shows its preview there.
        if let Some((id, r)) = self.tapps.preview().filter(|_| self.open) {
            thumbs.push(id);
            let p = px(r.w, r.h);
            size = (size.0.max(p.0), size.1.max(p.1));
        }
        // The switcher over a touch app: a preview of every other one in view.
        if let Some((ids, r)) = self.sw.previews().filter(|_| self.open) {
            thumbs.extend(ids);
            let p = px(r.w, r.h);
            size = (size.0.max(p.0), size.1.max(p.1));
        }
        thumbs.sort_unstable();
        thumbs.dedup();
        let live = v.live.filter(|_| self.open && !v.paused);
        let c = &self.cfg.streams;
        // Widgets need the list to find their stream; touch apps that ask to be shown
        // are noticed while the overlay is closed too (only the list, no pictures).
        let on = (self.open
            && (v.on
                || v.live.is_some()
                || self.tapps.asking()
                || self.sw.on()
                || (self.panel_shown() && !widgets.is_empty())))
            || (c.app_mode && c.ask);
        self.streams.set(Want {
            on,
            thumbs,
            // Room for other shapes than the tile's (portrait streams).
            thumb_size: (size.0.max(1), size.1.max(1) * 2),
            thumb_every: Duration::from_secs_f32(1.0 / c.tile_fps),
            live,
            live_every: Duration::from_secs_f32(1.0 / c.fps as f32),
            dmabuf: c.dmabuf,
        });
        // The panel's master volume sliders come and go with the same views.
        self.vol_want();
    }

    /// The list or a preview changed, the window size or the scroll position: new tiles.
    pub(super) fn st_refresh(&mut self) {
        let c = &self.cfg.streams;
        let v = &mut self.st;
        let apps = v.apps;
        v.tiles = v
            .sources()
            .iter()
            .filter(|s| if apps { c.shows_app(s) } else { c.shows(s) })
            .cloned()
            .collect();
        // Alphabetical, so that tiles keep their place when streams come and go.
        v.tiles.sort_by(|a, b| {
            let key = |s: &Source| (s.title.to_lowercase(), s.id);
            key(a).cmp(&key(b))
        });
        let status = match &v.listing {
            None => "Looking for streams …".to_string(),
            Some(Err(e)) => e.clone(),
            Some(Ok(_)) if apps && v.tiles.is_empty() => "No touch apps. Programs that use the \
                 Touchveil SDK show up here (a PipeWire stream with the property \
                 touchveil.mode=app)."
                .into(),
            Some(Ok(all)) if v.tiles.is_empty() && !all.is_empty() => {
                "No streams to show ([streams] include, exclude, cameras).".into()
            }
            Some(Ok(_)) if v.tiles.is_empty() => "No streams. Programs send video through \
                 PipeWire, e.g.:\ngst-launch-1.0 videotestsrc ! pipewiresink mode=provide \
                 stream-properties=\"p,media.class=Video/Source,node.description=Test\""
                .into(),
            Some(Ok(_)) => String::new(),
        };
        self.set("st-status", Value::String(status.into()));
        let title = if apps { "Touch apps" } else { "Streams" };
        self.set("st-title", Value::String(title.into()));
        self.st_layout();
        self.st_want();
    }

    /// Positions of the tiles (after scrolling or a size change).
    pub(super) fn st_layout(&mut self) {
        let aspect = self.st.aspect.unwrap_or(9.0 / 16.0);
        let grid = WsGrid::compute(
            &self.cfg,
            &self.layout,
            self.size,
            self.st.tiles.len(),
            self.cfg.streams.columns,
            aspect,
            self.st.scroll,
        );
        self.st.scroll = self.st.scroll.clamp(0.0, grid.max_scroll);
        self.st.grid = grid;
        let a = self.st.grid.area;
        for (name, v) in [
            ("st-area-x", a.x),
            ("st-area-y", a.y),
            ("st-area-w", a.w),
            ("st-area-h", a.h),
        ] {
            self.set(name, num(v));
        }
        let rows: Vec<Value> = (0..self.st.tiles.len()).map(|i| self.st_tile(i)).collect();
        set_rows(&self.st.model, rows);
    }

    fn st_tile(&self, i: usize) -> Value {
        let v = &self.st;
        let s = &v.tiles[i];
        let r = v.grid.tiles[i];
        let a = v.grid.area;
        let image = v.thumbs.get(&s.id);
        let error = v.errors.get(&s.id);
        // Streams that take touches say so, touch apps that were left that they pause.
        let sub = match s.input {
            Some(_) if self.tapps.paused(s.id) && s.app.is_empty() => "paused".to_string(),
            Some(_) if self.tapps.paused(s.id) => format!("{} · paused", s.app),
            Some(_) if s.app.is_empty() => "touch".to_string(),
            Some(_) => format!("{} · touch", s.app),
            None => s.app.clone(),
        };
        let note = match (error, image) {
            (Some(e), _) => e.as_str(),
            (None, Some(_)) => "",
            (None, None) => "…",
        };
        Value::Struct(Struct::from_iter([
            // Relative to the scrolling area, which clips.
            ("x".to_string(), num(r.x - a.x)),
            ("y".into(), num(r.y - a.y)),
            ("w".into(), num(r.w)),
            ("h".into(), num(r.h)),
            ("label".into(), Value::String(s.title.as_str().into())),
            ("sub".into(), Value::String(sub.into())),
            ("note".into(), Value::String(note.into())),
            (
                "image".into(),
                Value::Image(image.cloned().unwrap_or_default()),
            ),
            ("has-image".into(), Value::Bool(image.is_some())),
            ("active".into(), Value::Bool(v.live == Some(s.id))),
            ("urgent".into(), Value::Bool(error.is_some())),
            ("pressed".into(), Value::Bool(v.pressed == Some(i))),
        ]))
    }

    pub(super) fn st_listing(&mut self, l: Result<Vec<Source>, String>) {
        if let Err(e) = &l {
            eprintln!("Streams: {e}");
        }
        let ids: Vec<u32> = match &l {
            Ok(list) => list.iter().map(|s| s.id).collect(),
            Err(_) => Vec::new(),
        };
        let v = &mut self.st;
        v.listing = Some(l);
        v.thumbs.retain(|id, _| ids.contains(id));
        v.errors.retain(|id, _| ids.contains(id));
        self.tapp_listing(&ids);
        // The fullscreen stream is gone: back to the list, or closed if a touch app was
        // opened by itself.
        if let Some(id) = self.st.live {
            if !ids.contains(&id) && self.mirror_on {
                if self.st.apps && self.mirror_direct {
                    send_to_daemon(&self.writer, ToDaemon::Close);
                } else {
                    self.open_streams(self.mirror_direct, false);
                }
                return;
            }
        }
        if self.st.on {
            self.st_refresh();
            self.st_resume();
        }
        self.sw_refresh();
        for i in self.stream_widgets().collect::<Vec<_>>() {
            self.sync(i);
        }
        self.st_want();
    }

    /// Opened with `resume`: show the stream shown last once it is listed.
    fn st_resume(&mut self) {
        if !self.st.resume || self.st.listing.is_none() {
            return;
        }
        self.st.resume = false;
        let Some((title, name)) = self.st.last.clone() else {
            return;
        };
        let found = self
            .st
            .tiles
            .iter()
            .find(|s| s.title == title && s.name == name)
            .map(|s| s.id);
        if let Some(id) = found {
            self.st_open_live(id);
        }
    }

    pub(super) fn st_thumbs(&mut self) {
        let new = self.streams.take_thumbs();
        if new.is_empty() {
            return;
        }
        for (id, f) in new {
            if self.st.aspect.is_none() && f.width() > 0 {
                self.st.aspect = Some(f.height() as f32 / f.width() as f32);
            }
            self.st.errors.remove(&id);
            self.st.thumbs.insert(id, Image::from_rgba8(f));
        }
        if self.st.on {
            self.st_layout();
        }
        if self.tapps.asking() {
            self.tapp_box();
        }
        if self.sw.on() {
            self.sw_render();
        }
        if self.panel_shown() {
            for i in self.stream_widgets().collect::<Vec<_>>() {
                self.sync(i);
            }
        }
    }

    pub(super) fn st_frame(&mut self) {
        let Some((id, f)) = self.streams.take_live() else {
            return;
        };
        if self.mirror_on && self.st.live == Some(id) && !self.st.paused {
            self.st.errors.remove(&id);
            self.show_picture(Picture::Pixels(f), None);
            self.st_input_size_changed();
        }
    }

    pub(super) fn st_error(&mut self, id: u32, e: String) {
        let title = self
            .st
            .source(id)
            .map_or(String::new(), |s| s.title.clone());
        eprintln!("Stream {id} ({title}): {e}");
        self.st.errors.insert(id, e.clone());
        if self.mirror_on && self.st.live == Some(id) {
            self.set("mirror-status", Value::String(e.into()));
            self.set("mirror-has-frame", Value::Bool(false));
        }
        if self.st.on {
            self.st_layout();
        }
    }

    /// Shows stream `id` fullscreen in the mirror view.
    pub(super) fn st_open_live(&mut self, id: u32) {
        let Some(src) = self.st.source(id).cloned() else {
            return;
        };
        self.sw_leave();
        // The previous stream's program loses its fingers.
        self.st_input_end();
        // Set first, so that the thread keeps its connection.
        self.st.live = Some(id);
        // ← leads back to the list this stream is in.
        self.st.apps = self.cfg.streams.is_app(&src);
        self.close_streams();
        self.close_overview();
        self.mirror.stop();
        self.viewport.set_max_zoom(self.cfg.mirror.max_zoom);
        self.viewport.reset();
        self.mirror_on = true;
        self.mirror_area = None; // no touches to a monitor
        self.send_map();
        self.st.paused = false;
        self.st.last = Some((src.title.clone(), src.name.clone()));
        let status = match self.st.errors.get(&id) {
            Some(e) => e.clone(),
            None => format!("Waiting for {} …", src.title),
        };
        self.set("mirror-on", Value::Bool(true));
        self.set("mirror-status", Value::String(status.into()));
        self.set("mirror-has-frame", Value::Bool(false));
        self.set("mirror-image", Value::Image(Image::default()));
        self.set("mirror-name", Value::String(src.title.as_str().into()));
        self.set("mirror-note", Value::String("".into()));
        if let Some(g) = &self.gpu {
            g.reset();
        }
        self.mirror_bar();
        self.st_want();
        self.st_input_sync_shown();
    }

    /// Next (`step` 1) or previous (-1) stream of the list, fullscreen.
    pub(super) fn st_switch(&mut self, step: i32) {
        let n = self.st.tiles.len();
        let Some(cur) = self.st.live else {
            return;
        };
        if n < 2 {
            return;
        }
        let at = self.st.tiles.iter().position(|s| s.id == cur).unwrap_or(0);
        let next = self.st.tiles[(at as i32 + step).rem_euclid(n as i32) as usize].id;
        self.st_open_live(next);
    }

    /// The pause button of the fullscreen stream.
    pub(super) fn st_toggle_pause(&mut self) {
        self.st.paused = !self.st.paused;
        let note = if self.st.paused { "Paused" } else { "" };
        self.set("mirror-note", Value::String(note.into()));
        self.mirror_bar();
        self.st_want();
    }

    /// Whether a swipe can switch streams (fullscreen, more than one listed).
    pub(super) fn st_can_swipe(&self) -> bool {
        self.st.live.is_some() && self.st.tiles.len() > 1 && !self.st_app_shown()
    }

    /// Texts of the mirror view's buttons while a stream is shown.
    pub(super) fn st_bar_texts(&self) -> (&'static str, &'static str) {
        (
            "←",
            if self.st.paused {
                "▶ Play"
            } else {
                "⏸ Pause"
            },
        )
    }

    /// A tap on a `stream` widget: that stream fullscreen, or the list if it is not there.
    pub(super) fn open_widget_stream(&mut self, i: usize) {
        match self.widget_stream(i).map(|s| s.id) {
            Some(id) => {
                self.mirror_direct = false;
                self.release_all();
                self.disarm_all();
                self.st_open_live(id);
            }
            None => self.open_streams(false, false),
        }
    }

    // ---------- Touch ----------

    pub(super) fn st_target(&self, x: f32, y: f32) -> Target {
        if self.layout.mirror_close.contains(x, y) {
            Target::MirrorClose
        } else {
            Target::StGrid {
                start: (x, y),
                scroll: self.st.scroll,
                moved: false,
            }
        }
    }

    pub(super) fn st_down(&mut self, x: f32, y: f32) {
        // Only the first finger can tap.
        if self.st.pressed.is_none() && self.touches.is_empty() {
            self.st.pressed = self.st.grid.tile_at(x, y);
            if self.st.pressed.is_some() {
                self.st_layout();
            }
        }
    }

    /// A finger moved on the grid: past `SLOP` it scrolls (and is no tap any more).
    pub(super) fn st_move(&mut self, slot: u32, x: f32, y: f32) {
        let Some(t) = self.touches.get_mut(&slot) else {
            return;
        };
        let Target::StGrid {
            start,
            scroll,
            moved,
        } = &mut t.target
        else {
            return;
        };
        let dy = y - start.1;
        if !*moved && (dy.abs() > SLOP || (x - start.0).abs() > SLOP) {
            *moved = true;
        }
        if !*moved {
            return;
        }
        self.st.scroll = (*scroll - dy).clamp(0.0, self.st.grid.max_scroll);
        self.st.pressed = None;
        self.st_layout();
        self.st_want();
    }

    pub(super) fn st_up(&mut self, target: Target, x: f32, y: f32) {
        let Target::StGrid { moved, .. } = target else {
            return;
        };
        let pressed = self.st.pressed.take();
        if moved {
            return;
        }
        match pressed {
            Some(i) if self.st.grid.tile_at(x, y) == Some(i) => {
                let id = self.st.tiles[i].id;
                self.st_open_live(id);
            }
            Some(_) => self.st_layout(),
            None => {}
        }
    }

    /// All fingers gone at once (closing, switching views).
    pub(super) fn st_release(&mut self) {
        if self.st.pressed.take().is_some() && self.st.on {
            self.st_layout();
        }
    }

    /// ← in the fullscreen stream: back to the list.
    pub(super) fn st_back(&mut self) {
        self.open_streams(self.mirror_direct, false);
    }
}
