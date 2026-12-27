//! State of the overlay and the handling of all messages in the event loop.
//!
//! Split by task: `view` (rendering), `touch` (interaction) and `widgets` (the widgets'
//! commands). The fields are private; the submodules can still see them.

mod apps;
mod config_box;
mod editor;
mod editor_sheet;
mod gestures;
mod gpu;
mod graphs;
mod keys;
mod mirror;
mod mirror_box;
mod scratchpad;
mod stream_input;
mod stream_overlay;
mod streams;
mod switcher;
mod touch;
mod touch_apps;
mod tray;
mod view;
mod volume;
mod warnings;
mod widgets;
mod workspaces;

use crate::config::{self, Color, Config, Kind, CONFIRM_WINDOW};
use crate::exec;
use crate::fog::Fog;
use crate::layout::Layout;
use crate::link::{send_to_daemon, Writer};
use crate::mirror::Mirror;
use crate::open_config;
use crate::outputs::Choice;
use crate::ticker::{FrameClock, Ticker};
use crate::viewport::Viewport;
use layer_shika::calloop::channel::Sender;
use layer_shika::slint::{Image, ModelRc, VecModel};
use layer_shika::slint_interpreter::{ComponentInstance, Value};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::time::Instant;
use touchveil_common::{MirrorMap, ToDaemon, ToOverlay};
pub use tray::View;

/// Id of the config error among the warnings.
const CONFIG_WARNING: &str = "config";
/// Id of the note that the monitor is only a guess.
const MONITOR_WARNING: &str = "monitor";

/// Messages to the event loop.
#[derive(Debug)]
pub enum Msg {
    Daemon(ToOverlay),
    /// Connected to the daemon.
    Online,
    /// Connection to the daemon lost.
    Offline,
    /// The hint of a custom gesture (by its number) may go.
    GestureHintOff(u64),
    /// Look whether the config file changed (while closed; open, it is read on opening).
    ConfigCheck,
    /// Open a view from the tray.
    Tray(View),
    /// The daemon had time to answer the tray's request with this number.
    TrayUnanswered(u64),
    /// "Edit config" in the tray menu.
    OpenConfig,
    /// "Show log" in the tray menu.
    ShowLog,
    /// The config file was opened, or not.
    ConfigOpened(Result<(), String>),
    /// What ▶ Test in the editor's properties printed (its number, the text to show).
    EditTested(u64, String),
    /// Draw the scratchpad's canvas (queued behind the touches, see `pad_render`).
    PadRender,
    /// The scratchpad's export is done: the written files, or what went wrong.
    PadExported(Result<Vec<std::path::PathBuf>, String>),
    /// The note was put on the clipboard as a picture (or why not).
    PadCopied(Result<(), String>),
    /// A key while a scratchpad text box is typed into: its text, and whether Ctrl is held.
    PadKey(String, bool),
    /// A key went up while the overlay has the keyboard (its text).
    PadKeyUp(String),
    /// Time to type the held key again (number of the hold, see `keyrepeat`).
    KeyRepeat(u64),
    /// Text or a picture for the scratchpad (clipboard, or a text file from the picker).
    PadClip(Result<crate::scratchpad::clip::Clip, String>),
    /// The clipboard for a one-line field (number of the field, see `keys`).
    FieldClip(u64, Result<crate::scratchpad::clip::Clip, String>),
    /// Take a screenshot for the scratchpad (control socket, tray): of this monitor, or
    /// of the one in `[scratchpad] screenshot_output`.
    Screenshot(Option<String>),
    /// A screenshot was taken and copied next to the note.
    PadShot(Result<crate::scratchpad::images::Stored, String>),
    /// A picture was copied next to the scratchpad's note.
    PadPicture(Result<crate::scratchpad::images::Stored, String>),
    /// Tracing a picture is done.
    PadVectorized {
        file: String,
        res: Result<([f32; 2], Vec<crate::scratchpad::vector::VShape>), String>,
    },
    /// A preview for the scratchpad's file picker (premultiplied RGBA).
    PadThumb {
        gen: u64,
        index: usize,
        rgba: Vec<u8>,
        w: u32,
        h: u32,
    },
    /// Clock tick for displays.
    Tick,
    /// Result of a read command (state/value/display) for widget `idx` of config generation `gen`.
    Read {
        gen: u64,
        idx: usize,
        /// `None`: nothing to apply (toggle without `state`), only reset `busy`.
        res: Option<exec::Output>,
    },
    /// The mirror has a new frame ready (`Mirror::take`).
    MirrorFrame,
    /// The mirror could not capture; it keeps retrying while it is shown.
    MirrorError(String),
    /// Showing a GPU frame failed; the mirror goes back to shared memory.
    MirrorGpuFailed(String),
    /// Hyprland bound the mirror device of this monitor to it, or did not.
    MirrorBound(String, bool),
    /// Time for the next frame of the fog wall.
    FogFrame,
    /// Time for the next step of the mirror picture's movement (spring, fling, zoom).
    MotionFrame,
    /// The list of workspaces or windows changed, or it cannot be had.
    Workspaces(Result<crate::workspaces::Listing, String>),
    /// New workspace or window previews are ready (`Workspaces::take_thumbs`).
    WorkspaceThumbs,
    /// A new frame of the live view is ready (`Workspaces::take_live`).
    WorkspaceFrame,
    /// The list of streams changed, or it cannot be had.
    Streams(Result<Vec<crate::streams::Source>, String>),
    /// New stream previews are ready (`Streams::take_thumbs`).
    #[cfg_attr(not(feature = "streams"), allow(dead_code))]
    StreamThumbs,
    /// A new frame of the stream shown fullscreen is ready (`Streams::take_live`).
    #[cfg_attr(not(feature = "streams"), allow(dead_code))]
    StreamFrame,
    /// A stream cannot be shown (format, buffers, PipeWire error).
    #[cfg_attr(not(feature = "streams"), allow(dead_code))]
    StreamError(u32, String),
    /// The audio nodes and their volumes, or why there are none.
    Volume(Result<Vec<crate::volume::Channel>, String>),
    /// A first finger on a stream that takes touches waited long enough (`seq`).
    StreamTouchWait(u64),
    /// A line from the program of the fullscreen stream (protocol version 3), on its
    /// connection number `serial`; `None`: the program closed the connection.
    StreamApp {
        serial: u64,
        line: Option<String>,
    },
    /// The installed apps were read (and when their directories last changed).
    Apps(Vec<crate::apps::App>, crate::apps::Stamp),
    /// A finger was held on a gallery tile (the number of that finger down).
    AppsHold(u64),
    /// A dragged app stayed over an icon long enough (`apps_dwell`).
    AppsDwell(u64),
    /// The overlay's monitor went away (unplugged or turned off).
    MonitorGone,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    None,
    Widget(usize),
    Close,
    /// Next to the panel: a tap closes.
    Outside,
    /// Empty area in the panel: pushing back closes.
    Panel {
        start: (f32, f32),
    },
    /// Close button of the mirror view.
    MirrorClose,
    /// Switch button of the mirror view (next monitor).
    MirrorSwitch,
    /// The mirror's picture: two fingers zoom and move it.
    Mirror,
    /// A finger on a stream's picture that goes to the sending program.
    StApp,
    /// Left of the switch button: the workspace overview (or back to it).
    MirrorLeft,
    /// A monitor in the live view's menu.
    WsMenu(usize),
    /// A tab of the overview (workspaces, windows).
    WsTab(usize),
    /// The overview's tiles: a tap picks one, moving scrolls.
    WsGrid {
        start: (f32, f32),
        /// Scroll position when the finger came down.
        scroll: f32,
        /// Moved past the tap distance: scrolls.
        moved: bool,
    },
    /// The list of streams: a tap picks one, moving scrolls.
    /// The volume panel: a slider, a mute button or the space around them.
    Vol(volume::VolHit),
    StGrid {
        start: (f32, f32),
        scroll: f32,
        moved: bool,
    },
    /// A button, chip or choice of the app gallery.
    Apps(apps::AppHit),
    /// The app gallery's icons: a tap selects, moving sideways scrolls.
    AppsGrid {
        start: (f32, f32),
        scroll: f32,
        moved: bool,
    },
    /// A button of the scratchpad's toolbar.
    PadButton(usize),
    /// A field of the scratchpad's popup.
    PadItem(usize),
    /// The scratchpad's canvas: draw, or move and zoom with two fingers.
    PadCanvas,
    /// The tiles of the scratchpad's file picker: a tap picks one, moving scrolls.
    PadPick,
    /// A warning card (pushed away to an edge) or a badge (brings warnings back).
    Warn(crate::warnings::Hit),
    /// "Leave app" in the header of the panel over a touch app.
    LeaveApp,
    /// The ✎ button in the header: opens the layout editor.
    Edit,
    /// Something of the layout editor.
    Editor(editor::EditHit),
    /// The box that asks whether to show a touch app.
    TappAsk(touch_apps::TappHit),
    /// The box that offers to update the config's explanations.
    ConfigBox(config_box::Hit),
    /// The box that asks which monitor to mirror.
    MirrorBox(mirror_box::Hit),
    /// The switcher over a touch app: a tap picks a card, moving sideways scrolls.
    Switcher {
        start: (f32, f32),
        scroll: f32,
        moved: bool,
    },
    /// A button of the touch app shown (its own, protocol version 3), by its id.
    AppButton(u32),
}

struct Touch {
    x: f32,
    y: f32,
    target: Target,
}

/// Runtime state of a widget.
#[derive(Default)]
struct WState {
    pressed_by: Option<u32>,
    on: bool,
    value: f64,
    text: String,
    /// A command of the widget is currently running.
    busy: bool,
    next_poll: Option<Instant>,
    /// A slider's own command worker.
    slider: Option<exec::Coalescer>,
    /// `confirm = true`: first tap happened at this time, waiting for the second.
    armed: Option<Instant>,
    /// Switch: the active case.
    case: Option<usize>,
    /// Switch: the segment under the pressing finger.
    pick: Option<usize>,
}

pub struct Overlay {
    ui: ComponentInstance,
    writer: Writer,
    tx: Sender<Msg>,
    watched: config::Watched,
    cfg: Config,
    gen: u64,
    /// Warning cards (config error and the like).
    warnings: crate::warnings::Warnings,
    layout: Layout,
    size: (f32, f32),
    open: bool,
    states: Vec<WState>,
    /// Pictures of the widgets' `icon` (`None`: missing), filled when first drawn.
    icons: RefCell<HashMap<String, Option<Image>>>,
    /// Their average colors, for the layout editor's look at the contrast.
    icon_colors: RefCell<HashMap<String, Option<Color>>>,
    model: Rc<VecModel<Value>>,
    touches: BTreeMap<u32, Touch>,
    /// Last touch while the overlay was open (for `auto_close_s`).
    last_touch: Instant,
    ticker: Ticker,
    tray: crate::tray::Handle,
    /// Capture thread of the mirror; only works while `mirror_on`.
    mirror: Mirror,
    /// The mirror view is shown instead of the panel.
    mirror_on: bool,
    /// The mirror was opened directly (gesture, tray), not from the panel: closing it
    /// closes the overlay.
    mirror_direct: bool,
    /// Part of the mirrored picture that is shown (zoom and position).
    viewport: Viewport,
    /// Two fingers on the mirror's picture.
    pinch: Option<mirror::Pinch>,
    /// Several fingers swipe to switch the monitor.
    swipe: Option<mirror::Swipe>,
    /// Monitor shown in the mirror (or last shown).
    mirror_output: Option<String>,
    /// Virtual pointer of the pointer mode, connected on first use.
    vpointer: Option<crate::pointer::VirtualPointer>,
    /// Shows GPU frames; `None` if the renderer cannot (no rendering notifier).
    gpu: Option<gpu::Gpu>,
    /// The GPU path failed; shared memory until the overlay restarts.
    gpu_failed: bool,
    /// What the current frames show on the mirrored monitor.
    mirror_area: crate::mirror::Area,
    /// Why touches on the mirror do not arrive as they should.
    mirror_trouble: mirror::Trouble,
    /// Last mirror map sent to the daemon.
    sent_map: Option<MirrorMap>,
    /// Custom gestures that are on, in the order the daemon knows them.
    gestures: Vec<crate::gestures::Ready>,
    /// Last gestures sent to the daemon.
    sent_gestures: Option<touchveil_common::gesture::Gestures>,
    /// Number of the gesture hint shown last (a newer one keeps it up longer).
    gesture_hint_serial: u64,
    /// Binds the mirror devices to their monitors (only in Hyprland).
    binder: Option<crate::hypr::Binder>,
    /// Monitor of the overlay (the touchscreen).
    monitor: String,
    /// Nothing told whether `monitor` is the touchscreen.
    monitor_guessed: bool,
    /// Fog wall of the edge hint (`edge_hint = "fog"`).
    fog: Fog,
    /// Frames of the fog wall, only while it moves.
    fog_clock: FrameClock,
    /// Sampling of the graph widgets.
    graphs: crate::graphs::Graphs,
    /// What the graphs were started for (restart only when it changes).
    graph_key: Vec<(usize, Kind, Option<u64>)>,
    /// `graphs.version()` when the graphs were last drawn.
    graph_seen: u64,
    /// Warning shown per line (its id and text).
    graph_errors: Vec<Option<(String, String)>>,
    /// The mirror's picture moves on its own (springs back, glides, zooms).
    motion: Option<mirror::Motion>,
    /// Frames of `motion`, only while there is one.
    motion_clock: FrameClock,
    /// Two-finger taps on the mirror's picture (double tap zooms).
    taps: crate::motion::Taps,
    /// The last fog frame took long: skip the next one to leave time for the rest.
    fog_skip: bool,
    /// A full-screen view (overview, gallery, mirror, ...) covered the panel at the last
    /// message: the fog wall follows the panel only while none does.
    fog_covered: bool,
    /// Thread with the list of workspaces and their pictures.
    workspaces: crate::workspaces::Workspaces,
    /// Overview of workspaces and windows, and their live view.
    ws: workspaces::WsView,
    /// Thread with the PipeWire connection of the streams.
    streams: crate::streams::Streams,
    /// List of streams and the stream shown fullscreen.
    st: streams::StView,
    tapps: touch_apps::TouchApps,
    /// Offers once to update the config's explanations.
    config_box: config_box::ConfigBox,
    /// Asks which monitor to mirror while none is set.
    mirror_box: mirror_box::MirrorBox,
    /// The bar to leave a touch app or go to another one.
    sw: switcher::Switcher,
    /// Widgets and buttons over the touch app shown.
    sov: stream_overlay::SovView,
    /// Thread with the PipeWire connection of the volume panel.
    volume: crate::volume::Volume,
    /// The volume panel.
    vol: volume::VolView,
    /// The scratchpad.
    pad: scratchpad::PadView,
    /// Runtime control of the layer surface (keyboard focus for the scratchpad's text).
    shell: Option<layer_shika::ShellControl>,
    /// The app gallery (its own view, in the frame of the overview).
    apps: apps::AppsView,
    /// The layout editor, while it is open.
    edit: Option<editor::EditView>,
    /// What the tray asked the daemon to open.
    asked: tray::Asked,
    /// Held keys and their repeat while the overlay has the keyboard.
    keys: keys::Keys,
}

impl Overlay {
    /// Lets the overlay change its layer surface at runtime (keyboard focus).
    pub fn set_shell(&mut self, shell: layer_shika::ShellControl) {
        self.shell = Some(shell);
    }

    /// Creates the overlay and applies the config read at startup.
    pub fn new(
        ui: ComponentInstance,
        writer: Writer,
        tx: Sender<Msg>,
        watched: config::Watched,
        first: Result<Config, String>,
        monitor: Choice,
        tray: crate::tray::Handle,
    ) -> Self {
        let model = Rc::new(VecModel::<Value>::default());
        if let Err(e) = ui.set_property("widgets", Value::Model(ModelRc::from(model.clone()))) {
            eprintln!("Property widgets: {e:?}");
        }
        let mut overlay = Overlay {
            ui,
            writer,
            ticker: Ticker::new(tx.clone()),
            keys: keys::Keys::new(tx.clone()),
            tray,
            mirror: Mirror::spawn(tx.clone()),
            mirror_on: false,
            mirror_direct: false,
            viewport: Viewport::new(8.0),
            pinch: None,
            swipe: None,
            mirror_output: None,
            vpointer: None,
            gpu: None,
            gpu_failed: false,
            mirror_area: None,
            mirror_trouble: Default::default(),
            sent_map: None,
            gestures: Vec::new(),
            sent_gestures: None,
            gesture_hint_serial: 0,
            binder: crate::hypr::Binder::spawn(tx.clone()),
            monitor: monitor.name,
            monitor_guessed: monitor.guessed,
            fog: Fog::default(),
            fog_clock: FrameClock::new(tx.clone(), || Msg::FogFrame),
            graphs: crate::graphs::Graphs::none(),
            graph_key: Vec::new(),
            graph_seen: 0,
            graph_errors: Vec::new(),
            motion: None,
            motion_clock: FrameClock::new(tx.clone(), || Msg::MotionFrame),
            taps: Default::default(),
            fog_skip: false,
            fog_covered: false,
            workspaces: crate::workspaces::Workspaces::spawn(tx.clone()),
            ws: workspaces::WsView::new(),
            streams: crate::streams::Streams::spawn(tx.clone()),
            st: streams::StView::new(),
            tapps: touch_apps::TouchApps::new(),
            config_box: config_box::ConfigBox::new(watched.path.as_deref()),
            mirror_box: Default::default(),
            sw: switcher::Switcher::new(),
            sov: stream_overlay::SovView::new(),
            volume: crate::volume::Volume::spawn(tx.clone()),
            vol: volume::VolView::new(),
            pad: scratchpad::PadView::new(),
            shell: None,
            apps: apps::AppsView::new(),
            edit: None,
            asked: tray::Asked::default(),
            tx,
            watched,
            cfg: Config::default(),
            gen: 0,
            warnings: crate::warnings::Warnings::default(),
            layout: Layout::default(),
            size: (0.0, 0.0),
            open: false,
            states: Vec::new(),
            icons: RefCell::default(),
            icon_colors: RefCell::default(),
            model,
            touches: BTreeMap::new(),
            last_touch: Instant::now(),
        };
        overlay.ws.install(&overlay.ui);
        overlay.st.install(&overlay.ui);
        overlay.tapps.install(&overlay.ui);
        overlay.config_box.install(&overlay.ui);
        overlay.sw.install(&overlay.ui);
        overlay.sov.install(&overlay.ui);
        overlay.vol.install(&overlay.ui);
        overlay.pad.install(&overlay.ui, overlay.tx.clone());
        overlay.apps.install(&overlay.ui);
        gestures::watch_config(overlay.tx.clone());
        let g = gpu::Gpu::default();
        if g.install(&overlay.ui, overlay.tx.clone()) {
            overlay.gpu = Some(g);
        }
        let error = first.as_ref().err().cloned();
        overlay.apply_config(first.unwrap_or_default());
        if let Some(e) = error {
            eprintln!("Config: {e}");
            overlay.warn(CONFIG_WARNING, &format!("Config error:\n{e}"));
        }
        if overlay.monitor_guessed {
            let text = format!(
                "Several monitors, and none is set as the touchscreen: using {}.\n\
                 If that is wrong, set monitor under [overlay] in config.toml and restart Touchveil.",
                overlay.monitor
            );
            overlay.warn(MONITOR_WARNING, &text);
        }
        overlay
    }

    // ---------- Messages ----------

    pub(super) fn close(&mut self) {
        // Closing throws unsaved layout changes away.
        self.edit_end(false);
        self.asked.clear();
        if self.open
            && !self.mirror_on
            && !self.ws.on
            && !self.st.on
            && !self.pad.on
            && !self.vol.on
            && !self.sw.alone()
        {
            // The panel sinks back into the fog.
            self.fog.closing();
            self.fog_start();
        }
        self.sw_close();
        self.open = false;
        self.graphs.set_open(false);
        self.warn_closed();
        self.sync_veil();
        self.close_overview();
        self.close_streams();
        self.close_mirror();
        self.tapp_closed();
        self.config_box_closed();
        self.mirror_box_close();
        self.st_want();
        self.close_volume();
        self.vol_want();
        self.close_pad();
        self.ticker.stop();
        self.release_all();
        self.disarm_all();
        self.glide_to(0.0);
        self.push_touches();
    }

    pub(super) fn set_tray_connected(&self, connected: bool) {
        self.tray.update(move |t| t.connected = connected);
    }

    /// The daemon opened the overlay (gesture or tray).
    fn opened(&mut self) {
        self.reload();
        self.relayout();
        self.set_hint(None);
        self.open = true;
        self.graphs.set_open(true);
        self.graph_seen = u64::MAX; // draw the graphs right away
        self.warn_opened();
        self.sync_veil();
        self.glide_to(1.0);
        self.fog_start();
        for i in self.live_widgets() {
            self.read(i);
        }
        self.last_touch = Instant::now();
        // The clock only runs when something needs it.
        let o = &self.cfg.overlay;
        let needs_tick = o.auto_close_s > 0
            || self.warn_needs_tick()
            || self.cfg.all_widgets().any(|(_, w)| {
                w.confirm || matches!(w.kind, Kind::Display { .. } | Kind::Graph { .. })
            });
        if needs_tick {
            self.ticker.start();
        }
        self.tray_opened();
        self.tapp_opened();
        self.config_box_opened();
        self.st_want();
        self.vol_want();
        // A new config (colors, size) applies to the scratchpad too.
        if self.pad.on {
            self.pad_layout();
        }
    }

    pub fn handle(&mut self, msg: Msg) {
        self.handle_msg(msg);
        self.fog_follow_views();
    }

    fn handle_msg(&mut self, msg: Msg) {
        if let Msg::Daemon(m) = &msg {
            self.sw_make_way(m);
        }
        match msg {
            Msg::Daemon(ToOverlay::Progress(p)) => {
                self.relayout();
                self.fog_start();
                // The daemon sends 0 when the gesture is cancelled: glide back.
                if p > 0.0 {
                    self.follow(p as f64);
                } else {
                    self.glide_to(0.0);
                }
            }
            Msg::Daemon(ToOverlay::Hint { x, y }) => self.set_hint(Some((x, y))),
            Msg::Daemon(ToOverlay::HintOff) => self.set_hint(None),
            Msg::Daemon(ToOverlay::Open) => self.opened(),
            Msg::Daemon(ToOverlay::Gesture { index, step }) => {
                self.gesture_fired(index as usize, step);
            }
            Msg::GestureHintOff(serial) => self.gesture_hint_off(serial),
            // Custom gestures should follow the config without opening the overlay first.
            Msg::ConfigCheck if !self.open => self.reload(),
            Msg::ConfigCheck => {}
            Msg::Daemon(ToOverlay::MirrorProgress(p)) => {
                self.relayout();
                if p > 0.0 {
                    if !self.mirror_on {
                        self.open_mirror(true, None);
                    }
                    self.follow(p as f64);
                } else {
                    self.glide_to(0.0);
                    self.close_mirror();
                }
            }
            Msg::Daemon(ToOverlay::PadProgress(p)) => {
                self.relayout();
                if p > 0.0 {
                    if !self.pad.on {
                        self.open_pad(true);
                    }
                    self.follow(p as f64);
                } else {
                    self.glide_to(0.0);
                    self.close_pad();
                }
            }
            Msg::Daemon(ToOverlay::SwitcherProgress(p)) => {
                self.relayout();
                if p > 0.0 {
                    if !self.sw.on() {
                        self.sw_open_alone();
                    }
                    self.follow(p as f64);
                } else {
                    self.glide_to(0.0);
                    self.sw_close();
                }
            }
            Msg::Daemon(ToOverlay::OpenSwitcher) => {
                self.relayout();
                if !self.sw.on() {
                    self.sw_open_alone();
                }
                self.opened();
            }
            Msg::Daemon(ToOverlay::OpenPad) => {
                self.relayout();
                if !self.pad.on {
                    self.open_pad(true);
                }
                self.opened();
            }
            Msg::Daemon(ToOverlay::OpenMirror) => {
                if !self.mirror_on {
                    self.open_mirror(true, None);
                }
                self.opened();
            }
            Msg::Online => {
                self.set_tray_connected(true);
                self.sent_map = None; // a new daemon connection starts without a map
                self.sent_gestures = None; // nor gestures
                                           // The config may have changed while nobody told the daemon.
                send_to_daemon(&self.writer, ToDaemon::Reload);
                self.send_gestures();
                self.config_box_ask();
            }
            Msg::Offline => {
                self.set_tray_connected(false);
                self.tray_offline();
                self.set_hint(None);
                self.close();
            }
            Msg::Tray(view) => self.tray_open(view),
            Msg::TrayUnanswered(serial) => self.tray_unanswered(serial),
            Msg::OpenConfig => self.open_config(),
            Msg::ShowLog => open_config::show_log(self.open_settings()),
            Msg::ConfigOpened(res) => self.config_opened(res),
            Msg::Volume(l) => self.vol_listing(l),
            Msg::PadExported(res) => self.pad_exported(res),
            Msg::PadCopied(res) => self.pad_copied(res),
            Msg::PadKey(key, ctrl) => self.key_down(&key, ctrl),
            Msg::PadKeyUp(key) => self.key_up(&key),
            Msg::KeyRepeat(gen) => self.key_repeat(gen),
            Msg::EditTested(seq, out) => self.sheet_tested(seq, out),
            Msg::PadClip(res) => self.pad_clip(res),
            Msg::FieldClip(field, res) => self.field_clip(field, res),
            Msg::PadPicture(res) => self.pad_picture(res),
            Msg::Screenshot(output) => self.screenshot(output),
            Msg::PadShot(res) => self.pad_shot(res),
            Msg::PadVectorized { file, res } => self.pad_vectorized(file, res),
            Msg::PadThumb {
                gen,
                index,
                rgba,
                w,
                h,
            } => self.pad_thumb(gen, index, rgba, w, h),
            Msg::PadRender => self.pad_draw(),
            Msg::Daemon(
                ev @ (ToOverlay::PointerDown { .. }
                | ToOverlay::PointerMove { .. }
                | ToOverlay::PointerUp),
            ) => self.pointer_event(ev),
            Msg::Daemon(ToOverlay::Close) => self.close(),
            Msg::Daemon(ToOverlay::Down { slot, x, y }) if self.open => {
                self.last_touch = Instant::now();
                // The window may have changed size while open (resolution, scale,
                // rotation): hit testing must use the layout Slint draws.
                self.relayout();
                let (x, y) = self.to_window(x, y);
                self.touch_down(slot, x, y);
                self.push_touches();
            }
            Msg::Daemon(ToOverlay::Move { slot, x, y }) if self.open => {
                self.last_touch = Instant::now();
                let (x, y) = self.to_window(x, y);
                self.touch_move(slot, x, y);
                self.push_touches();
            }
            Msg::Daemon(ToOverlay::Up { slot }) => {
                self.last_touch = Instant::now();
                self.touch_up(slot);
                self.push_touches();
            }
            Msg::Daemon(ToOverlay::Down { .. } | ToOverlay::Move { .. }) => {}
            Msg::Tick if self.open => {
                let now = Instant::now();
                self.warn_tick(now);
                for i in self.live_widgets() {
                    let due = matches!(self.widget(i).kind, Kind::Display { .. })
                        && self.wstate(i).next_poll.is_some_and(|t| now >= t);
                    if due {
                        self.read(i);
                    }
                    let expired = self
                        .wstate(i)
                        .armed
                        .is_some_and(|t| now >= t + CONFIRM_WINDOW);
                    if expired {
                        self.wstate_mut(i).armed = None;
                        self.sync(i);
                    }
                }
                self.graphs_tick();
                self.pad_tick(now);
                // Not while writing in the scratchpad.
                let idle = u64::from(self.cfg.overlay.auto_close_s);
                if idle > 0
                    && !self.pad.on
                    && self.edit.is_none()
                    && self.touches.is_empty()
                    && now.duration_since(self.last_touch).as_secs() >= idle
                {
                    self.last_touch = now; // do not send again until the daemon closes
                    self.close_panel();
                }
            }
            Msg::Tick => {}
            Msg::Read { gen, idx, res } => self.on_read(gen, idx, res),
            Msg::MirrorFrame => self.show_mirror_frame(),
            Msg::MirrorError(e) => self.mirror_error(e),
            Msg::MirrorBound(output, ok) => self.mirror_bound(output, ok),
            Msg::Daemon(ToOverlay::MirrorNoTouch) => self.mirror_no_touch(),
            Msg::MirrorGpuFailed(e) => self.gpu_failed(e),
            Msg::FogFrame => self.fog_frame(),
            Msg::MotionFrame => self.motion_frame(),
            Msg::Workspaces(l) => self.ws_listing(l),
            Msg::WorkspaceThumbs => self.ws_thumbs(),
            Msg::WorkspaceFrame => self.ws_frame(),
            Msg::Streams(l) => self.st_listing(l),
            Msg::StreamThumbs => self.st_thumbs(),
            Msg::StreamFrame => self.st_frame(),
            Msg::StreamError(id, e) => self.st_error(id, e),
            Msg::StreamTouchWait(seq) => self.st_input_waited(seq),
            Msg::StreamApp { serial, line } => self.st_input_app(serial, line),
            Msg::Apps(list, stamp) => self.apps_scanned(list, stamp),
            Msg::AppsHold(seq) => self.apps_hold(seq),
            Msg::AppsDwell(seq) => self.apps_dwell(seq),
            Msg::MonitorGone => {
                eprintln!("Monitor {} is gone, starting over.", self.monitor);
                self.pad.save_now();
                crate::restart(&Choice {
                    name: self.monitor.clone(),
                    guessed: self.monitor_guessed,
                });
            }
        }
    }
}
