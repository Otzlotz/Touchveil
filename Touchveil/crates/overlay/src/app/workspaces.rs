//! Overview of all workspaces or all windows (two tabs) as tiles with previews. One
//! finger scrolls, a tap picks one. The app gallery (apps.rs) is a view of its own in the
//! same frame, without the tabs: only its widget opens it.
//!
//! A workspace shown on a monitor opens the mirror of that monitor; any other opens a
//! live view of it (view only: it is on no monitor, so touches cannot reach it). The live
//! view's switch button lists the monitors; picking one moves the workspace there, shows
//! it, and the mirror of that monitor takes over (with touch).
//!
//! A window opens its live view (or, with `[windows] tap = "switch"`, is focused right
//! away, like Alt+Tab). Its switch button lists the monitors: its own focuses it there,
//! another one moves it there. Then the mirror of that monitor takes over; on the
//! touchscreen itself the overlay closes, the window is right there.

use super::view::num;
use super::{Overlay, Target};
use crate::config::{WinOrder, WinTap, WsMode};
use crate::layout::{Rect, WsGrid};
use crate::link::send_to_daemon;
use crate::mirror::Picture;
use crate::workspaces::{FocusWindow, Listing, Pic, Previews, Show, Want, WinInfo};
use layer_shika::slint::{ComponentHandle, Image, Model, ModelRc, VecModel};
use layer_shika::slint_interpreter::{Struct, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use touchveil_common::ToDaemon;

/// A finger has to move this far (logical pixels) before it scrolls instead of tapping.
const SLOP: f32 = 12.0;

/// What the overview's frame shows: one of its two tabs, or the app gallery (no tabs).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tab {
    Workspaces,
    Windows,
    Apps,
}

impl Tab {
    /// The tabs in the header.
    const TABS: [Tab; 2] = [Tab::Workspaces, Tab::Windows];
}

/// A tile: what it shows, and what a tap picks.
#[derive(Clone, Debug, PartialEq)]
struct Tile {
    pic: Pic,
    label: String,
    /// Small, next to the label: monitor or workspace.
    sub: String,
    /// Shown on its monitor (workspace) or focused (window).
    active: bool,
    urgent: bool,
    icon: Option<PathBuf>,
}

/// State of the overview and the live view.
pub(super) struct WsView {
    /// The overview is shown.
    pub on: bool,
    tab: Tab,
    /// The overview's tab shown last (never the gallery): ▦ in the mirror opens it.
    last: Tab,
    /// Latest list from the compositor, or why there is none.
    listing: Option<Result<Listing, String>>,
    /// The tiles as shown (filtered and sorted list).
    tiles: Vec<Tile>,
    thumbs: HashMap<Pic, Image>,
    /// App icons by path (`None`: could not be loaded).
    icons: HashMap<PathBuf, Option<Image>>,
    /// Height / width of the previews (from the first one).
    aspect: Option<f32>,
    scroll: f32,
    pub grid: WsGrid,
    /// Tile under a finger that may still become a tap.
    pressed: Option<usize>,
    /// Tab under a finger.
    tab_pressed: Option<usize>,
    /// Live view of this workspace or window in the mirror view.
    pub live: Option<Pic>,
    /// The live view's monitor menu is open.
    pub menu: bool,
    /// Monitors in the menu, the workspace's own first.
    menu_outputs: Vec<String>,
    menu_pressed: Option<usize>,
    model: Rc<VecModel<Value>>,
    menu_model: Rc<VecModel<Value>>,
    /// Monitors a workspace was moved to, whose mirror devices need binding too.
    pub extra_outputs: Vec<String>,
}

impl WsView {
    pub fn new() -> Self {
        Self {
            on: false,
            tab: Tab::Workspaces,
            last: Tab::Workspaces,
            listing: None,
            tiles: Vec::new(),
            thumbs: HashMap::new(),
            icons: HashMap::new(),
            aspect: None,
            scroll: 0.0,
            grid: WsGrid::default(),
            pressed: None,
            tab_pressed: None,
            live: None,
            menu: false,
            menu_outputs: Vec::new(),
            menu_pressed: None,
            model: Rc::new(VecModel::default()),
            menu_model: Rc::new(VecModel::default()),
            extra_outputs: Vec::new(),
        }
    }

    pub fn install(&self, ui: &layer_shika::slint_interpreter::ComponentInstance) {
        for (name, m) in [("ws-tiles", &self.model), ("mmenu", &self.menu_model)] {
            if let Err(e) = ui.set_property(name, Value::Model(ModelRc::from(m.clone()))) {
                eprintln!("Property {name}: {e:?}");
            }
        }
    }

    pub fn tab(&self) -> Tab {
        self.tab
    }

    pub fn listing_ref(&self) -> Option<&Result<Listing, String>> {
        self.listing.as_ref()
    }

    fn listing(&self) -> Option<&Listing> {
        match &self.listing {
            Some(Ok(l)) => Some(l),
            _ => None,
        }
    }

    fn window(&self, key: u32) -> Option<&WinInfo> {
        self.listing()?.windows.iter().find(|w| w.key == key)
    }

    /// Name of a workspace or title of a window, and its monitor; `None` if it is gone.
    fn describe(&self, pic: Pic) -> Option<(String, Option<String>)> {
        let l = self.listing()?;
        match pic {
            Pic::Ws(k) => {
                let w = l.workspaces.iter().find(|w| w.key == k)?;
                Some((w.name.clone(), w.output.clone()))
            }
            Pic::Win(k) => {
                let w = l.windows.iter().find(|w| w.key == k)?;
                Some((window_label(w), w.output.clone()))
            }
        }
    }
}

fn window_label(w: &WinInfo) -> String {
    if w.title.is_empty() {
        w.app_id.clone()
    } else {
        w.title.clone()
    }
}

/// Window tiles in the configured order.
fn window_tiles(l: &Listing, order: WinOrder) -> Vec<Tile> {
    let mut wins: Vec<&WinInfo> = l.windows.iter().collect();
    // Position of a window's workspace in the (sorted) workspace list.
    let ws_pos = |w: &WinInfo| {
        w.workspace
            .as_ref()
            .and_then(|n| l.workspaces.iter().position(|x| &x.name == n))
            .unwrap_or(usize::MAX)
    };
    match order {
        // Stable: windows without history keep the order they appeared in.
        WinOrder::Recent => wins.sort_by_key(|w| w.recent.unwrap_or(u32::MAX)),
        WinOrder::Workspace => wins.sort_by_key(|w| ws_pos(w)),
    }
    wins.into_iter()
        .map(|w| Tile {
            pic: Pic::Win(w.key),
            label: window_label(w),
            sub: w.workspace.clone().unwrap_or_default(),
            active: w.recent == Some(0),
            urgent: false,
            icon: w.icon.clone(),
        })
        .collect()
}

impl Overlay {
    /// Opens the overview. From the mirror (or its live view), ✕ keeps behaving as it did
    /// there; from the panel it goes back to the panel.
    /// `tab`: which one to show (`None`: the overview's tab shown last, not the gallery).
    pub(super) fn open_overview(&mut self, direct: bool, tab: Option<Tab>) {
        let t = tab.unwrap_or(self.ws.last);
        if t != self.ws.tab {
            self.ws.tab = t;
            self.ws.scroll = 0.0;
        }
        if t != Tab::Apps {
            self.ws.last = t;
        }
        if self.mirror_on {
            self.close_mirror();
        } else {
            self.mirror_direct = direct;
        }
        self.close_streams();
        self.close_volume();
        self.release_all();
        self.disarm_all();
        let v = &mut self.ws;
        v.on = true;
        v.pressed = None;
        v.tab_pressed = None;
        // Alt+Tab: the order of the moment of opening.
        if v.tab == Tab::Windows {
            v.scroll = 0.0;
        }
        self.set("ws-on", Value::Bool(true));
        self.ws_refresh();
        if self.ws.tab == Tab::Apps {
            self.apps_open();
        }
    }

    /// A tab was tapped.
    fn ws_set_tab(&mut self, tab: Tab) {
        if self.ws.tab != tab {
            self.ws.tab = tab;
            self.ws.last = tab;
            self.ws.scroll = 0.0;
            self.ws.pressed = None;
            self.ws_refresh();
        }
    }

    /// Hides the overview (not the live view). Does nothing if it is not shown.
    pub(super) fn close_overview(&mut self) {
        if !self.ws.on {
            return;
        }
        self.ws.on = false;
        self.ws.pressed = None;
        self.ws.tab_pressed = None;
        self.set("ws-on", Value::Bool(false));
        self.apps_closed();
        self.ws_want();
        self.st_want(); // the panel's stream widgets may be visible again
    }

    /// The list or a preview changed, the window size or the scroll position: new tiles.
    pub(super) fn ws_refresh(&mut self) {
        let special = self.cfg.workspaces.special;
        let order = self.cfg.windows.order;
        let v = &mut self.ws;
        let tab = v.tab;
        v.tiles = match (&v.listing, tab) {
            (Some(Ok(l)), Tab::Workspaces) => l
                .workspaces
                .iter()
                .filter(|w| special || !w.hidden)
                .map(|w| Tile {
                    pic: Pic::Ws(w.key),
                    label: w.name.clone(),
                    sub: w.output.clone().unwrap_or_default(),
                    active: w.active,
                    urgent: w.urgent,
                    icon: None,
                })
                .collect(),
            (Some(Ok(l)), Tab::Windows) => window_tiles(l, order),
            // The apps have their own view (apps.rs).
            _ => Vec::new(),
        };
        // App icons, loaded once.
        for t in &v.tiles {
            if let Some(p) = &t.icon {
                if !v.icons.contains_key(p) {
                    let img = Image::load_from_path(p).ok();
                    v.icons.insert(p.clone(), img);
                }
            }
        }
        let (what, missing) = match (tab, v.listing.as_ref()) {
            (Tab::Workspaces, Some(Ok(l))) => ("workspaces", l.no_workspaces.clone()),
            (Tab::Windows, Some(Ok(l))) => ("windows", l.no_windows.clone()),
            (Tab::Workspaces, _) => ("workspaces", None),
            (Tab::Windows, _) => ("windows", None),
            (Tab::Apps, _) => ("apps", None),
        };
        let status = match &v.listing {
            _ if tab == Tab::Apps => String::new(),
            None => format!("Loading {what} …"),
            Some(Err(e)) => e.clone(),
            Some(Ok(_)) if missing.is_some() => missing.unwrap_or_default(),
            Some(Ok(_)) if v.tiles.is_empty() => format!("No {what}."),
            Some(Ok(_)) => String::new(),
        };
        self.set("ws-status", Value::String(status.into()));
        // 0 and 1: the tabs; 2: the gallery (the frame shows no tabs then).
        let index = Tab::TABS.iter().position(|t| *t == tab).unwrap_or(2);
        self.set("ws-tab", Value::Number(index as f64));
        self.ws_layout();
        self.ws_want();
    }

    /// Positions of the tiles (after scrolling or a size change).
    pub(super) fn ws_layout(&mut self) {
        let aspect = self.ws.aspect.unwrap_or(9.0 / 16.0);
        let columns = match self.ws.tab {
            Tab::Workspaces | Tab::Apps => self.cfg.workspaces.columns,
            Tab::Windows => self.cfg.windows.columns,
        };
        let grid = WsGrid::compute(
            &self.cfg,
            &self.layout,
            self.size,
            self.ws.tiles.len(),
            columns,
            aspect,
            self.ws.scroll,
        );
        self.ws.scroll = self.ws.scroll.clamp(0.0, grid.max_scroll);
        self.ws.grid = grid;
        let a = self.ws.grid.area;
        for (name, v) in [
            ("ws-area-x", a.x),
            ("ws-area-y", a.y),
            ("ws-area-w", a.w),
            ("ws-area-h", a.h),
        ] {
            self.set(name, num(v));
        }
        let t = self.ws.grid.tabs;
        for (name, v) in [
            ("ws-tab-y", t[0].y),
            ("ws-tab-h", t[0].h),
            ("ws-tab-w", t[0].w),
            ("ws-tab0-x", t[0].x),
            ("ws-tab1-x", t[1].x),
        ] {
            self.set(name, num(v));
        }
        self.set(
            "ws-tab-pressed",
            Value::Number(self.ws.tab_pressed.map_or(-1.0, |i| i as f64)),
        );
        let previews = match &self.ws.listing {
            Some(Ok(l)) => l.previews,
            _ => Previews::None,
        };
        let rows: Vec<Value> = (0..self.ws.tiles.len())
            .map(|i| self.ws_tile(i, previews))
            .collect();
        self.ws.model.set_vec(rows);
        if self.ws.on && self.ws.tab == Tab::Apps {
            self.apps_layout();
        }
    }

    fn ws_tile(&self, i: usize, previews: Previews) -> Value {
        let w = &self.ws.tiles[i];
        let r = self.ws.grid.tiles[i];
        let a = self.ws.grid.area;
        let image = self.ws.thumbs.get(&w.pic);
        let icon = w
            .icon
            .as_ref()
            .and_then(|p| self.ws.icons.get(p).cloned().flatten());
        let window_previews = self.ws.listing().is_some_and(|l| l.window_previews);
        // Without a picture the tile says why.
        let note = match (image, w.pic, previews) {
            (Some(_), _, _) => "",
            (None, Pic::Win(_), _) if window_previews => "…",
            (None, Pic::Win(_), _) => "no preview",
            (None, _, Previews::All) => "…",
            (None, _, Previews::Shown) if w.active => "…",
            (None, _, _) => "no preview",
        };
        Value::Struct(Struct::from_iter([
            // Relative to the scrolling area, which clips.
            ("x".to_string(), num(r.x - a.x)),
            ("y".into(), num(r.y - a.y)),
            ("w".into(), num(r.w)),
            ("h".into(), num(r.h)),
            ("label".into(), Value::String(w.label.as_str().into())),
            ("sub".into(), Value::String(w.sub.as_str().into())),
            ("has-icon".into(), Value::Bool(icon.is_some())),
            ("icon".into(), Value::Image(icon.unwrap_or_default())),
            ("window".into(), Value::Bool(matches!(w.pic, Pic::Win(_)))),
            ("note".into(), Value::String(note.into())),
            (
                "image".into(),
                Value::Image(image.cloned().unwrap_or_default()),
            ),
            ("has-image".into(), Value::Bool(image.is_some())),
            ("active".into(), Value::Bool(w.active)),
            ("urgent".into(), Value::Bool(w.urgent)),
            ("pressed".into(), Value::Bool(self.ws.pressed == Some(i))),
        ]))
    }

    /// Tells the thread which pictures are needed now.
    pub(super) fn ws_want(&self) {
        let v = &self.ws;
        let c = &self.cfg.workspaces;
        let k = self.ui.window().scale_factor();
        let thumbs: Vec<Pic> = if v.on {
            (0..v.tiles.len())
                .filter(|&i| v.grid.near_view(i))
                .map(|i| v.tiles[i].pic)
                .collect()
        } else {
            Vec::new()
        };
        let windows_shown = v.on && v.tab == Tab::Windows;
        // The gallery shows which apps run, and what is on each workspace.
        let apps_shown = v.on && v.tab == Tab::Apps;
        let refresh = if windows_shown {
            self.cfg.windows.refresh_every()
        } else {
            c.refresh_every()
        };
        let size = v.grid.tiles.first().map_or((0, 0), |r| {
            ((r.w * k).ceil() as u32, (r.h * k).ceil() as u32)
        });
        let want = Want {
            on: v.on || v.live.is_some(),
            windows: windows_shown || apps_shown || matches!(v.live, Some(Pic::Win(_))),
            thumbs,
            // Room for wider monitors than the tile's shape.
            thumb_size: (size.0, size.1 * 2),
            refresh,
            everything: c.mode == WsMode::Everything,
            live: v.live,
            fps: self.cfg.mirror.fps,
        };
        self.workspaces.set(want);
    }

    pub(super) fn ws_listing(&mut self, l: Result<Listing, String>) {
        if let Err(e) = &l {
            eprintln!("Workspaces: {e}");
        }
        self.ws.listing = Some(l);
        // The live view's workspace or window is gone: back to the overview.
        if let Some(pic) = self.ws.live {
            if self.ws.describe(pic).is_none() && self.mirror_on {
                self.mirror_left();
                return;
            }
            self.ws_menu_sync();
            self.mirror_bar();
        }
        if let Some(Ok(l)) = &self.ws.listing {
            let windows = l.windows.clone();
            self.apps_windows(&windows);
        }
        if self.ws.on {
            self.ws_refresh();
        }
    }

    pub(super) fn ws_thumbs(&mut self) {
        let new = self.workspaces.take_thumbs();
        if new.is_empty() {
            return;
        }
        for (key, f) in new {
            // Tiles have the shape of a monitor (windows are fitted in).
            if self.ws.aspect.is_none() && f.width() > 0 && matches!(key, Pic::Ws(_)) {
                self.ws.aspect = Some(f.height() as f32 / f.width() as f32);
            }
            self.ws.thumbs.insert(key, Image::from_rgba8(f));
        }
        if self.ws.on {
            self.ws_layout();
        }
    }

    pub(super) fn ws_frame(&mut self) {
        let Some((key, f)) = self.workspaces.take_live() else {
            return;
        };
        if self.mirror_on && self.ws.live == Some(key) {
            self.show_picture(Picture::Pixels(f), None);
        }
    }

    // ---------- Touch ----------

    pub(super) fn ws_target(&self, x: f32, y: f32) -> Target {
        if self.layout.mirror_close.contains(x, y) {
            Target::MirrorClose
        } else if self.ws.tab == Tab::Apps {
            self.apps_target(x, y)
        } else if let Some(i) = self.ws.grid.tab_at(x, y) {
            Target::WsTab(i)
        } else {
            Target::WsGrid {
                start: (x, y),
                scroll: self.ws.scroll,
                moved: false,
            }
        }
    }

    pub(super) fn ws_down(&mut self, x: f32, y: f32) {
        // Only the first finger can tap.
        if self.ws.pressed.is_none() && self.touches.is_empty() {
            self.ws.pressed = self.ws.grid.tile_at(x, y);
            if self.ws.pressed.is_some() {
                self.ws_layout();
            }
        }
    }

    /// A finger moved on the grid: past `SLOP` it scrolls (and is no tap any more).
    pub(super) fn ws_move(&mut self, slot: u32, x: f32, y: f32) {
        let Some(t) = self.touches.get_mut(&slot) else {
            return;
        };
        let Target::WsGrid {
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
        let to = (*scroll - dy).clamp(0.0, self.ws.grid.max_scroll);
        self.ws.pressed = None;
        if to != self.ws.scroll {
            self.ws.scroll = to;
        }
        self.ws_layout();
        self.ws_want();
    }

    pub(super) fn ws_up(&mut self, target: Target, x: f32, y: f32) {
        let Target::WsGrid { moved, .. } = target else {
            return;
        };
        let pressed = self.ws.pressed.take();
        if moved {
            return;
        }
        match pressed {
            Some(i) if self.ws.grid.tile_at(x, y) == Some(i) => self.ws_pick(i),
            Some(_) => self.ws_layout(),
            None => {}
        }
    }

    pub(super) fn ws_tab_press(&mut self, i: Option<usize>) {
        if self.ws.tab_pressed != i {
            self.ws.tab_pressed = i;
            self.set(
                "ws-tab-pressed",
                Value::Number(i.map_or(-1.0, |i| i as f64)),
            );
        }
    }

    pub(super) fn ws_tab_contains(&self, i: usize, x: f32, y: f32) -> bool {
        self.ws.grid.tab_at(x, y) == Some(i)
    }

    pub(super) fn ws_tab_up(&mut self, i: usize, x: f32, y: f32) {
        self.ws_tab_press(None);
        if self.ws.grid.tab_at(x, y) == Some(i) {
            self.ws_set_tab(Tab::TABS[i.min(1)]);
        }
    }

    /// A tile was tapped.
    fn ws_pick(&mut self, i: usize) {
        let t = self.ws.tiles[i].clone();
        let output = self.ws.describe(t.pic).and_then(|(_, o)| o);
        match t.pic {
            // Already on a monitor: mirror that monitor, with touch.
            Pic::Ws(_) if t.active && output.is_some() => {
                self.close_overview();
                self.ws_mirror_output(output.unwrap_or_default());
            }
            Pic::Win(key) if self.cfg.windows.tap == WinTap::Switch => {
                self.win_switch(key, None);
            }
            pic => {
                // Set first, so that the thread keeps its connection.
                self.ws.live = Some(pic);
                self.close_overview();
                self.ws_open_live(pic);
            }
        }
    }

    /// Whether the live view of `pic` can switch to it.
    pub(super) fn live_can_switch(&self, pic: Pic) -> bool {
        match pic {
            Pic::Ws(_) => true,
            Pic::Win(_) => self.ws.listing().is_some_and(|l| l.window_switch),
        }
    }

    /// Focuses a window (`output`: moves it to that monitor first), then shows it: the
    /// mirror of its monitor, or nothing on the touchscreen itself (the overlay closes).
    fn win_switch(&mut self, key: u32, output: Option<String>) {
        let own = self.ws.window(key).and_then(|w| w.output.clone());
        self.workspaces.focus_window(FocusWindow {
            key,
            output: output.clone(),
        });
        match output.or(own) {
            Some(o) if o != self.monitor => {
                self.close_overview();
                self.ws_mirror_output(o);
            }
            _ => {
                self.ws.live = None;
                self.ws.menu = false;
                self.ws_menu_sync();
                send_to_daemon(&self.writer, ToDaemon::Close);
            }
        }
    }

    /// Live view of a workspace that is on no monitor, or of a window.
    fn ws_open_live(&mut self, pic: Pic) {
        self.mirror.stop();
        self.viewport.set_max_zoom(self.cfg.mirror.max_zoom);
        self.viewport.reset();
        self.mirror_on = true;
        self.mirror_area = None; // no touches to a monitor
        self.send_map();
        self.ws.live = Some(pic);
        self.ws.menu = false;
        let name = self.ws.describe(pic).map_or(String::new(), |(n, _)| n);
        let waiting = match pic {
            Pic::Ws(_) => format!("Waiting for workspace {name} …"),
            Pic::Win(_) => format!("Waiting for window \"{name}\" …"),
        };
        self.set("mirror-on", Value::Bool(true));
        self.set("mirror-status", Value::String(waiting.into()));
        self.set("mirror-has-frame", Value::Bool(false));
        self.set("mirror-image", Value::Image(Image::default()));
        self.set("mirror-name", Value::String(name.into()));
        self.mirror_bar();
        self.ws_menu_sync();
        self.ws_want();
    }

    /// Opens the mirror of `output` (after picking a tile or a monitor).
    fn ws_mirror_output(&mut self, output: String) {
        self.ws.live = None;
        self.ws.menu = false;
        self.ws_menu_sync();
        self.ws_want();
        if !self.cfg.mirror.outputs.contains(&output) && !self.ws.extra_outputs.contains(&output) {
            self.ws.extra_outputs.push(output.clone());
            self.bind_outputs();
        }
        let direct = self.mirror_direct;
        if self.mirror_on {
            self.mirror_area = None;
            self.send_map();
            self.viewport.reset();
            self.apply_view();
            self.mirror_on = false;
        }
        self.open_mirror(direct, Some(output));
    }

    /// The live view's monitor menu: the workspace's (window's) own monitor first.
    fn ws_menu_sync(&mut self) {
        let pic = self.ws.live;
        let outputs = match (self.ws.listing(), pic) {
            (Some(l), Some(pic)) => {
                let own = self.ws.describe(pic).and_then(|(_, o)| o);
                let mut v: Vec<String> = own.iter().cloned().collect();
                v.extend(
                    l.outputs
                        .iter()
                        .filter(|o| Some(*o) != own.as_ref())
                        .cloned(),
                );
                v
            }
            _ => Vec::new(),
        };
        self.ws.menu_outputs = outputs;
        if !self.ws.menu {
            self.ws.menu_pressed = None;
        }
        let rows: Vec<Value> = if self.ws.menu {
            (0..self.ws.menu_outputs.len())
                .map(|i| {
                    let r = self.ws_menu_rect(i);
                    Value::Struct(Struct::from_iter([
                        ("x".to_string(), num(r.x)),
                        ("y".into(), num(r.y)),
                        ("w".into(), num(r.w)),
                        ("h".into(), num(r.h)),
                        (
                            "label".into(),
                            Value::String(self.ws.menu_outputs[i].as_str().into()),
                        ),
                        (
                            "pressed".into(),
                            Value::Bool(self.ws.menu_pressed == Some(i)),
                        ),
                    ]))
                })
                .collect()
        } else {
            Vec::new()
        };
        if rows.len() != self.ws.menu_model.row_count() || self.ws.menu {
            self.ws.menu_model.set_vec(rows);
        }
    }

    /// Entry `i` of the monitor menu: below the switch button.
    pub(super) fn ws_menu_rect(&self, i: usize) -> Rect {
        let s = self.layout.mirror_switch;
        let gap = self.cfg.theme.gap.max(0.0);
        Rect {
            y: s.y + (i as f32 + 1.0) * (s.h + gap),
            ..s
        }
    }

    pub(super) fn ws_menu_at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.ws.menu {
            return None;
        }
        (0..self.ws.menu_outputs.len()).find(|&i| self.ws_menu_rect(i).contains(x, y))
    }

    /// The switch button of the live view: opens or closes the menu.
    pub(super) fn ws_toggle_menu(&mut self) {
        self.ws.menu = !self.ws.menu;
        self.ws_menu_sync();
    }

    pub(super) fn ws_menu_press(&mut self, i: Option<usize>) {
        if self.ws.menu_pressed != i {
            self.ws.menu_pressed = i;
            self.ws_menu_sync();
        }
    }

    /// A monitor was picked: move the workspace (window) there, show it, mirror that monitor.
    pub(super) fn ws_menu_pick(&mut self, i: usize) {
        let (Some(pic), Some(output)) = (self.ws.live, self.ws.menu_outputs.get(i).cloned()) else {
            return;
        };
        match pic {
            Pic::Ws(key) => {
                self.workspaces.show(Show {
                    key,
                    output: Some(output.clone()),
                });
                self.ws_mirror_output(output);
            }
            Pic::Win(key) => self.win_switch(key, Some(output)),
        }
    }

    pub(super) fn ws_close_menu(&mut self) {
        if self.ws.menu {
            self.ws.menu = false;
            self.ws_menu_sync();
        }
    }

    /// All fingers gone at once (closing, switching views).
    pub(super) fn ws_release(&mut self) {
        let pressed = self.ws.pressed.take().is_some();
        if pressed && self.ws.on {
            self.ws_layout();
        }
        self.ws_tab_press(None);
        self.ws_menu_press(None);
    }

    /// Left button of the mirror view: the overview, from the mirror or the live view.
    pub(super) fn mirror_left(&mut self) {
        if self.st.live.is_some() {
            self.st_back();
            return;
        }
        self.ws.live = None;
        self.ws.menu = false;
        self.ws_menu_sync();
        self.open_overview(self.mirror_direct, None);
    }

    /// The left button is shown: always in the live view, in the mirror if configured.
    pub(super) fn left_button_shown(&self) -> bool {
        !self.st_app_shown()
            && (self.ws.live.is_some() || self.st.live.is_some() || self.cfg.workspaces.button)
    }

    pub(super) fn left_button(&self) -> Rect {
        if self.switch_button_shown() {
            self.layout.mirror_left
        } else {
            self.layout.mirror_left_alone
        }
    }

    /// Buttons of the mirror view: what they show and where.
    pub(super) fn mirror_bar(&self) {
        let live = self.ws.live.is_some();
        let left = self.left_button();
        for (name, v) in [
            ("mleft-x", left.x),
            ("mleft-y", left.y),
            ("mleft-w", left.w),
            ("mleft-h", left.h),
        ] {
            self.set(name, num(v));
        }
        self.set("mleft-shown", Value::Bool(self.left_button_shown()));
        // A touch app gets every finger: no ✕ either (the panel gesture leaves it).
        self.set("mclose-shown", Value::Bool(!self.st_app_shown()));
        let stream = self.st.live.is_some();
        let (st_left, st_switch) = self.st_bar_texts();
        let left = if stream {
            st_left
        } else if live {
            "←"
        } else {
            "▦"
        };
        self.set("mleft-text", Value::String(left.into()));
        self.set("mswitch-shown", Value::Bool(self.switch_button_shown()));
        let name = self.mirror_output.clone().unwrap_or_default();
        let text = if stream {
            st_switch.to_string()
        } else if live {
            "⇄ Switch".to_string()
        } else {
            format!("⇄ {name}")
        };
        self.set("mswitch-text", Value::String(text.into()));
        if !stream {
            let note = match self.ws.live {
                None => self.touch_note(),
                Some(p) if self.live_can_switch(p) => "View only. Switch to use it.".into(),
                Some(_) => "View only. Switching windows needs Hyprland.".into(),
            };
            self.set("mirror-note", Value::String(note.into()));
        }
    }

    /// ✕ in the overview or the live view: like in the mirror.
    pub(super) fn leave_fullscreen(&mut self) {
        if self.pad.on {
            if self.pad.direct {
                send_to_daemon(&self.writer, ToDaemon::Close);
            } else {
                self.close_pad();
            }
        } else if self.mirror_direct {
            send_to_daemon(&self.writer, ToDaemon::Close);
        } else {
            self.close_overview();
            self.close_streams();
            self.close_volume();
            self.close_mirror();
            self.st_want();
        }
    }
}
