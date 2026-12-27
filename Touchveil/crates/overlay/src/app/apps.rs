//! The app gallery, a view of its own (opened by the `apps` widget, shown in the frame of
//! the overview but without its tabs): the installed apps as icons in a few
//! rows that scroll sideways (one continuous list), the selected one large on the left
//! (the stage).
//!
//! A tap selects an app or folder, a double tap (or the stage's button) starts the app or
//! opens the folder. Before starting, with `[apps] ask_workspace` and Hyprland, a box asks
//! on which workspace: the open ones first, then a new one. Hyprland starts the app with a
//! `workspace` rule for its first window.
//!
//! The number of rows changes with + / - or by pinching the icons with two fingers
//! (apart: fewer, larger icons; together: more rows). The overlay writes it into the config
//! file as `[apps] rows`, so the gallery opens with it again after a restart.
//!
//! Folders come from `[[apps.folder]]` and work like on a phone: holding a finger on an
//! icon starts editing ("Done" ends it). An app dragged onto another and
//! held there for a moment makes a folder of the two, onto a folder it goes in, dragged
//! out of an open folder it comes out. The "-" on a folder removes it (its apps stay), the
//! "-" on an app in an open folder takes it out. A tap opens a folder as a window over the
//! icons; a tap on its name renames it with the keyboard. The overlay writes the folders
//! back into the config file.
//!
//! While editing, the background is tinted (`[apps] edit_tint`), and a tap on a folder
//! shows it large on the stage instead of opening it: the stage takes apps dropped onto
//! it. While a finger carries an app, a second finger tapping other apps adds them to the
//! carried stack (like on a phone); the whole stack goes where it is dropped.

use super::view::num;
use super::workspaces::Tab;
use super::{Msg, Overlay, Target};
use crate::apps::{self, App, Launch, Stamp};
use crate::config::Folder;
use crate::layout::{AppGrid, Picker, Rect};
use crate::link::send_to_daemon;
use crate::scratchpad::edit::{Action as KeyAction, Editor as TextEditor};
use crate::workspaces::hyprctl;
use layer_shika::slint::{Image, Model, ModelRc, VecModel};
use layer_shika::slint_interpreter::{Struct, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use touchveil_common::ToDaemon;

/// A finger has to move this far (logical pixels) before it scrolls instead of tapping.
const SLOP: f32 = 12.0;
/// Two taps on the same app within this time start it.
const DOUBLE_TAP: Duration = Duration::from_millis(450);
/// Holding a finger this long on an icon starts editing the folders.
const HOLD: Duration = Duration::from_millis(600);
/// How far a flick carries on: the speed at release times this.
const FLING: f32 = 0.3;
/// Pinching changes the rows by one each time the fingers' distance grows or shrinks by
/// this factor.
const PINCH_STEP: f32 = 1.35;
/// Warning: the rows could not be written into the config.
const ROWS_WARNING: &str = "apps-rows";
/// An app dragged onto another app or a folder has to stay there this long before
/// dropping it there does something (so that passing over icons does nothing).
const DWELL: Duration = Duration::from_millis(450);
/// Warning: the folders could not be written into the config.
const FOLDERS_WARNING: &str = "apps-folders";
/// The rows the gallery can show.
const MIN_ROWS: u32 = 2;
const MAX_ROWS: u32 = 5;

/// Two fingers on the icons change the number of rows.
#[derive(Clone, Copy, Debug)]
struct RowPinch {
    a: u32,
    b: u32,
    /// Distance of the fingers when the second came down.
    dist: f32,
    /// Rows at that moment.
    rows: u32,
}

/// The rows for a pinch that started at `rows` with the fingers `start` apart and now
/// `now` apart: apart means fewer (larger) rows, together more.
fn pinch_rows(rows: u32, start: f32, now: f32) -> u32 {
    let steps = ((now.max(1.0) / start.max(1.0)).ln() / PINCH_STEP.ln()).round() as i64;
    (i64::from(rows) - steps).clamp(i64::from(MIN_ROWS), i64::from(MAX_ROWS)) as u32
}

/// What a finger on the gallery touches (besides the icons).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum AppHit {
    Start,
    Plus,
    Minus,
    Chip(usize),
    /// A choice in the box (workspace or folder action).
    Pick(usize),
    Cancel,
    /// Next to the box: cancels.
    Outside,
    /// "Done" while editing.
    Done,
    /// The name of the open folder: rename it.
    Title,
    /// Next to the open folder's window: closes it.
    FolderOut,
}

impl AppHit {
    /// Number for Slint's `apps-pressed`.
    fn code(self) -> i32 {
        match self {
            AppHit::Start => 0,
            AppHit::Plus => 1,
            AppHit::Minus => 2,
            AppHit::Cancel => 3,
            AppHit::Done => 4,
            AppHit::Title => 5,
            AppHit::Outside | AppHit::FolderOut => -1,
            AppHit::Chip(i) => 100 + i as i32,
            AppHit::Pick(i) => 200 + i as i32,
        }
    }
}

/// A filter of the bar above the icons.
#[derive(Clone, Debug, PartialEq)]
enum Filter {
    Favorites,
    All,
    Group(&'static str),
}

impl Filter {
    fn label(&self) -> String {
        match self {
            Filter::Favorites => "★ Favorites".into(),
            Filter::All => "All".into(),
            Filter::Group(g) => (*g).into(),
        }
    }
}

/// A tile of the gallery.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Item {
    /// An app (index into the scanned list).
    App(usize),
    /// A folder (index into `[apps] folder`).
    Folder(usize),
}

/// What is selected (shown on the stage).
#[derive(Clone, Debug, PartialEq)]
enum Sel {
    App(String),
    Folder(String),
}

/// What a choice of the box does.
#[derive(Clone, Debug, PartialEq)]
enum Action {
    /// Start app `app` with this workspace rule.
    Launch {
        app: usize,
        rule: String,
    },
    /// A new folder of the app `onto` and the apps `apps` (dragged onto it).
    Merge {
        apps: Vec<String>,
        onto: String,
    },
    /// Put the apps into the folder of this name (names, not indices: the config can be
    /// read again while the box is open).
    AddTo {
        apps: Vec<String>,
        folder: String,
    },
    /// Take the apps out of their folders.
    Remove {
        apps: Vec<String>,
    },
    DeleteFolder {
        folder: String,
    },
    Rename {
        from: String,
        to: String,
    },
}

/// Apps carried by a finger while editing.
#[derive(Clone, Debug, PartialEq)]
struct Drag {
    /// Desktop file ids: the app the finger lifted first, then those a second finger
    /// added.
    apps: Vec<String>,
    /// The finger that carries them.
    slot: u32,
    /// Where the finger is (window coordinates).
    x: f32,
    y: f32,
    /// The tile under it that it would go onto (an app or a folder, not one carried).
    over: Option<usize>,
    /// Over the folder shown on the stage: dropping puts the apps in (no waiting).
    stage: bool,
    /// It stayed over `over` long enough: dropping it there does something.
    armed: bool,
    /// It left the open folder: dropping it takes it out.
    out: bool,
    /// Counts changes of `over`: a dwell timer only arms the current one.
    seq: u64,
}

#[derive(Clone, Debug, PartialEq)]
struct Choice {
    label: String,
    sub: String,
    active: bool,
    action: Action,
}

/// The box: a question with its choices.
struct Ask {
    title: String,
    choices: Vec<Choice>,
}

pub(super) struct AppsView {
    /// All apps (sorted by name), `None` until the first scan is done.
    all: Option<Vec<App>>,
    /// When the last scan's directories changed.
    stamp: Stamp,
    /// A scan is running.
    scanning: bool,
    filters: Vec<Filter>,
    filter: Filter,
    /// The open folder (by name).
    folder: Option<String>,
    /// The tiles as shown.
    shown: Vec<Item>,
    selected: Option<Sel>,
    rows: u32,
    scroll: f32,
    /// Scroll position before a folder was opened (restored when leaving it).
    scroll_before: f32,
    /// A finger scrolls: Slint follows without animation.
    dragging: bool,
    /// Recent finger positions while scrolling (for the flick).
    samples: Vec<(Instant, f32)>,
    grid: AppGrid,
    picker: Picker,
    /// Tile under a finger that may still become a tap.
    pressed: Option<usize>,
    /// Counts finger downs; a hold timer only fires for the current one.
    hold_seq: u64,
    /// The finger was held: lifting it is no tap.
    held: bool,
    /// Two fingers change the rows.
    pinch: Option<RowPinch>,
    /// A pinch happened since the last time no finger was on the icons: the fingers that
    /// are left neither scroll nor tap.
    pinched: bool,
    /// Button or chip under a finger.
    hit: Option<AppHit>,
    last_tap: Option<(Sel, Instant)>,
    ask: Option<Ask>,
    /// Editing the folders: "-" on folders, apps can be dragged.
    editing: bool,
    drag: Option<Drag>,
    /// The open folder's new name while it is typed.
    rename: Option<TextEditor>,
    /// Open windows per app id (from the window list).
    running: HashMap<String, usize>,
    icons: HashMap<PathBuf, Option<Image>>,
    model: Rc<VecModel<Value>>,
    chip_model: Rc<VecModel<Value>>,
    pick_model: Rc<VecModel<Value>>,
    stage_minis: Rc<VecModel<Value>>,
}

impl AppsView {
    pub fn new() -> Self {
        Self {
            all: None,
            stamp: Vec::new(),
            scanning: false,
            filters: Vec::new(),
            filter: Filter::All,
            folder: None,
            shown: Vec::new(),
            selected: None,
            rows: 3,
            scroll: 0.0,
            scroll_before: 0.0,
            dragging: false,
            samples: Vec::new(),
            grid: AppGrid::default(),
            picker: Picker::default(),
            pressed: None,
            hold_seq: 0,
            held: false,
            pinch: None,
            pinched: false,
            hit: None,
            last_tap: None,
            ask: None,
            editing: false,
            drag: None,
            rename: None,
            running: HashMap::new(),
            icons: HashMap::new(),
            model: Rc::new(VecModel::default()),
            chip_model: Rc::new(VecModel::default()),
            pick_model: Rc::new(VecModel::default()),
            stage_minis: Rc::new(VecModel::default()),
        }
    }

    pub fn install(&self, ui: &layer_shika::slint_interpreter::ComponentInstance) {
        for (name, m) in [
            ("apps-tiles", &self.model),
            ("apps-chips", &self.chip_model),
            ("apps-picks", &self.pick_model),
            ("apps-sel-minis", &self.stage_minis),
        ] {
            if let Err(e) = ui.set_property(name, Value::Model(ModelRc::from(m.clone()))) {
                eprintln!("Property {name}: {e:?}");
            }
        }
    }

    pub fn set_rows(&mut self, rows: u32) {
        self.rows = rows;
    }

    fn list(&self) -> &[App] {
        self.all.as_deref().unwrap_or(&[])
    }

    fn app(&self, i: usize) -> Option<&App> {
        self.list().get(i)
    }

    fn index_of(&self, id: &str) -> Option<usize> {
        self.list().iter().position(|a| a.id == id)
    }

    fn icon(&self, app: &App) -> Option<Image> {
        app.icon
            .as_ref()
            .and_then(|p| self.icons.get(p).cloned().flatten())
    }

    fn load_icon(&mut self, i: usize) {
        let Some(p) = self.app(i).and_then(|a| a.icon.clone()) else {
            return;
        };
        self.icons
            .entry(p)
            .or_insert_with_key(|p| Image::load_from_path(p).ok());
    }

    fn running_count(&self, app: &App) -> usize {
        self.running
            .iter()
            .filter(|(id, _)| app.owns_window(id))
            .map(|(_, n)| n)
            .sum()
    }

    /// The selection of a tile.
    fn sel_of(&self, item: Item, folders: &[Folder]) -> Option<Sel> {
        match item {
            Item::App(i) => self.app(i).map(|a| Sel::App(a.id.clone())),
            Item::Folder(f) => folders.get(f).map(|f| Sel::Folder(f.name.clone())),
        }
    }

    /// The desktop file id of the app on tile `k`.
    fn app_on(&self, k: usize) -> Option<&str> {
        match self.shown.get(k) {
            Some(&Item::App(i)) => self.app(i).map(|a| a.id.as_str()),
            _ => None,
        }
    }
}

/// A color for an app without an icon, from its name.
fn color_of(name: &str) -> [u8; 3] {
    const COLORS: [[u8; 3]; 8] = [
        [0xe0, 0x6c, 0x2c],
        [0x3b, 0x5b, 0xdb],
        [0x2f, 0x9e, 0x44],
        [0xc2, 0x25, 0x5c],
        [0x70, 0x48, 0xe8],
        [0x10, 0x98, 0xad],
        [0xd9, 0x8a, 0x00],
        [0x86, 0x2e, 0x9c],
    ];
    let h = name
        .bytes()
        .fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)));
    COLORS[h as usize % COLORS.len()]
}

fn initial(name: &str) -> String {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default()
}

fn color(c: [u8; 3]) -> Value {
    Value::Brush(layer_shika::slint::Brush::SolidColor(
        layer_shika::slint::Color::from_rgb_u8(c[0], c[1], c[2]),
    ))
}

/// The folder an app is in.
fn folder_of(folders: &[Folder], id: &str) -> Option<usize> {
    folders.iter().position(|f| f.apps.iter().any(|a| a == id))
}

/// Applies a folder action to a copy of the folders. `group`: the category of a new
/// folder's apps, its name. A folder left empty by taking an app out goes away.
fn edit_folders(folders: &[Folder], action: &Action, group: Option<&str>) -> Vec<Folder> {
    let mut out = folders.to_vec();
    let take_out = |out: &mut Vec<Folder>, app: &str| {
        out.retain_mut(|f| {
            let had = f.apps.len();
            f.apps.retain(|a| a != app);
            f.apps.len() == had || !f.apps.is_empty()
        });
    };
    match action {
        Action::Merge { apps, onto } => {
            let apps: Vec<String> = apps.iter().filter(|a| *a != onto).cloned().collect();
            if apps.is_empty() {
                return out;
            }
            // Onto an app in a folder: into that folder.
            if let Some(f) = folder_of(&out, onto) {
                let name = out[f].name.clone();
                return edit_folders(&out, &Action::AddTo { apps, folder: name }, None);
            }
            for app in &apps {
                take_out(&mut out, app);
            }
            let taken: Vec<String> = out.iter().map(|f| f.name.clone()).collect();
            out.push(Folder {
                name: crate::config::unique_name(group.unwrap_or("Folder"), &taken),
                apps: std::iter::once(onto.clone()).chain(apps).collect(),
            });
        }
        Action::AddTo { apps, folder } => {
            for app in apps {
                if out
                    .iter()
                    .any(|f| &f.name == folder && f.apps.contains(app))
                {
                    continue;
                }
                // Never empties the target folder: it does not hold the app.
                take_out(&mut out, app);
                if let Some(f) = out.iter_mut().find(|f| &f.name == folder) {
                    f.apps.push(app.clone());
                }
            }
        }
        Action::Remove { apps } => {
            for app in apps {
                take_out(&mut out, app);
            }
        }
        Action::DeleteFolder { folder } => out.retain(|f| &f.name != folder),
        Action::Rename { from, to } => {
            let taken: Vec<String> = out
                .iter()
                .filter(|f| &f.name != from)
                .map(|f| f.name.clone())
                .collect();
            let to = crate::config::unique_name(to.trim(), &taken);
            if let Some(f) = out.iter_mut().find(|f| &f.name == from) {
                f.name = to;
            }
        }
        Action::Launch { .. } => {}
    }
    out
}

impl Overlay {
    /// The gallery is shown.
    pub(super) fn apps_shown(&self) -> bool {
        self.ws.on && self.ws.tab() == Tab::Apps
    }

    /// The gallery was opened: rescan if the directories
    /// changed, show the apps.
    pub(super) fn apps_open(&mut self) {
        let a = &mut self.apps;
        a.pressed = None;
        a.hit = None;
        a.ask = None;
        a.dragging = false;
        if !a.scanning {
            let dirs = apps::app_dirs();
            let stamp = apps::stamp(&dirs);
            if a.all.is_none() || stamp != a.stamp {
                a.scanning = true;
                let tx = self.tx.clone();
                std::thread::spawn(move || {
                    let env = apps::Env::from_process();
                    let list = apps::scan(&dirs, &env);
                    let _ = tx.send(Msg::Apps(list, stamp));
                });
            }
        }
        self.apps_refresh();
    }

    /// A scan is done.
    pub(super) fn apps_scanned(&mut self, list: Vec<App>, stamp: Stamp) {
        let a = &mut self.apps;
        a.scanning = false;
        a.stamp = stamp;
        a.all = Some(list);
        if self.apps_shown() {
            self.apps_refresh();
        }
    }

    /// The window list changed: which apps run.
    pub(super) fn apps_windows(&mut self, windows: &[crate::workspaces::WinInfo]) {
        let mut running: HashMap<String, usize> = HashMap::new();
        for w in windows {
            *running.entry(w.app_id.clone()).or_default() += 1;
        }
        if running != self.apps.running {
            self.apps.running = running;
            if self.apps_shown() {
                self.apps_layout();
            }
        }
    }

    /// Filters, folders and order changed (or the list): what is shown.
    pub(super) fn apps_refresh(&mut self) {
        self.apps_items();
        let status = match &self.apps.all {
            None => "Loading apps …".to_string(),
            Some(l) if l.is_empty() => "No apps found (no desktop entries).".into(),
            Some(_) => String::new(),
        };
        self.set("apps-status", Value::String(status.into()));
        self.apps_layout();
    }

    /// The tiles to show, from the scanned apps and the config. Called before anything
    /// is laid out after the config changed: the tiles hold indices into its folders.
    pub(super) fn apps_items(&mut self) {
        let cfg = &self.cfg.apps;
        let a = &mut self.apps;
        let all: &[App] = a.all.as_deref().unwrap_or(&[]);
        let visible: Vec<usize> = (0..all.len())
            .filter(|&i| !cfg.hide.contains(&all[i].id))
            .collect();
        let fav_pos = |i: usize| cfg.favorites.iter().position(|f| *f == all[i].id);
        let has_favs = visible.iter().any(|&i| fav_pos(i).is_some());
        let mut filters = Vec::new();
        if has_favs {
            filters.push(Filter::Favorites);
        }
        filters.push(Filter::All);
        if cfg.categories {
            for (g, _) in apps::GROUPS {
                if visible.iter().any(|&i| all[i].group == Some(g)) {
                    filters.push(Filter::Group(g));
                }
            }
        }
        if !filters.contains(&a.filter) {
            a.filter = Filter::All;
        }
        let open = a
            .folder
            .as_ref()
            .and_then(|n| cfg.folder.iter().position(|f| &f.name == n));
        if open.is_none() {
            a.folder = None;
        }
        let shown: Vec<Item> = match (open, &a.filter) {
            // An open folder: its apps in the folder's order.
            (Some(f), _) => cfg.folder[f]
                .apps
                .iter()
                .filter_map(|id| {
                    visible
                        .iter()
                        .find(|&&i| all[i].id == *id)
                        .map(|&i| Item::App(i))
                })
                .collect(),
            // Favorites first (in their order), the folders, then the other apps by name.
            (None, Filter::All) => {
                let mut favs: Vec<usize> = visible
                    .iter()
                    .copied()
                    .filter(|&i| fav_pos(i).is_some())
                    .collect();
                favs.sort_by_key(|&i| fav_pos(i));
                let rest = visible.iter().copied().filter(|&i| {
                    fav_pos(i).is_none() && folder_of(&cfg.folder, &all[i].id).is_none()
                });
                favs.into_iter()
                    .map(Item::App)
                    .chain((0..cfg.folder.len()).map(Item::Folder))
                    .chain(rest.map(Item::App))
                    .collect()
            }
            (None, Filter::Favorites) => {
                let mut favs: Vec<usize> = visible
                    .iter()
                    .copied()
                    .filter(|&i| fav_pos(i).is_some())
                    .collect();
                favs.sort_by_key(|&i| fav_pos(i));
                favs.into_iter().map(Item::App).collect()
            }
            (None, Filter::Group(g)) => visible
                .iter()
                .copied()
                .filter(|&i| all[i].group == Some(*g))
                .map(Item::App)
                .collect(),
        };
        a.filters = filters;
        a.shown = shown;
        a.pressed = a.pressed.filter(|&k| k < a.shown.len());
        if let Some(d) = &mut a.drag {
            // The tiles moved: find what is under the finger again.
            d.over = None;
            d.armed = false;
            d.seq += 1;
        }
    }

    /// Small icons on a folder tile (`[apps] folder_preview`).
    fn apps_mini_count(&self) -> usize {
        self.cfg.apps.folder_preview as usize
    }

    /// The first small icons of a folder's apps.
    fn apps_minis(&self, folder: &Folder) -> Vec<Value> {
        let a = &self.apps;
        let n = self.apps_mini_count();
        folder
            .apps
            .iter()
            .filter_map(|id| a.index_of(id).and_then(|i| a.app(i)))
            .take(n)
            .map(|app| {
                let icon = a.icon(app);
                Value::Struct(Struct::from_iter([
                    ("has-icon".to_string(), Value::Bool(icon.is_some())),
                    ("icon".into(), Value::Image(icon.unwrap_or_default())),
                    ("color".into(), color(color_of(&app.name))),
                ]))
            })
            .collect()
    }

    /// Positions, icons and the stage (after scrolling, a size change or a selection).
    pub(super) fn apps_layout(&mut self) {
        self.apps_layout_grid();
        // Icons of what can be seen (folders: their first ones), the selection and the app
        // being dragged.
        let folders = self.cfg.apps.folder.clone();
        let minis = self.apps_mini_count();
        let mut need: Vec<usize> = Vec::new();
        for k in 0..self.apps.shown.len() {
            if !self.apps.grid.near_view(k) {
                continue;
            }
            match self.apps.shown[k] {
                Item::App(i) => need.push(i),
                Item::Folder(f) => need.extend(
                    folders
                        .get(f)
                        .into_iter()
                        .flat_map(|f| f.apps.iter().take(minis))
                        .filter_map(|id| self.apps.index_of(id)),
                ),
            }
        }
        match &self.apps.selected {
            Some(Sel::App(id)) => need.extend(self.apps.index_of(id)),
            Some(Sel::Folder(n)) => {
                if let Some(f) = folders.iter().find(|f| &f.name == n) {
                    need.extend(
                        f.apps
                            .iter()
                            .take(minis)
                            .filter_map(|id| self.apps.index_of(id)),
                    );
                }
            }
            None => {}
        }
        if let Some(d) = &self.apps.drag {
            need.extend(d.apps.iter().filter_map(|id| self.apps.index_of(id)));
        }
        for i in need {
            self.apps.load_icon(i);
        }
        let g = &self.apps.grid;
        for (name, v) in [
            ("apps-field-x", g.field.x),
            ("apps-field-y", g.field.y),
            ("apps-field-w", g.field.w),
            ("apps-field-h", g.field.h),
            ("apps-area-x", g.area.x),
            ("apps-area-y", g.area.y),
            ("apps-area-w", g.area.w),
            ("apps-area-h", g.area.h),
            ("apps-cell", g.cell),
            ("apps-scroll", self.apps.scroll),
            ("apps-stage-x", g.stage.x),
            ("apps-stage-y", g.stage.y),
            ("apps-stage-w", g.stage.w),
            ("apps-stage-h", g.stage.h),
            ("apps-start-x", g.start.x),
            ("apps-start-y", g.start.y),
            ("apps-start-w", g.start.w),
            ("apps-start-h", g.start.h),
            ("apps-plus-x", g.plus.x),
            ("apps-plus-y", g.plus.y),
            ("apps-minus-y", g.minus.y),
            ("apps-side-w", g.plus.w),
            ("apps-side-h", g.plus.h),
            ("apps-rows-y", g.rows_label.y),
            ("apps-bar-x", g.bar.x),
            ("apps-bar-y", g.bar.y),
            ("apps-bar-w", g.bar.w),
            ("apps-bar-h", g.bar.h),
            ("apps-done-x", g.done.x),
            ("apps-done-y", g.done.y),
            ("apps-panel-x", g.panel.x),
            ("apps-panel-y", g.panel.y),
            ("apps-panel-w", g.panel.w),
            ("apps-panel-h", g.panel.h),
            ("apps-title-x", g.title.x),
            ("apps-title-y", g.title.y),
            ("apps-title-w", g.title.w),
            ("apps-title-h", g.title.h),
        ] {
            self.set(name, num(v));
        }
        self.set("apps-dragging", Value::Bool(self.apps.dragging));
        self.set("apps-editing", Value::Bool(self.apps.editing));
        self.set("apps-edit-tint", num(self.cfg.apps.edit_tint));
        self.set(
            "apps-mini-cols",
            Value::Number(if minis > 4 { 3.0 } else { 2.0 }),
        );
        self.set("apps-folder-open", Value::Bool(self.apps.folder.is_some()));
        let (title, renaming) = match (&self.apps.rename, &self.apps.folder) {
            (Some(ed), _) => {
                let (a, b) = ed.text.split_at(ed.cursor);
                (format!("{a}|{b}"), true)
            }
            (None, Some(n)) => (n.clone(), false),
            (None, None) => (String::new(), false),
        };
        self.set("apps-title", Value::String(title.into()));
        self.set("apps-renaming", Value::Bool(renaming));
        self.apps_drag_render();
        self.set("apps-rows", Value::Number(f64::from(self.apps.rows)));
        self.set(
            "apps-pressed",
            Value::Number(f64::from(self.apps.hit.map_or(-1, AppHit::code))),
        );
        self.apps_stage();
        let a = &self.apps;
        let rows: Vec<Value> =
            a.shown
                .iter()
                .enumerate()
                .map(|(k, &item)| {
                    let r = a.grid.tiles[k];
                    let sel = a.sel_of(item, &folders);
                    let lifted = a.drag.as_ref().is_some_and(|d| {
                        a.app_on(k).is_some_and(|id| d.apps.iter().any(|c| c == id))
                    });
                    let target = a.drag.as_ref().is_some_and(|d| d.over == Some(k));
                    let armed = target && a.drag.as_ref().is_some_and(|d| d.armed);
                    // "-": folders in the list, apps in an open folder.
                    let badge = a.editing
                        && !lifted
                        && match item {
                            Item::Folder(_) => a.folder.is_none(),
                            Item::App(_) => a.folder.is_some(),
                        };
                    let (kind, label, icon, col, running, minis) = match item {
                        Item::App(i) => {
                            let app = &a.list()[i];
                            (
                                0,
                                app.name.clone(),
                                a.icon(app),
                                color_of(&app.name),
                                a.running_count(app) > 0,
                                Vec::new(),
                            )
                        }
                        Item::Folder(f) => match folders.get(f) {
                            Some(f) => (
                                1,
                                f.name.clone(),
                                None,
                                [0x30, 0x35, 0x42],
                                false,
                                self.apps_minis(f),
                            ),
                            // Not reached: the tiles are rebuilt whenever the folders change.
                            None => (
                                1,
                                String::new(),
                                None,
                                [0x30, 0x35, 0x42],
                                false,
                                Vec::new(),
                            ),
                        },
                    };
                    Value::Struct(Struct::from_iter([
                        // Relative to the unscrolled content.
                        ("x".to_string(), num(r.x - a.grid.area.x + a.scroll)),
                        ("y".into(), num(r.y - a.grid.area.y)),
                        ("kind".into(), Value::Number(f64::from(kind))),
                        ("letter".into(), Value::String(initial(&label).into())),
                        ("label".into(), Value::String(label.into())),
                        ("color".into(), color(col)),
                        ("has-icon".into(), Value::Bool(icon.is_some())),
                        ("icon".into(), Value::Image(icon.unwrap_or_default())),
                        (
                            "selected".into(),
                            Value::Bool(sel.is_some() && sel == a.selected),
                        ),
                        ("pressed".into(), Value::Bool(a.pressed == Some(k))),
                        ("running".into(), Value::Bool(running)),
                        ("badge".into(), Value::Bool(badge)),
                        ("lifted".into(), Value::Bool(lifted)),
                        ("target".into(), Value::Bool(target)),
                        ("armed".into(), Value::Bool(armed)),
                        (
                            "minis".into(),
                            Value::Model(ModelRc::new(VecModel::from(minis))),
                        ),
                    ]))
                })
                .collect();
        self.apps.model.set_vec(rows);
        let a = &self.apps;
        let chips: Vec<Value> = (0..a.grid.chips.len())
            .map(|i| {
                let r = a.grid.chips[i];
                Value::Struct(Struct::from_iter([
                    ("x".to_string(), num(r.x)),
                    ("y".into(), num(r.y)),
                    ("w".into(), num(r.w)),
                    ("h".into(), num(r.h)),
                    ("label".into(), Value::String(a.filters[i].label().into())),
                    (
                        "on".into(),
                        Value::Bool(a.folder.is_none() && a.filters[i] == a.filter),
                    ),
                    (
                        "pressed".into(),
                        Value::Bool(a.hit == Some(AppHit::Chip(i))),
                    ),
                ]))
            })
            .collect();
        self.apps.chip_model.set_vec(chips);
        self.apps_picker();
    }

    /// The selected app or folder, large on the left.
    fn apps_stage(&self) {
        let a = &self.apps;
        let folders = &self.cfg.apps.folder;
        let mut minis = Vec::new();
        let (kind, name, comment, running, icon, letter, col, button) = match &a.selected {
            Some(Sel::App(id)) => match a.index_of(id).and_then(|i| a.app(i)) {
                Some(app) => {
                    let n = a.running_count(app);
                    let running = match n {
                        0 => String::new(),
                        1 => "Running: 1 window".into(),
                        n => format!("Running: {n} windows"),
                    };
                    (
                        0,
                        app.name.clone(),
                        app.comment.clone(),
                        running,
                        a.icon(app),
                        initial(&app.name),
                        color_of(&app.name),
                        "▶  Start",
                    )
                }
                None => (
                    -1,
                    String::new(),
                    String::new(),
                    String::new(),
                    None,
                    String::new(),
                    [0x40, 0x44, 0x50],
                    "",
                ),
            },
            Some(Sel::Folder(n)) => match folders.iter().find(|f| &f.name == n) {
                Some(f) => {
                    minis = self.apps_minis(f);
                    let mut count = match f.apps.len() {
                        1 => "1 app".to_string(),
                        n => format!("{n} apps"),
                    };
                    if a.editing && a.folder.is_none() {
                        count.push_str(" · Drop apps here to put them in.");
                    }
                    (
                        1,
                        f.name.clone(),
                        count,
                        String::new(),
                        None,
                        String::new(),
                        [0x30, 0x35, 0x42],
                        "Open",
                    )
                }
                None => (
                    -1,
                    String::new(),
                    String::new(),
                    String::new(),
                    None,
                    String::new(),
                    [0x40, 0x44, 0x50],
                    "",
                ),
            },
            None => (
                -1,
                String::new(),
                String::new(),
                String::new(),
                None,
                String::new(),
                [0x40, 0x44, 0x50],
                "",
            ),
        };
        let comment = if kind == -1 {
            if self.apps.editing {
                "Drag an app onto another to make a folder, or onto a folder to put it in. \
                 Tap a folder to show it here. Carrying an app, tap more with a second \
                 finger. Tap − to remove a folder."
                    .into()
            } else {
                "Tap to select, double-tap to start. Hold an icon to edit the folders.".into()
            }
        } else {
            comment
        };
        let stage_target = a.drag.as_ref().is_some_and(|d| d.stage);
        self.set("apps-stage-target", Value::Bool(stage_target));
        self.set("apps-has-sel", Value::Bool(kind >= 0));
        self.set("apps-sel-folder", Value::Bool(kind == 1));
        self.set("apps-sel-name", Value::String(name.into()));
        self.set("apps-sel-comment", Value::String(comment.into()));
        self.set("apps-sel-running", Value::String(running.into()));
        self.set("apps-sel-has-icon", Value::Bool(icon.is_some()));
        self.set("apps-sel-icon", Value::Image(icon.unwrap_or_default()));
        self.set("apps-sel-letter", Value::String(letter.into()));
        self.set("apps-sel-color", color(col));
        self.set("apps-start-text", Value::String(button.into()));
        self.apps.stage_minis.set_vec(minis);
    }

    /// The box: its frame and choices.
    fn apps_picker(&mut self) {
        let n = self.apps.ask.as_ref().map_or(0, |q| q.choices.len());
        self.apps.picker = Picker::compute(&self.cfg, &self.layout, self.size, n);
        let a = &self.apps;
        let Some(ask) = &a.ask else {
            self.set("apps-ask", Value::Bool(false));
            if self.apps.pick_model.row_count() > 0 {
                self.apps.pick_model.set_vec(Vec::new());
            }
            return;
        };
        let p = &a.picker;
        for (k, v) in [
            ("apps-ask-x", p.frame.x),
            ("apps-ask-y", p.frame.y),
            ("apps-ask-w", p.frame.w),
            ("apps-ask-h", p.frame.h),
            ("apps-ask-title-h", p.title.h),
            ("apps-cancel-x", p.cancel.x),
            ("apps-cancel-y", p.cancel.y),
            ("apps-cancel-w", p.cancel.w),
            ("apps-cancel-h", p.cancel.h),
        ] {
            self.set(k, num(v));
        }
        self.set("apps-ask-title", Value::String(ask.title.as_str().into()));
        let rows: Vec<Value> = ask
            .choices
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let r = p.entries[i];
                Value::Struct(Struct::from_iter([
                    ("x".to_string(), num(r.x)),
                    ("y".into(), num(r.y)),
                    ("w".into(), num(r.w)),
                    ("h".into(), num(r.h)),
                    ("label".into(), Value::String(c.label.as_str().into())),
                    ("sub".into(), Value::String(c.sub.as_str().into())),
                    ("active".into(), Value::Bool(c.active)),
                    (
                        "pressed".into(),
                        Value::Bool(a.hit == Some(AppHit::Pick(i))),
                    ),
                ]))
            })
            .collect();
        self.apps.pick_model.set_vec(rows);
        self.set("apps-ask", Value::Bool(true));
    }

    // ---------- Touch ----------

    pub(super) fn apps_target(&self, x: f32, y: f32) -> Target {
        let a = &self.apps;
        if a.ask.is_some() {
            let hit = if let Some(i) = a.picker.entry_at(x, y) {
                AppHit::Pick(i)
            } else if a.picker.cancel.contains(x, y) {
                AppHit::Cancel
            } else if a.picker.frame.contains(x, y) {
                return Target::None;
            } else {
                AppHit::Outside
            };
            return Target::Apps(hit);
        }
        let g = &a.grid;
        if a.editing && g.done.contains(x, y) {
            Target::Apps(AppHit::Done)
        } else if a.folder.is_some() && g.title.contains(x, y) {
            Target::Apps(AppHit::Title)
        } else if a.folder.is_some() && !g.panel.contains(x, y) {
            Target::Apps(AppHit::FolderOut)
        } else if let Some(i) = g.chip_at(x, y) {
            Target::Apps(AppHit::Chip(i))
        } else if a.selected.is_some() && g.start.contains(x, y) {
            Target::Apps(AppHit::Start)
        } else if g.plus.contains(x, y) {
            Target::Apps(AppHit::Plus)
        } else if g.minus.contains(x, y) {
            Target::Apps(AppHit::Minus)
        } else if g.area.contains(x, y) {
            Target::AppsGrid {
                start: (x, y),
                scroll: a.scroll,
                moved: false,
            }
        } else {
            Target::None
        }
    }

    fn apps_hit_rect(&self, hit: AppHit) -> Option<Rect> {
        let a = &self.apps;
        match hit {
            AppHit::Start => Some(a.grid.start),
            AppHit::Plus => Some(a.grid.plus),
            AppHit::Minus => Some(a.grid.minus),
            AppHit::Chip(i) => a.grid.chips.get(i).copied(),
            AppHit::Pick(i) => a.picker.entries.get(i).copied(),
            AppHit::Cancel => Some(a.picker.cancel),
            AppHit::Done => Some(a.grid.done),
            AppHit::Title => Some(a.grid.title),
            AppHit::Outside | AppHit::FolderOut => None,
        }
    }

    fn apps_hit_contains(&self, hit: AppHit, x: f32, y: f32) -> bool {
        match hit {
            AppHit::Outside => !self.apps.picker.frame.contains(x, y),
            AppHit::FolderOut => !self.apps.grid.panel.contains(x, y),
            h => self.apps_hit_rect(h).is_some_and(|r| r.contains(x, y)),
        }
    }

    pub(super) fn apps_press(&mut self, hit: Option<AppHit>) {
        if self.apps.hit != hit {
            self.apps.hit = hit;
            self.apps_layout();
        }
    }

    pub(super) fn apps_hit_move(&mut self, hit: AppHit, x: f32, y: f32) {
        let inside = self.apps_hit_contains(hit, x, y);
        self.apps_press(inside.then_some(hit));
    }

    pub(super) fn apps_hit_up(&mut self, hit: AppHit, x: f32, y: f32) {
        let inside = self.apps_hit_contains(hit, x, y);
        self.apps.hit = None;
        if !inside {
            self.apps_layout();
            return;
        }
        match hit {
            AppHit::Start => match self.apps.selected.clone() {
                Some(Sel::App(id)) => {
                    if let Some(i) = self.apps.index_of(&id) {
                        self.apps_start(i);
                        return;
                    }
                }
                Some(Sel::Folder(n)) => {
                    self.apps_open_folder(n);
                    return;
                }
                None => {}
            },
            AppHit::Plus | AppHit::Minus => {
                let rows = self.apps.rows;
                let rows = if hit == AppHit::Plus {
                    (rows + 1).min(MAX_ROWS)
                } else {
                    rows.saturating_sub(1).max(MIN_ROWS)
                };
                // Keep the first column in view at about the same place.
                self.apps_set_rows(rows, self.apps.grid.area.x);
                self.apps_save_rows();
            }
            AppHit::Chip(i) => {
                if let Some(f) = self.apps.filters.get(i).cloned() {
                    if f != self.apps.filter || self.apps.folder.is_some() {
                        self.apps.filter = f;
                        self.apps.folder = None;
                        self.apps.scroll = 0.0;
                        self.apps_refresh();
                        return;
                    }
                }
            }
            AppHit::Pick(i) => {
                if let Some(ask) = self.apps.ask.take() {
                    if let Some(c) = ask.choices.get(i) {
                        self.apps_act(c.action.clone());
                        return;
                    }
                }
            }
            AppHit::Cancel | AppHit::Outside => self.apps.ask = None,
            AppHit::Done => {
                self.apps_set_editing(false);
                return;
            }
            AppHit::Title => {
                self.apps_rename_start();
                return;
            }
            AppHit::FolderOut => {
                self.apps_close_folder();
                return;
            }
        }
        self.apps_layout();
    }

    pub(super) fn apps_down(&mut self, x: f32, y: f32) {
        if self.apps.pressed.is_none() && self.touches.is_empty() {
            let a = &mut self.apps;
            a.pressed = a.grid.tile_at(x, y);
            a.held = false;
            a.samples.clear();
            a.samples.push((Instant::now(), x));
            a.hold_seq += 1;
            if a.pressed.is_some() {
                // Holding starts editing, unless the finger moves or lifts first.
                let (tx, seq) = (self.tx.clone(), a.hold_seq);
                std::thread::spawn(move || {
                    std::thread::sleep(HOLD);
                    let _ = tx.send(Msg::AppsHold(seq));
                });
            }
            if a.pressed.is_some() {
                self.apps_layout();
            }
        }
    }

    /// A finger was held on a tile: editing starts; an app is lifted and follows the
    /// finger.
    pub(super) fn apps_hold(&mut self, seq: u64) {
        let a = &self.apps;
        if seq != a.hold_seq || !self.apps_shown() || a.ask.is_some() || a.drag.is_some() {
            return;
        }
        let Some(k) = a.pressed.filter(|&k| k < a.shown.len()) else {
            return;
        };
        let at = self
            .touches
            .iter()
            .find(|(_, t)| matches!(t.target, Target::AppsGrid { .. }))
            .map(|(&slot, t)| (slot, t.x, t.y));
        self.apps_rename_commit();
        let a = &mut self.apps;
        a.held = true;
        a.pressed = None;
        a.editing = true;
        a.last_tap = None;
        match (a.shown[k], at) {
            (Item::App(_), Some((slot, x, y))) => self.apps_drag_start(k, slot, x, y),
            _ => self.apps_layout(),
        }
    }

    /// A finger moved on the icons: past `SLOP` sideways it scrolls (and is no tap). While
    /// editing, moving a finger that came down on an app carries the app instead.
    pub(super) fn apps_move(&mut self, slot: u32, x: f32, y: f32) {
        if self.apps.pinched {
            if self.apps.pinch.is_some_and(|p| p.a == slot || p.b == slot) {
                self.apps_pinch_move();
            }
            return;
        }
        let Some(t) = self.touches.get_mut(&slot) else {
            return;
        };
        let Target::AppsGrid {
            start,
            scroll,
            moved,
        } = &mut t.target
        else {
            return;
        };
        let dx = x - start.0;
        let (scroll, was_moved) = (*scroll, *moved);
        if !*moved && (dx.abs() > SLOP || (y - start.1).abs() > SLOP) {
            *moved = true;
        }
        let now_moved = *moved;
        if now_moved && !was_moved {
            self.apps.hold_seq += 1;
        }
        if let Some(d) = &self.apps.drag {
            // Only the carrying finger moves the stack; a second one only taps.
            if d.slot == slot {
                self.apps_drag_move(x, y);
            }
            return;
        }
        if !now_moved || self.apps.held {
            return;
        }
        if self.apps.editing && !was_moved {
            if let Some(k) = self.apps.pressed.filter(|&k| self.apps.app_on(k).is_some()) {
                self.apps.held = true;
                self.apps.pressed = None;
                self.apps_drag_start(k, slot, x, y);
                return;
            }
        }
        let to = (scroll - dx).clamp(0.0, self.apps.grid.max_scroll);
        let a = &mut self.apps;
        let now = Instant::now();
        a.samples.push((now, x));
        a.samples
            .retain(|(t, _)| now.duration_since(*t) < Duration::from_millis(120));
        a.pressed = None;
        a.dragging = true;
        a.scroll = to;
        self.apps_layout();
    }

    pub(super) fn apps_up(&mut self, slot: u32, target: Target, x: f32, y: f32) {
        let Target::AppsGrid { moved, .. } = target else {
            return;
        };
        self.apps.hold_seq += 1;
        if self.apps.pinched {
            if self.apps.pinch.is_some_and(|p| p.a == slot || p.b == slot) {
                self.apps.pinch = None;
                self.apps_save_rows();
            }
            let left = self
                .touches
                .values()
                .any(|t| matches!(t.target, Target::AppsGrid { .. }));
            if !left {
                self.apps.pinched = false;
            }
            return;
        }
        if self.apps.drag.as_ref().is_some_and(|d| d.slot != slot) {
            // A second finger tapped while the first carries apps: collect that app.
            if !moved {
                self.apps_collect(x, y);
            }
            return;
        }
        let pressed = self.apps.pressed.take();
        if let Some(d) = self.apps.drag.take() {
            // A finger still on the icons (it collected apps) must not end editing when
            // it lifts.
            self.apps.held = self
                .touches
                .iter()
                .any(|(&s, t)| s != slot && matches!(t.target, Target::AppsGrid { .. }));
            self.apps_drop(d);
            return;
        }
        if std::mem::take(&mut self.apps.held) {
            return;
        }
        if moved {
            // A flick carries on (Slint animates the way there).
            let a = &mut self.apps;
            a.dragging = false;
            if let (Some(&(t0, x0)), Some(&(t1, x1))) = (a.samples.first(), a.samples.last()) {
                let dt = t1.duration_since(t0).as_secs_f32();
                if dt > 0.01 {
                    let v = (x1 - x0) / dt;
                    a.scroll = (a.scroll - v * FLING).clamp(0.0, a.grid.max_scroll);
                }
            }
            a.samples.clear();
            self.apps_layout();
            return;
        }
        if self.apps.rename.is_some() {
            self.apps_rename_commit();
        }
        match pressed {
            Some(k) if self.apps.editing && self.apps_badge_at(k, x, y) => self.apps_badge(k),
            Some(k) if self.apps.grid.tile_at(x, y) == Some(k) => self.apps_tap(k),
            Some(_) => self.apps_layout(),
            // A tap next to the icons ends editing.
            None if self.apps.editing => self.apps_set_editing(false),
            None => self.apps_layout(),
        }
    }

    /// Whether (x, y) is on the "-" of tile `k` (if it has one).
    fn apps_badge_at(&self, k: usize, x: f32, y: f32) -> bool {
        let a = &self.apps;
        let has = match a.shown.get(k) {
            Some(Item::Folder(_)) => a.folder.is_none(),
            Some(Item::App(_)) => a.folder.is_some(),
            None => false,
        };
        has && a.grid.badge(k).is_some_and(|r| r.contains(x, y))
    }

    /// The "-" of tile `k`: a folder goes away (its apps stay), an app in the open folder
    /// comes out.
    fn apps_badge(&mut self, k: usize) {
        let action = match self.apps.shown.get(k) {
            Some(&Item::Folder(f)) => self.cfg.apps.folder.get(f).map(|f| Action::DeleteFolder {
                folder: f.name.clone(),
            }),
            Some(&Item::App(_)) => self.apps.app_on(k).map(|id| Action::Remove {
                apps: vec![id.to_string()],
            }),
            None => None,
        };
        match action {
            Some(a) => self.apps_act(a),
            None => self.apps_layout(),
        }
    }

    /// Starts or ends editing the folders.
    fn apps_set_editing(&mut self, on: bool) {
        if !on {
            self.apps_rename_commit();
            self.apps.drag = None;
        }
        self.apps.editing = on;
        self.apps_layout();
    }

    // ---------- Dragging an app ----------

    /// The app on tile `k` is lifted at (x, y) by finger `slot`.
    fn apps_drag_start(&mut self, k: usize, slot: u32, x: f32, y: f32) {
        let Some(app) = self.apps.app_on(k).map(str::to_string) else {
            return;
        };
        let a = &mut self.apps;
        a.editing = true;
        a.dragging = false;
        a.samples.clear();
        a.drag = Some(Drag {
            apps: vec![app],
            slot,
            x,
            y,
            over: None,
            stage: false,
            armed: false,
            out: false,
            seq: 0,
        });
        self.apps_drag_move(x, y);
    }

    /// The finger carrying an app moved: what it is over, out of the folder's window,
    /// scrolling at the edges.
    fn apps_drag_move(&mut self, x: f32, y: f32) {
        let Some(d) = &mut self.apps.drag else {
            return;
        };
        d.x = x;
        d.y = y;
        // Out of the open folder's window: the folder closes, the app comes along.
        if self.apps.folder.is_some() && !self.apps.grid.panel.contains(x, y) {
            if let Some(d) = &mut self.apps.drag {
                d.out = true;
            }
            self.apps_close_folder();
        }
        // Near the left or right end of the icons: scroll that way.
        let (area, cell, max) = {
            let g = &self.apps.grid;
            (g.area, g.cell, g.max_scroll)
        };
        let (edge, step) = (cell * 0.35, cell * 0.12);
        let a = &mut self.apps;
        if y >= area.y && y <= area.y + area.h {
            if x < area.x + edge {
                a.scroll = (a.scroll - step).max(0.0);
            } else if x > area.x + area.w - edge {
                a.scroll = (a.scroll + step).min(max);
            }
        }
        // Positions of the tiles for this scroll position.
        self.apps_layout_grid();
        let a = &self.apps;
        let Some(d) = &a.drag else {
            return;
        };
        // A folder takes the stack unless it holds all of it already.
        let takes = |f: &Folder| d.apps.iter().any(|id| !f.apps.contains(id));
        let over = a.grid.tile_at(x, y).filter(|&k| match a.shown[k] {
            Item::App(_) => a
                .app_on(k)
                .is_some_and(|id| !d.apps.iter().any(|c| c == id)),
            Item::Folder(f) => self.cfg.apps.folder.get(f).is_some_and(takes),
        });
        let stage = over.is_none()
            && a.folder.is_none()
            && a.grid.stage.contains(x, y)
            && self.apps_stage_folder().is_some_and(takes);
        if let Some(d) = self.apps.drag.as_mut() {
            d.stage = stage;
        }
        let a = &self.apps;
        let Some(d) = &a.drag else {
            return;
        };
        if over != d.over {
            let tx = self.tx.clone();
            let d = self.apps.drag.as_mut().unwrap();
            d.over = over;
            d.armed = false;
            d.seq += 1;
            if over.is_some() {
                let seq = d.seq;
                std::thread::spawn(move || {
                    std::thread::sleep(DWELL);
                    let _ = tx.send(Msg::AppsDwell(seq));
                });
            }
        }
        self.apps_layout();
    }

    /// The dragged app stayed over the same tile: dropping it there does something now.
    pub(super) fn apps_dwell(&mut self, seq: u64) {
        let Some(d) = &mut self.apps.drag else {
            return;
        };
        if d.seq != seq || d.over.is_none() || d.armed {
            return;
        }
        d.armed = true;
        self.apps_layout();
    }

    /// The folder shown on the stage (selected), if any.
    fn apps_stage_folder(&self) -> Option<&Folder> {
        match &self.apps.selected {
            Some(Sel::Folder(n)) => self.cfg.apps.folder.iter().find(|f| &f.name == n),
            _ => None,
        }
    }

    /// A second finger tapped at (x, y) while apps are carried: the app there joins the
    /// stack, or leaves it if it is in it already (not the first one, which the finger
    /// holds).
    fn apps_collect(&mut self, x: f32, y: f32) {
        let a = &self.apps;
        let Some(id) = a
            .grid
            .tile_at(x, y)
            .and_then(|k| a.app_on(k))
            .map(str::to_string)
        else {
            return;
        };
        let Some(d) = self.apps.drag.as_mut() else {
            return;
        };
        match d.apps.iter().position(|c| *c == id) {
            Some(0) => return,
            Some(i) => {
                d.apps.remove(i);
            }
            None => d.apps.push(id),
        }
        let (x, y) = (d.x, d.y);
        // What the stack may go onto changed.
        d.over = None;
        d.armed = false;
        d.seq += 1;
        self.apps_drag_move(x, y);
    }

    /// The finger carrying apps lifted.
    fn apps_drop(&mut self, d: Drag) {
        let onto = d.over.filter(|_| d.armed);
        let apps = d.apps.clone();
        let action = match onto.and_then(|k| self.apps.shown.get(k).copied()) {
            Some(Item::App(_)) => onto
                .and_then(|k| self.apps.app_on(k))
                .map(|id| Action::Merge {
                    apps,
                    onto: id.to_string(),
                }),
            Some(Item::Folder(f)) => self.cfg.apps.folder.get(f).map(|f| Action::AddTo {
                apps,
                folder: f.name.clone(),
            }),
            None if d.stage => self.apps_stage_folder().map(|f| Action::AddTo {
                apps,
                folder: f.name.clone(),
            }),
            None if d.out => Some(Action::Remove { apps }),
            None => None,
        };
        match action {
            Some(a) => self.apps_act(a),
            None => self.apps_layout(),
        }
    }

    /// The tile positions for the current scroll position (without drawing). An open
    /// folder shows its name where the chips are.
    fn apps_layout_grid(&mut self) {
        let chips: Vec<usize> = if self.apps.folder.is_some() {
            Vec::new()
        } else {
            self.apps
                .filters
                .iter()
                .map(|f| f.label().chars().count())
                .collect()
        };
        self.apps.grid = AppGrid::compute(
            &self.cfg,
            &self.layout,
            &self.ws.grid,
            self.apps.shown.len(),
            self.apps.rows,
            self.apps.scroll,
            &chips,
        );
        self.apps.scroll = self.apps.scroll.clamp(0.0, self.apps.grid.max_scroll);
    }

    /// The app under the finger, drawn at the finger.
    fn apps_drag_render(&self) {
        let a = &self.apps;
        let app = a.drag.as_ref().and_then(|d| {
            d.apps
                .first()
                .and_then(|id| a.index_of(id))
                .and_then(|i| a.app(i))
                .map(|app| (d, app))
        });
        let Some((d, app)) = app else {
            self.set("apps-drag-on", Value::Bool(false));
            return;
        };
        let icon = a.icon(app);
        self.set("apps-drag-on", Value::Bool(true));
        self.set("apps-drag-x", num(d.x));
        self.set("apps-drag-y", num(d.y));
        self.set("apps-drag-has-icon", Value::Bool(icon.is_some()));
        self.set("apps-drag-icon", Value::Image(icon.unwrap_or_default()));
        self.set("apps-drag-letter", Value::String(initial(&app.name).into()));
        self.set("apps-drag-color", color(color_of(&app.name)));
        self.set("apps-drag-count", Value::Number(d.apps.len() as f64));
    }

    // ---------- Renaming the open folder ----------

    /// A tap on the open folder's name: type a new one.
    fn apps_rename_start(&mut self) {
        let Some(name) = self.apps.folder.clone() else {
            return;
        };
        if self.apps.rename.is_some() {
            return;
        }
        let len = name.len();
        self.apps.rename = Some(TextEditor::new(name, len, self.cfg.theme.font_size));
        self.pad_keyboard(true);
        self.apps_layout();
    }

    /// Whether the open folder's name is being typed.
    pub(super) fn apps_typing(&self) -> bool {
        self.apps.rename.is_some()
    }

    /// A key while the folder's name is typed: Enter keeps it, Escape drops it.
    pub(super) fn apps_key(&mut self, key: &str, ctrl: bool) {
        let Some(ed) = &mut self.apps.rename else {
            return;
        };
        if matches!(key, "\r" | "\n" | "\t") {
            self.apps_rename_commit();
            return;
        }
        match ed.key(key, ctrl) {
            KeyAction::Done => self.apps_rename_cancel(),
            KeyAction::Changed => {
                // One line.
                ed.text.retain(|c| c != '\n');
                ed.cursor = ed.cursor.min(ed.text.len());
                self.apps_layout();
            }
            KeyAction::Paste => self.field_paste(),
            KeyAction::None => {}
        }
    }

    /// Text from the clipboard for the folder's name.
    pub(super) fn apps_paste(&mut self, text: &str) {
        if let Some(ed) = &mut self.apps.rename {
            ed.insert(&crate::scratchpad::clip::one_line(text));
            self.apps_layout();
        }
    }

    /// Ends typing the name and renames the folder (a name that is empty or unchanged
    /// changes nothing).
    fn apps_rename_commit(&mut self) {
        let Some(ed) = self.apps.rename.take() else {
            return;
        };
        self.pad_keyboard(false);
        let to = ed.text.trim().to_string();
        match self.apps.folder.clone() {
            Some(from) if !to.is_empty() && to != from => {
                self.apps_act(Action::Rename { from, to });
            }
            _ => self.apps_layout(),
        }
    }

    fn apps_rename_cancel(&mut self) {
        if self.apps.rename.take().is_some() {
            self.pad_keyboard(false);
            self.apps_layout();
        }
    }

    /// A finger came down on the icons: with a second one there, pinching changes the
    /// rows (and nothing is tapped, held or scrolled any more until all are lifted).
    pub(super) fn apps_pinch_start(&mut self) {
        // Carrying apps, a second finger collects more instead of pinching.
        if self.apps.pinch.is_some() || self.apps.drag.is_some() {
            return;
        }
        let mut fingers: Vec<(u32, (f32, f32))> = self
            .touches
            .iter()
            .filter(|(_, t)| matches!(t.target, Target::AppsGrid { .. }))
            .map(|(&s, t)| (s, (t.x, t.y)))
            .collect();
        if fingers.len() < 2 {
            return;
        }
        fingers.sort_by_key(|(s, _)| *s);
        let ((a, pa), (b, pb)) = (fingers[0], fingers[1]);
        let g = &mut self.apps;
        g.pinch = Some(RowPinch {
            a,
            b,
            dist: (pa.0 - pb.0).hypot(pa.1 - pb.1),
            rows: g.rows,
        });
        g.pinched = true;
        g.pressed = None;
        g.held = false;
        g.hold_seq += 1;
        g.dragging = false;
        g.samples.clear();
        self.apps_layout();
    }

    /// A pinching finger moved: the rows for the fingers' distance now, the icons between
    /// them stay about where they are.
    fn apps_pinch_move(&mut self) {
        let Some(p) = self.apps.pinch else {
            return;
        };
        let (Some(ta), Some(tb)) = (self.touches.get(&p.a), self.touches.get(&p.b)) else {
            return;
        };
        let dist = (ta.x - tb.x).hypot(ta.y - tb.y);
        let mid = (ta.x + tb.x) / 2.0;
        let rows = pinch_rows(p.rows, p.dist, dist);
        if rows != self.apps.rows {
            self.apps_set_rows(rows, mid);
            self.apps_layout();
        }
    }

    /// Shows `rows` rows, keeping the column at `anchor` (window x) at about the same
    /// place.
    fn apps_set_rows(&mut self, rows: u32, anchor: f32) {
        let a = &mut self.apps;
        let old = a.rows.max(1) as f32;
        let at = (anchor - a.grid.area.x).clamp(0.0, a.grid.area.w.max(0.0));
        // Index of the first tile in the column under the anchor.
        let first = ((a.scroll + at) / a.grid.cell.max(1.0)).floor() * old;
        a.rows = rows.clamp(MIN_ROWS, MAX_ROWS);
        let cell = a.grid.area.h / a.rows as f32;
        a.scroll = ((first / a.rows as f32).floor() * cell - at).max(0.0);
    }

    /// Writes the rows into the config, so that a restart keeps them.
    fn apps_save_rows(&mut self) {
        let rows = self.apps.rows;
        if rows == self.cfg.apps.rows {
            return;
        }
        let saved = match &self.watched.path {
            Some(p) => crate::config::save_rows(p, rows),
            None => Err("No config file to keep the rows in.".into()),
        };
        match saved {
            Ok(()) => {
                self.unwarn(ROWS_WARNING);
                self.reload();
            }
            Err(e) => {
                eprintln!("Saving the rows: {e}");
                // Keep them for this run anyway.
                self.cfg.apps.rows = rows;
                self.warn(ROWS_WARNING, &format!("Rows not saved: {e}"));
            }
        }
    }

    /// A tile was tapped: a folder opens; an app is selected, the second tap in a row
    /// starts it (not while editing).
    fn apps_tap(&mut self, k: usize) {
        let Some(item) = self.apps.shown.get(k).copied() else {
            return;
        };
        let Some(sel) = self.apps.sel_of(item, &self.cfg.apps.folder) else {
            return;
        };
        if let Sel::Folder(n) = &sel {
            self.apps.selected = Some(sel.clone());
            self.apps.last_tap = None;
            if self.apps.editing {
                // Large on the stage, where apps can be dropped; "Open" opens it.
                self.apps_layout();
            } else {
                self.apps_open_folder(n.clone());
            }
            return;
        }
        if self.apps.editing {
            self.apps_layout();
            return;
        }
        let now = Instant::now();
        let double = self
            .apps
            .last_tap
            .as_ref()
            .is_some_and(|(last, t)| *last == sel && now.duration_since(*t) <= DOUBLE_TAP);
        self.apps.selected = Some(sel.clone());
        if !double {
            self.apps.last_tap = Some((sel, now));
            self.apps_layout();
            return;
        }
        self.apps.last_tap = None;
        match (item, sel) {
            (Item::App(i), _) => self.apps_start(i),
            (_, Sel::Folder(n)) => self.apps_open_folder(n),
            _ => self.apps_layout(),
        }
    }

    fn apps_open_folder(&mut self, name: String) {
        let a = &mut self.apps;
        if a.folder.is_none() {
            a.scroll_before = a.scroll;
        }
        a.folder = Some(name);
        a.scroll = 0.0;
        self.apps_refresh();
    }

    fn apps_close_folder(&mut self) {
        self.apps_rename_commit();
        let a = &mut self.apps;
        if a.folder.is_none() {
            return;
        }
        a.folder = None;
        a.scroll = a.scroll_before;
        self.apps_refresh();
    }

    /// Starts app `i`, asking for the workspace first if configured and possible.
    fn apps_start(&mut self, i: usize) {
        let choices = if self.cfg.apps.ask_workspace {
            self.apps_choices(i)
        } else {
            Vec::new()
        };
        if choices.is_empty() {
            self.apps_launch(i, None);
        } else {
            let name = self.apps.app(i).map_or(String::new(), |a| a.name.clone());
            self.apps.ask = Some(Ask {
                title: format!("Start {name} on …"),
                choices,
            });
            self.apps_layout();
        }
    }

    /// The workspaces to start app `app` on: the open ones (shown ones first), then a new
    /// one. Empty without Hyprland or without the workspace list.
    fn apps_choices(&self, app: usize) -> Vec<Choice> {
        let has_socket = hyprctl::socket().is_some_and(|p| p.exists());
        let Some(Ok(l)) = self.ws.listing_ref() else {
            return Vec::new();
        };
        if !has_socket || l.workspaces.is_empty() {
            return Vec::new();
        }
        let special = self.cfg.workspaces.special;
        let mut open: Vec<&crate::workspaces::WsInfo> = l
            .workspaces
            .iter()
            .filter(|w| special || !w.hidden)
            .collect();
        // Stable: within shown and not shown, the list's order (monitor, number).
        open.sort_by_key(|w| !w.active);
        let all = self.apps.list();
        let mut out: Vec<Choice> = open
            .into_iter()
            .map(|w| {
                // The apps on it, by name, each once.
                let mut names: Vec<String> = Vec::new();
                for win in l
                    .windows
                    .iter()
                    .filter(|x| x.workspace.as_deref() == Some(w.name.as_str()))
                {
                    let n = all
                        .iter()
                        .find(|a| a.owns_window(&win.app_id))
                        .map_or_else(|| win.app_id.clone(), |a| a.name.clone());
                    if !n.is_empty() && !names.contains(&n) {
                        names.push(n);
                    }
                }
                let sub = if names.is_empty() {
                    w.output.clone().unwrap_or_default()
                } else {
                    names.join(", ")
                };
                Choice {
                    label: w.name.clone(),
                    sub,
                    active: w.active,
                    action: Action::Launch {
                        app,
                        rule: apps::workspace_rule(&w.name),
                    },
                }
            })
            .collect();
        out.push(Choice {
            label: "+ New".into(),
            sub: "empty workspace".into(),
            active: false,
            action: Action::Launch {
                app,
                rule: "empty".into(),
            },
        });
        out
    }

    /// A folder change (or a choice of the box): written into the config.
    fn apps_act(&mut self, action: Action) {
        if let Action::Launch { app, rule } = action {
            self.apps_launch(app, Some(rule));
            return;
        }
        // A new folder is named after the category of its apps (of the one dragged onto
        // if they differ).
        let group = match &action {
            Action::Merge { apps, onto } => {
                let a = &self.apps;
                let group = |id: &str| a.index_of(id).and_then(|i| a.app(i)).and_then(|a| a.group);
                group(onto).or_else(|| apps.iter().find_map(|id| group(id)))
            }
            _ => None,
        };
        let folders = edit_folders(&self.cfg.apps.folder, &action, group);
        // The open folder by its new name (it stays open).
        if let Action::Rename { from, .. } = &action {
            let old = self.cfg.apps.folder.iter().position(|f| &f.name == from);
            if let Some(f) = old.and_then(|i| folders.get(i)) {
                let a = &mut self.apps;
                if a.folder.as_ref() == Some(from) {
                    a.folder = Some(f.name.clone());
                }
                if a.selected == Some(Sel::Folder(from.clone())) {
                    a.selected = Some(Sel::Folder(f.name.clone()));
                }
            }
        }
        let saved = match &self.watched.path {
            Some(p) => crate::config::save_folders(p, &folders),
            None => Err("No config file to keep the folders in.".into()),
        };
        match saved {
            // Read it back like any change of the file.
            Ok(()) => {
                self.unwarn(FOLDERS_WARNING);
                self.reload();
            }
            Err(e) => {
                eprintln!("Saving the folders: {e}");
                self.warn(FOLDERS_WARNING, &format!("Folders not saved: {e}"));
            }
        }
        if let Action::DeleteFolder { folder } = &action {
            let a = &mut self.apps;
            if a.folder.as_ref() == Some(folder) {
                a.folder = None;
            }
            if a.selected == Some(Sel::Folder(folder.clone())) {
                a.selected = None;
                a.last_tap = None;
            }
        }
        self.apps_refresh();
    }

    /// Starts app `i` (through Hyprland if it runs, on `workspace` if given).
    fn apps_launch(&mut self, i: usize, workspace: Option<String>) {
        let Some(app) = self.apps.app(i) else {
            return;
        };
        let cmd = Launch {
            terminal: &self.cfg.apps.terminal,
            prefix: &self.cfg.apps.prefix,
        }
        .command(app);
        eprintln!(
            "Starting {} ({cmd}){}",
            app.id,
            workspace
                .as_deref()
                .map_or(String::new(), |w| format!(" on workspace {w}"))
        );
        let sock = hyprctl::socket().filter(|p| p.exists());
        std::thread::spawn(move || match sock {
            Some(s) => {
                if let Err(e) = hyprctl::exec(&s, &cmd, workspace.as_deref()) {
                    eprintln!("Starting through Hyprland failed ({e}), starting directly.");
                    crate::exec::spawn(&cmd);
                }
            }
            None => crate::exec::spawn(&cmd),
        });
        self.apps.ask = None;
        if self.cfg.apps.close_after_launch {
            send_to_daemon(&self.writer, ToDaemon::Close);
        } else {
            self.apps_layout();
        }
    }

    /// All fingers gone at once.
    pub(super) fn apps_release(&mut self) {
        let a = &mut self.apps;
        a.hold_seq += 1;
        a.held = false;
        a.pinch = None;
        a.pinched = false;
        let changed = a.pressed.take().is_some()
            || a.hit.take().is_some()
            || a.dragging
            || a.drag.take().is_some();
        a.dragging = false;
        if changed && self.apps_shown() {
            self.apps_layout();
        }
    }

    /// The overview closed: forget the question, stop editing.
    pub(super) fn apps_closed(&mut self) {
        if self.apps.rename.take().is_some() {
            self.pad_keyboard(false);
        }
        self.apps.editing = false;
        self.apps.drag = None;
        self.apps.ask = None;
        self.apps.pressed = None;
        self.apps.hit = None;
        self.apps.hold_seq += 1;
        self.set("apps-ask", Value::Bool(false));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str, apps: &[&str]) -> Folder {
        Folder {
            name: name.into(),
            apps: apps.iter().map(|a| a.to_string()).collect(),
        }
    }

    #[test]
    fn pinching_changes_rows() {
        // Barely moved: the same rows.
        assert_eq!(pinch_rows(3, 200.0, 220.0), 3);
        // Apart: fewer, larger rows; together: more.
        assert_eq!(pinch_rows(3, 200.0, 280.0), 2);
        assert_eq!(pinch_rows(3, 200.0, 150.0), 4);
        assert_eq!(pinch_rows(3, 200.0, 110.0), 5);
        // Within 2 to 5, whatever the fingers do.
        assert_eq!(pinch_rows(3, 200.0, 2000.0), MIN_ROWS);
        assert_eq!(pinch_rows(3, 200.0, 0.0), MAX_ROWS);
        assert_eq!(pinch_rows(4, 0.0, 0.0), 4);
    }

    #[test]
    fn folder_actions() {
        let f = vec![folder("Games", &["a", "b"]), folder("Office", &["c"])];
        // Dragging an app in a folder onto an app in none: a new folder of the two.
        let new = edit_folders(
            &f,
            &Action::Merge {
                apps: vec!["b".into()],
                onto: "x".into(),
            },
            Some("Games"),
        );
        assert_eq!(
            new,
            [
                folder("Games", &["a"]),
                folder("Office", &["c"]),
                folder("Games 2", &["x", "b"])
            ]
        );
        // Onto an app in a folder: into that folder; out of its own, which goes away
        // once empty.
        let into = edit_folders(
            &f,
            &Action::Merge {
                apps: vec!["c".into()],
                onto: "a".into(),
            },
            None,
        );
        assert_eq!(into, [folder("Games", &["a", "b", "c"])]);
        // Onto an app of its own folder: nothing.
        let same = Action::Merge {
            apps: vec!["a".into()],
            onto: "b".into(),
        };
        assert_eq!(edit_folders(&f, &same, None), f);
        let renamed = edit_folders(
            &f,
            &Action::Rename {
                from: "Games".into(),
                to: " Office ".into(),
            },
            None,
        );
        assert_eq!(renamed[0].name, "Office 2");
        let moved = edit_folders(
            &f,
            &Action::AddTo {
                apps: vec!["a".into()],
                folder: "Office".into(),
            },
            None,
        );
        assert_eq!(
            moved,
            [folder("Games", &["b"]), folder("Office", &["c", "a"])]
        );
        // Taking out the last app of a folder removes the folder.
        let out = edit_folders(
            &f,
            &Action::Remove {
                apps: vec!["c".into()],
            },
            None,
        );
        assert_eq!(out, [folder("Games", &["a", "b"])]);
        let gone = edit_folders(
            &f,
            &Action::DeleteFolder {
                folder: "Games".into(),
            },
            None,
        );
        assert_eq!(gone, [folder("Office", &["c"])]);
        assert_eq!(folder_of(&f, "c"), Some(1));
    }

    #[test]
    fn folder_actions_with_several_apps() {
        let f = vec![folder("Games", &["a", "b"]), folder("Office", &["c"])];
        // A stack onto an app in no folder: one new folder of all, the target first.
        let new = edit_folders(
            &f,
            &Action::Merge {
                apps: vec!["x".into(), "c".into(), "y".into()],
                onto: "z".into(),
            },
            None,
        );
        assert_eq!(
            new,
            [
                folder("Games", &["a", "b"]),
                folder("Folder", &["z", "x", "c", "y"])
            ]
        );
        // A stack holding the target app itself: the others still go.
        let with_self = edit_folders(
            &f,
            &Action::Merge {
                apps: vec!["z".into(), "y".into()],
                onto: "z".into(),
            },
            None,
        );
        assert_eq!(with_self.last(), Some(&folder("Folder", &["z", "y"])));
        // Into a folder: apps already in it stay where they are, the rest are added.
        let added = edit_folders(
            &f,
            &Action::AddTo {
                apps: vec!["a".into(), "c".into(), "x".into()],
                folder: "Games".into(),
            },
            None,
        );
        assert_eq!(added, [folder("Games", &["a", "b", "c", "x"])]);
        let out = edit_folders(
            &f,
            &Action::Remove {
                apps: vec!["a".into(), "b".into()],
            },
            None,
        );
        assert_eq!(out, [folder("Office", &["c"])]);
        assert_eq!(folder_of(&f, "x"), None);
    }
}
