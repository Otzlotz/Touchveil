//! Workspaces and windows: the list of all workspaces (ext-workspace-v1) and windows
//! (ext-foreign-toplevel-list-v1), switching to one, and pictures of them
//! (ext-image-copy-capture-v1), in a thread with its own Wayland connection, like the
//! mirror.
//!
//! Pictures of windows come from `ext_foreign_toplevel_image_capture_source_manager_v1`;
//! Hyprland renders a window on its own for it, also one on a hidden workspace. Where a
//! window is, the focus history and focusing or moving a window come from Hyprland's
//! command socket (`hyprctl`).
//!
//! Pictures of workspaces that are not shown come from Hyprland's
//! `hyprland_workspace_image_capture_source_v1`: Hyprland renders such a workspace just
//! for the capture. Without it, only the workspaces shown on a monitor get a picture
//! (`ext_output_image_capture_source_manager_v1`), the others keep their last one.
//!
//! The event loop says what it wants (`Want`): small previews of some workspaces, at most
//! `refresh` times a second, and/or one workspace in full size at `fps` (the live view).
//! Captures run one after another, so only one buffer per size is needed. While nothing
//! is wanted the connection is closed and the thread sleeps.

use crate::app::Msg;
use crate::mirror::{layout, Frame};
use crate::shm::ShmMap;
use crate::upright::{self, Transform};
use layer_shika::calloop::channel::Sender;
use std::collections::HashMap;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{backend::ObjectId, WEnum};
use wayland_client::{event_created_child, Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::{
    ext_foreign_toplevel_handle_v1 as toplevel_v1, ext_foreign_toplevel_list_v1 as toplevel_list_v1,
};
use wayland_protocols::ext::image_capture_source::v1::client::{
    ext_foreign_toplevel_image_capture_source_manager_v1 as toplevel_source_v1,
    ext_image_capture_source_v1 as source_v1,
    ext_output_image_capture_source_manager_v1 as output_source_v1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::{
    ext_image_copy_capture_frame_v1 as frame_v1,
    ext_image_copy_capture_manager_v1 as copy_manager_v1,
    ext_image_copy_capture_session_v1 as session_v1,
};
use wayland_protocols::ext::workspace::v1::client::{
    ext_workspace_group_handle_v1 as group_v1, ext_workspace_handle_v1 as handle_v1,
    ext_workspace_manager_v1 as manager_v1,
};

/// Hyprland's capture source for workspaces, generated from its protocol file.
#[allow(
    dead_code,
    non_camel_case_types,
    unused_imports,
    missing_docs,
    clippy::all
)]
pub mod hyprland {
    use wayland_client;
    use wayland_client::protocol::*;
    use wayland_protocols::ext::image_capture_source::v1::client::*;
    use wayland_protocols::ext::workspace::v1::client::*;

    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        use wayland_protocols::ext::image_capture_source::v1::client::__interfaces::*;
        use wayland_protocols::ext::workspace::v1::client::__interfaces::*;
        wayland_scanner::generate_interfaces!(
            "protocols/hyprland-workspace-image-capture-source-v1.xml"
        );
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!(
        "protocols/hyprland-workspace-image-capture-source-v1.xml"
    );
}

use hyprland::hyprland_workspace_image_capture_source_manager_v1 as hypr_source_v1;

pub mod appicon;
pub mod hyprctl;

/// What a picture shows: a workspace or a window (by their key).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pic {
    Ws(u32),
    Win(u32),
}

/// A window as the overlay shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct WinInfo {
    /// Stays the same while the window exists.
    pub key: u32,
    pub title: String,
    pub app_id: String,
    /// Name of its workspace (from Hyprland).
    pub workspace: Option<String>,
    /// Monitor it is on (from Hyprland).
    pub output: Option<String>,
    /// 0 = focused now, 1 = the one before, ...; `None` = never focused or unknown.
    pub recent: Option<u32>,
    /// The app's icon.
    pub icon: Option<std::path::PathBuf>,
}

/// A workspace as the overlay shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct WsInfo {
    /// Stays the same while the workspace exists.
    pub key: u32,
    pub name: String,
    /// Monitor it belongs to (connector name), if known.
    pub output: Option<String>,
    /// Shown on its monitor right now.
    pub active: bool,
    pub urgent: bool,
    /// Not meant to be shown in a list (Hyprland: special workspaces).
    pub hidden: bool,
}

/// What the compositor can picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Previews {
    /// Every workspace (Hyprland's workspace source).
    All,
    /// Only those shown on a monitor (the monitor's picture).
    Shown,
    /// None (no image copy capture).
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Listing {
    /// Sorted: by monitor, then by number or name.
    pub workspaces: Vec<WsInfo>,
    /// All monitors, in the order the compositor announced them.
    pub outputs: Vec<String>,
    pub previews: Previews,
    /// Why there are no workspaces (the compositor lacks ext-workspace-v1).
    pub no_workspaces: Option<String>,
    /// All windows, in the order they appeared.
    pub windows: Vec<WinInfo>,
    /// Why there are no windows (the compositor lacks ext-foreign-toplevel-list-v1).
    pub no_windows: Option<String>,
    /// Windows can have pictures.
    pub window_previews: bool,
    /// Windows can be focused and moved (Hyprland's command socket).
    pub window_switch: bool,
}

/// What the event loop wants from the thread.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Want {
    /// Keep the list up to date (and connected).
    pub on: bool,
    /// Keep the window list up to date, with where each window is (Hyprland).
    pub windows: bool,
    /// Workspaces and windows that need a preview, most important first.
    pub thumbs: Vec<Pic>,
    /// Largest preview size in pixels.
    pub thumb_size: (u32, u32),
    /// Time between two previews of the same workspace; `None` = only once.
    pub refresh: Option<Duration>,
    /// Previews with wallpaper and panels (`false`: only the windows).
    pub everything: bool,
    /// The workspace or window of the live view, in full size.
    pub live: Option<Pic>,
    pub fps: u32,
}

/// Switch to a workspace: move it to `output` first if that is not its monitor.
#[derive(Clone, Debug, PartialEq)]
pub struct Show {
    pub key: u32,
    pub output: Option<String>,
}

/// Focus a window, or move it to `output` and focus it there.
#[derive(Clone, Debug, PartialEq)]
pub struct FocusWindow {
    pub key: u32,
    pub output: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
enum Action {
    Show(Show),
    Focus(FocusWindow),
}

struct Shared {
    want: Mutex<Want>,
    actions: Mutex<Vec<Action>>,
    /// New previews the event loop has not taken yet.
    thumbs: Mutex<Vec<(Pic, Frame)>>,
    /// Newest frame of the live view.
    live: Mutex<Option<(Pic, Frame)>>,
    /// Wakes the thread from its poll when the event loop changed something.
    wake: OwnedFd,
}

impl Shared {
    fn poke(&self) {
        let one: u64 = 1;
        unsafe { libc::write(self.wake.as_raw_fd(), (&raw const one).cast(), 8) };
    }

    fn drain(&self) {
        let mut v: u64 = 0;
        unsafe { libc::read(self.wake.as_raw_fd(), (&raw mut v).cast(), 8) };
    }
}

/// Handle in the event loop; the thread lives as long as the overlay.
pub struct Workspaces {
    shared: Arc<Shared>,
}

impl Workspaces {
    pub fn spawn(tx: Sender<Msg>) -> Self {
        let fd = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        assert!(fd >= 0, "eventfd: {}", std::io::Error::last_os_error());
        let shared = Arc::new(Shared {
            want: Mutex::new(Want::default()),
            actions: Mutex::new(Vec::new()),
            thumbs: Mutex::new(Vec::new()),
            live: Mutex::new(None),
            wake: unsafe { OwnedFd::from_raw_fd(fd) },
        });
        let s = shared.clone();
        std::thread::spawn(move || worker(&s, &tx));
        Self { shared }
    }

    pub fn set(&self, want: Want) {
        let mut w = self.shared.want.lock().unwrap();
        if *w != want {
            if want.live != w.live {
                self.shared.live.lock().unwrap().take();
            }
            *w = want;
            drop(w);
            self.shared.poke();
        }
    }

    pub fn show(&self, s: Show) {
        self.shared.actions.lock().unwrap().push(Action::Show(s));
        self.shared.poke();
    }

    pub fn focus_window(&self, f: FocusWindow) {
        self.shared.actions.lock().unwrap().push(Action::Focus(f));
        self.shared.poke();
    }

    pub fn take_thumbs(&self) -> Vec<(Pic, Frame)> {
        std::mem::take(&mut *self.shared.thumbs.lock().unwrap())
    }

    pub fn take_live(&self) -> Option<(Pic, Frame)> {
        self.shared.live.lock().unwrap().take()
    }
}

fn worker(shared: &Shared, tx: &Sender<Msg>) {
    let mut session: Option<Session> = None;
    loop {
        let want = shared.want.lock().unwrap().clone();
        // A switch asked for just before closing still goes out.
        let pending = !shared.actions.lock().unwrap().is_empty();
        if !want.on && !pending {
            session = None;
            shared.drain();
            wait(shared, None, None);
            continue;
        }
        if session.is_none() {
            match Session::connect() {
                Ok(s) => session = Some(s),
                Err(e) => {
                    if tx.send(Msg::Workspaces(Err(e))).is_err() {
                        return;
                    }
                    wait(shared, None, Some(Duration::from_secs(2)));
                    shared.drain();
                    continue;
                }
            }
        }
        let s = session.as_mut().unwrap();
        if let Err(e) = s.step(&want, shared, tx) {
            session = None;
            if tx.send(Msg::Workspaces(Err(e))).is_err() {
                return;
            }
            wait(shared, None, Some(Duration::from_secs(2)));
            shared.drain();
        }
    }
}

/// Waits for the wake fd, `fd` (if any) or the timeout.
fn wait(shared: &Shared, fd: Option<i32>, timeout: Option<Duration>) -> bool {
    let mut pfds = [
        libc::pollfd {
            fd: shared.wake.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        },
        libc::pollfd {
            fd: fd.unwrap_or(-1),
            events: libc::POLLIN,
            revents: 0,
        },
    ];
    let ms = timeout.map_or(-1, |t| t.as_millis().min(60_000) as i32);
    let n = unsafe { libc::poll(pfds.as_mut_ptr(), 2, ms) };
    n > 0 && pfds[1].revents != 0
}

struct WsEntry {
    handle: handle_v1::ExtWorkspaceHandleV1,
    name: String,
    coords: Vec<u32>,
    state: u32,
    group: Option<ObjectId>,
}

struct TlEntry {
    handle: toplevel_v1::ExtForeignToplevelHandleV1,
    title: String,
    app_id: String,
    identifier: String,
    /// The first `done` arrived (title and app id are complete).
    ready: bool,
}

#[derive(Default)]
struct State {
    outputs: Vec<(wl_output::WlOutput, Option<String>)>,
    shm: Option<wl_shm::WlShm>,
    manager: Option<manager_v1::ExtWorkspaceManagerV1>,
    copy: Option<copy_manager_v1::ExtImageCopyCaptureManagerV1>,
    hypr: Option<hypr_source_v1::HyprlandWorkspaceImageCaptureSourceManagerV1>,
    output_source: Option<output_source_v1::ExtOutputImageCaptureSourceManagerV1>,
    toplevel_source: Option<toplevel_source_v1::ExtForeignToplevelImageCaptureSourceManagerV1>,
    toplevel_list: Option<toplevel_list_v1::ExtForeignToplevelListV1>,
    /// Windows by their key (protocol id of the handle).
    toplevels: HashMap<u32, TlEntry>,
    /// Global name of the workspace manager, bound after the outputs.
    manager_global: Option<u32>,
    /// Workspaces by their key (protocol id of the handle).
    workspaces: HashMap<u32, WsEntry>,
    /// Groups (one per monitor in Hyprland) and their outputs.
    groups: HashMap<ObjectId, (group_v1::ExtWorkspaceGroupHandleV1, Vec<ObjectId>)>,
    /// A `done` arrived: the list may have changed.
    changed: bool,
    /// Capture sessions by picture.
    sessions: HashMap<Pic, SessionInfo>,
    /// The frame being captured.
    frame: Option<FrameState>,
}

#[derive(Default)]
struct SessionInfo {
    size: Option<(u32, u32)>,
    formats: Vec<wl_shm::Format>,
    /// Constraints complete (`done`).
    ready: bool,
    stopped: bool,
}

impl SessionInfo {
    /// The compositor sends the constraints again as a whole (formats and size in any
    /// order, then `done`): the first event after a `done` starts a new set.
    fn new_set(&mut self) {
        if self.ready {
            self.ready = false;
            self.size = None;
            self.formats.clear();
        }
    }
}

struct FrameState {
    key: Pic,
    ready: bool,
    failed: Option<WEnum<frame_v1::FailureReason>>,
}

/// One capture session of a workspace.
struct Capture {
    source: source_v1::ExtImageCaptureSourceV1,
    session: session_v1::ExtImageCopyCaptureSessionV1,
    /// Made from the monitor's picture (only valid while the workspace is shown there).
    via_output: Option<String>,
    everything: bool,
    opened: Instant,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.session.destroy();
        self.source.destroy();
    }
}

struct Buffer {
    key: (u32, u32, wl_shm::Format),
    buffer: wl_buffer::WlBuffer,
    pool: wl_shm_pool::WlShmPool,
    mem: ShmMap,
}

impl Drop for Buffer {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
    }
}

struct Session {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    captures: HashMap<Pic, Capture>,
    /// Pictures whose capture failed: not before this time again.
    retry: HashMap<Pic, Instant>,
    /// When each preview is due next (missing: now).
    due: HashMap<Pic, Instant>,
    buffer: Option<Buffer>,
    /// Frame in flight, with what it is for.
    inflight: Option<(frame_v1::ExtImageCopyCaptureFrameV1, bool)>,
    /// When the next live frame is due.
    next_live: Instant,
    sent: Option<Listing>,
    /// Hyprland's command socket (window positions, focus history, focusing).
    hyprctl: Option<std::path::PathBuf>,
    /// Hyprland's windows by stable id, and when to ask again.
    clients: HashMap<String, hyprctl::Client>,
    clients_due: Instant,
    /// Icons by app id.
    icons: HashMap<String, Option<std::path::PathBuf>>,
}

impl Drop for Session {
    fn drop(&mut self) {
        if let Some((f, _)) = self.inflight.take() {
            f.destroy();
        }
        self.captures.clear();
        if let Some(m) = &self.state.manager {
            m.stop();
        }
        if let Some(l) = &self.state.toplevel_list {
            l.stop();
        }
        let _ = self.conn.flush();
    }
}

fn wl_err(e: &dyn std::fmt::Display) -> String {
    format!("Wayland: {e}")
}

impl Session {
    fn connect() -> Result<Self, String> {
        let conn = connect()?;
        let mut queue = conn.new_event_queue();
        let registry = conn.display().get_registry(&queue.handle(), ());
        let mut state = State::default();
        // Globals and binds, then the names of the outputs.
        for _ in 0..2 {
            queue.roundtrip(&mut state).map_err(|e| wl_err(&e))?;
        }
        // The workspace manager last, so that the groups can name their outputs.
        if let Some(name) = state.manager_global {
            state.manager = Some(registry.bind(name, 1, &queue.handle(), ()));
        } else if state.toplevel_list.is_none() {
            return Err(format!("{NO_WORKSPACES} {NO_WINDOWS}"));
        }
        queue.roundtrip(&mut state).map_err(|e| wl_err(&e))?;
        Ok(Self {
            conn,
            queue,
            state,
            captures: HashMap::new(),
            retry: HashMap::new(),
            due: HashMap::new(),
            buffer: None,
            inflight: None,
            next_live: Instant::now(),
            sent: None,
            hyprctl: hyprctl::socket(),
            clients: HashMap::new(),
            clients_due: Instant::now(),
            icons: HashMap::new(),
        })
    }

    /// One round: events, list, switching, captures; then waits for something to do.
    fn step(&mut self, want: &Want, shared: &Shared, tx: &Sender<Msg>) -> Result<(), String> {
        self.queue
            .dispatch_pending(&mut self.state)
            .map_err(|e| wl_err(&e))?;
        let actions = std::mem::take(&mut *shared.actions.lock().unwrap());
        for a in actions {
            match a {
                Action::Show(s) => self.show(&s),
                Action::Focus(f) => self.focus(&f),
            }
        }
        let clients_due = want.windows && self.update_clients();
        if std::mem::take(&mut self.state.changed) || clients_due || self.sent.is_none() {
            let listing = self.listing();
            if self.sent.as_ref() != Some(&listing) {
                self.sent = Some(listing.clone());
                if tx.send(Msg::Workspaces(Ok(listing))).is_err() {
                    return Ok(());
                }
            }
        }
        self.finish_frame(want, shared, tx)?;
        self.sync_captures(want);
        let mut next = self.start_frame(want)?;
        if want.windows && self.hyprctl.is_some() {
            next = Some(next.map_or(self.clients_due, |n| n.min(self.clients_due)));
        }
        self.conn.flush().map_err(|e| wl_err(&e))?;

        // Wait for events, a change from the event loop or the next due capture.
        let timeout = next.map(|t| t.saturating_duration_since(Instant::now()));
        if let Some(guard) = self.queue.prepare_read() {
            let fd = guard.connection_fd().as_raw_fd();
            if wait(shared, Some(fd), timeout) {
                guard.read().map_err(|e| wl_err(&e))?;
            }
        }
        shared.drain();
        Ok(())
    }

    fn output_name(&self, id: &ObjectId) -> Option<String> {
        self.state
            .outputs
            .iter()
            .find(|(o, _)| o.id() == *id)
            .and_then(|(_, n)| n.clone())
    }

    fn ws_output(&self, ws: &WsEntry) -> Option<String> {
        let (_, outputs) = self.state.groups.get(ws.group.as_ref()?)?;
        outputs.iter().find_map(|o| self.output_name(o))
    }

    fn listing(&self) -> Listing {
        let outputs: Vec<String> = self
            .state
            .outputs
            .iter()
            .filter_map(|(_, n)| n.clone())
            .collect();
        let mut list: Vec<(Vec<u32>, WsInfo)> = self
            .state
            .workspaces
            .iter()
            .map(|(&key, ws)| {
                let active = is_active(ws);
                let urgent = ws.state & handle_v1::State::Urgent.bits() != 0;
                let hidden = ws.state & handle_v1::State::Hidden.bits() != 0;
                (
                    ws.coords.clone(),
                    WsInfo {
                        key,
                        name: ws.name.clone(),
                        output: self.ws_output(ws),
                        active,
                        urgent,
                        hidden,
                    },
                )
            })
            .collect();
        list.sort_by(|(ca, a), (cb, b)| {
            let pos = |o: &Option<String>| {
                o.as_ref()
                    .and_then(|o| outputs.iter().position(|x| x == o))
                    .unwrap_or(usize::MAX)
            };
            pos(&a.output)
                .cmp(&pos(&b.output))
                .then_with(|| ca.is_empty().cmp(&cb.is_empty()))
                .then_with(|| ca.cmp(cb))
                .then_with(|| natural(&a.name, &b.name))
        });
        let previews = if self.state.copy.is_none() {
            Previews::None
        } else if self.state.hypr.is_some() {
            Previews::All
        } else if self.state.output_source.is_some() {
            Previews::Shown
        } else {
            Previews::None
        };
        let mut windows: Vec<(u32, WinInfo)> = self
            .state
            .toplevels
            .iter()
            .filter(|(_, t)| t.ready)
            .map(|(&key, t)| {
                let c = self.clients.get(&t.identifier);
                let icon = self.icons.get(&t.app_id).cloned().flatten();
                (
                    key,
                    WinInfo {
                        key,
                        title: t.title.clone(),
                        app_id: t.app_id.clone(),
                        workspace: c.map(|c| c.workspace.clone()).filter(|w| !w.is_empty()),
                        output: c.and_then(|c| c.monitor.clone()),
                        recent: c.and_then(|c| c.recent),
                        icon,
                    },
                )
            })
            .collect();
        // Protocol ids grow (mostly): roughly the order the windows appeared in.
        windows.sort_by_key(|(k, _)| *k);
        Listing {
            workspaces: list.into_iter().map(|(_, w)| w).collect(),
            outputs,
            previews,
            no_workspaces: self.state.manager.is_none().then(|| NO_WORKSPACES.into()),
            windows: windows.into_iter().map(|(_, w)| w).collect(),
            no_windows: self
                .state
                .toplevel_list
                .is_none()
                .then(|| NO_WINDOWS.into()),
            window_previews: self.state.copy.is_some() && self.state.toplevel_source.is_some(),
            window_switch: self.hyprctl.is_some() && !self.clients.is_empty(),
        }
    }

    /// Asks Hyprland where the windows are, if due. Returns whether it asked.
    fn update_clients(&mut self) -> bool {
        let now = Instant::now();
        let Some(sock) = &self.hyprctl else {
            return false;
        };
        // Icons of new apps (only once per app id).
        for t in self.state.toplevels.values() {
            if !self.icons.contains_key(&t.app_id) {
                self.icons
                    .insert(t.app_id.clone(), appicon::lookup(&t.app_id));
                self.state.changed = true;
            }
        }
        if now < self.clients_due && !self.state.changed {
            return false;
        }
        self.clients_due = now + Duration::from_secs(1);
        match hyprctl::clients(sock) {
            Ok(c) => self.clients = c,
            Err(e) => {
                if !self.clients.is_empty() {
                    eprintln!("Windows: Hyprland's window list: {e}");
                }
                self.clients.clear();
                self.clients_due = now + Duration::from_secs(5);
            }
        }
        true
    }

    /// Focuses a window, or moves it to a monitor and focuses it there.
    fn focus(&mut self, f: &FocusWindow) {
        let Some(sock) = &self.hyprctl else {
            eprintln!("Windows: switching windows needs Hyprland.");
            return;
        };
        let Some(t) = self.state.toplevels.get(&f.key) else {
            return;
        };
        let Some(c) = self.clients.get(&t.identifier) else {
            eprintln!("Windows: Hyprland does not know window \"{}\".", t.title);
            return;
        };
        // Its own monitor: only focus it (Hyprland shows its workspace there).
        let output = f
            .output
            .as_deref()
            .filter(|o| Some(*o) != c.monitor.as_deref());
        if let Err(e) = hyprctl::focus(sock, &c.address, output) {
            eprintln!("Windows: switching to \"{}\": {e}", t.title);
        }
        // Where it is now.
        self.clients_due = Instant::now();
    }

    /// Moves the workspace to the monitor (if another one) and activates it.
    fn show(&mut self, a: &Show) {
        let Some(ws) = self.state.workspaces.get(&a.key) else {
            return;
        };
        if let Some(output) = &a.output {
            if self.ws_output(ws).as_ref() != Some(output) {
                let group = self.state.groups.values().find(|(_, outs)| {
                    outs.iter()
                        .any(|o| self.output_name(o).as_ref() == Some(output))
                });
                match group {
                    Some((g, _)) => ws.handle.assign(g),
                    None => eprintln!("Workspaces: no workspace group for monitor {output}."),
                }
            }
        }
        ws.handle.activate();
        if let Some(m) = &self.state.manager {
            m.commit();
        }
    }

    /// Closes capture sessions that are not wanted any more (or cannot show their
    /// workspace now) and opens the live view's.
    fn sync_captures(&mut self, want: &Want) {
        let now = Instant::now();
        let inflight = self.state.frame.as_ref().map(|f| f.key);
        let mut drop_keys = Vec::new();
        for (&key, c) in &self.captures {
            let stopped = self.state.sessions.get(&key).is_none_or(|s| s.stopped);
            let wanted = want.live == Some(key) || want.thumbs.contains(&key);
            let (gone, moved, mode) = match key {
                Pic::Ws(k) => {
                    let ws = self.state.workspaces.get(&k);
                    // A monitor's picture only shows the workspace while it is active there.
                    let moved = c.via_output.as_ref().is_some_and(|o| {
                        ws.is_none_or(|ws| !is_active(ws) || self.ws_output(ws).as_ref() != Some(o))
                    });
                    let mode = c.via_output.is_none() && c.everything != want.everything;
                    (ws.is_none(), moved, mode)
                }
                Pic::Win(k) => (!self.state.toplevels.contains_key(&k), false, false),
            };
            if !wanted || gone || stopped || moved || mode {
                if stopped {
                    self.retry.insert(key, now + Duration::from_secs(2));
                }
                drop_keys.push(key);
            }
        }
        for key in drop_keys {
            self.drop_capture(key, inflight);
        }
        self.retry.retain(|_, t| *t > now);
        self.due.retain(|k, _| want.thumbs.contains(k));
        if let Some(key) = want.live {
            self.open_capture(key, want);
        }
    }

    fn drop_capture(&mut self, key: Pic, inflight: Option<Pic>) {
        if inflight == Some(key) {
            if let Some((f, _)) = self.inflight.take() {
                f.destroy();
            }
            self.state.frame = None;
        }
        self.captures.remove(&key);
        self.state.sessions.remove(&key);
    }

    /// Opens a capture session for the picture if it has none and one is possible.
    fn open_capture(&mut self, key: Pic, want: &Want) {
        if self.captures.contains_key(&key) || self.retry.contains_key(&key) {
            return;
        }
        let Some(copy) = self.state.copy.clone() else {
            return;
        };
        let qh = self.queue.handle();
        let ws = match key {
            Pic::Ws(k) => self.state.workspaces.get(&k),
            Pic::Win(k) => {
                let (Some(m), Some(t)) =
                    (&self.state.toplevel_source, self.state.toplevels.get(&k))
                else {
                    return;
                };
                let source = m.create_source(&t.handle, &qh, ());
                self.add_capture(key, &copy, source, None, want);
                return;
            }
        };
        let Some(ws) = ws else {
            return;
        };
        let (source, via_output) = if let Some(h) = &self.state.hypr {
            let mode = if want.everything {
                hypr_source_v1::CaptureMode::Everything
            } else {
                hypr_source_v1::CaptureMode::WindowsOnly
            };
            (h.create_source(&ws.handle, mode, &qh, ()), None)
        } else if let (Some(m), true) = (&self.state.output_source, is_active(ws)) {
            let Some(name) = self.ws_output(ws) else {
                return;
            };
            let Some((o, _)) = self
                .state
                .outputs
                .iter()
                .find(|(_, n)| n.as_ref() == Some(&name))
            else {
                return;
            };
            (m.create_source(o, &qh, ()), Some(name))
        } else {
            return;
        };
        self.add_capture(key, &copy, source, via_output, want);
    }

    fn add_capture(
        &mut self,
        key: Pic,
        copy: &copy_manager_v1::ExtImageCopyCaptureManagerV1,
        source: source_v1::ExtImageCaptureSourceV1,
        via_output: Option<String>,
        want: &Want,
    ) {
        let qh = self.queue.handle();
        let session = copy.create_session(&source, copy_manager_v1::Options::empty(), &qh, key);
        self.state.sessions.insert(key, SessionInfo::default());
        self.captures.insert(
            key,
            Capture {
                source,
                session,
                via_output,
                everything: want.everything,
                opened: Instant::now(),
            },
        );
    }

    /// Starts the next due capture if none is running: the live view first, then the
    /// preview that waited longest. A preview's session only lives for its one frame, so
    /// the compositor never keeps more than two (each may hold a monitor-sized buffer).
    /// Returns when to look again.
    fn start_frame(&mut self, want: &Want) -> Result<Option<Instant>, String> {
        let now = Instant::now();
        if self.inflight.is_some() {
            return Ok(Some(now + Duration::from_millis(500)));
        }
        let live = want
            .live
            .filter(|k| self.captures.contains_key(k) && self.next_live <= now);
        let next_thumb = want
            .thumbs
            .iter()
            .filter(|k| Some(**k) != want.live && !self.retry.contains_key(k))
            .map(|k| (*k, self.due.get(k).copied().unwrap_or(now)))
            .min_by_key(|(_, t)| *t);
        let (key, is_live) = match (live, next_thumb) {
            (Some(k), _) => (k, true),
            (None, Some((k, t))) if t <= now => (k, false),
            (None, other) => {
                // Nothing due yet: wake up for the next one.
                let live_due = want
                    .live
                    .filter(|k| self.captures.contains_key(k))
                    .map(|_| self.next_live);
                let next = [live_due, other.map(|(_, t)| t)]
                    .into_iter()
                    .flatten()
                    .min();
                return Ok(next.filter(|t| *t < now + Duration::from_secs(3600)));
            }
        };
        if !is_live {
            // The previous preview's session is done.
            let old: Vec<Pic> = self
                .captures
                .keys()
                .copied()
                .filter(|k| *k != key && Some(*k) != want.live)
                .collect();
            for k in old {
                self.drop_capture(k, None);
            }
            self.open_capture(key, want);
            if !self.captures.contains_key(&key) {
                // No picture possible now (e.g. not shown, without Hyprland's source).
                self.due.insert(key, now + Duration::from_secs(2));
                return Ok(Some(now));
            }
        }
        let info = self.state.sessions.get(&key);
        let Some(info) = info.filter(|i| i.ready) else {
            // Constraints not known yet: the events wake us up.
            if self.captures[&key].opened + Duration::from_secs(5) < now {
                self.drop_capture(key, None);
                self.retry.insert(key, now + Duration::from_secs(2));
            }
            return Ok(Some(now + Duration::from_millis(100)));
        };
        let Some((w, h)) = info.size else {
            return Err("Capture: no buffer size offered.".into());
        };
        let Some(&format) = info.formats.iter().find(|f| layout(**f).is_some()) else {
            return Err("Capture: no supported pixel format offered.".into());
        };
        let buffer = self.buffer_for((w, h, format))?.clone();
        let c = &self.captures[&key];
        let qh = self.queue.handle();
        let frame = c.session.create_frame(&qh, key);
        frame.attach_buffer(&buffer);
        frame.damage_buffer(0, 0, w as i32, h as i32);
        frame.capture();
        self.state.frame = Some(FrameState {
            key,
            ready: false,
            failed: None,
        });
        self.inflight = Some((frame, is_live));
        Ok(Some(now + Duration::from_millis(500)))
    }

    /// Takes the picture of a finished frame.
    fn finish_frame(
        &mut self,
        want: &Want,
        shared: &Shared,
        tx: &Sender<Msg>,
    ) -> Result<(), String> {
        let Some(f) = &self.state.frame else {
            return Ok(());
        };
        if !f.ready && f.failed.is_none() {
            return Ok(());
        }
        let f = self.state.frame.take().unwrap();
        let (frame, is_live) = self.inflight.take().unwrap();
        frame.destroy();
        let now = Instant::now();
        if is_live {
            let fps = want.fps.clamp(1, 240);
            self.next_live = now + Duration::from_secs(1) / fps;
        }
        if !is_live {
            let next = match want.refresh {
                Some(r) => now + r,
                None => now + Duration::from_secs(1 << 20),
            };
            self.due.insert(f.key, next);
        }
        if let Some(reason) = f.failed {
            // New constraints follow with `done`; otherwise give this workspace a rest.
            if reason != WEnum::Value(frame_v1::FailureReason::BufferConstraints) {
                self.due.insert(f.key, now + Duration::from_secs(2));
                if is_live {
                    self.next_live = now + Duration::from_secs(2);
                }
            } else {
                self.due.insert(f.key, now);
            }
            return Ok(());
        }
        let Some(b) = &self.buffer else {
            return Ok(());
        };
        let (w, h, format) = b.key;
        let stride = w * 4;
        let src = b.mem.bytes();
        if is_live {
            if want.live != Some(f.key) {
                return Ok(());
            }
            let mut out = Frame::new(w, h);
            upright::convert(
                src,
                out.make_mut_bytes(),
                format,
                w,
                h,
                stride,
                false,
                Transform::NORMAL,
            );
            let was_empty = shared.live.lock().unwrap().replace((f.key, out)).is_none();
            if was_empty {
                let _ = tx.send(Msg::WorkspaceFrame);
            }
        } else {
            let (bw, bh) = want.thumb_size;
            let thumb = downscale(src, format, w, h, stride, bw.max(1), bh.max(1));
            let mut thumbs = shared.thumbs.lock().unwrap();
            thumbs.retain(|(k, _)| *k != f.key);
            thumbs.push((f.key, thumb));
            if thumbs.len() == 1 {
                let _ = tx.send(Msg::WorkspaceThumbs);
            }
        }
        Ok(())
    }

    fn buffer_for(
        &mut self,
        key: (u32, u32, wl_shm::Format),
    ) -> Result<&wl_buffer::WlBuffer, String> {
        if self.buffer.as_ref().is_none_or(|b| b.key != key) {
            self.buffer = None;
            let (w, h, format) = key;
            let stride = w * 4;
            let len = stride as usize * h as usize;
            let mem = ShmMap::new(c"touchveil-workspaces", len)?;
            let qh = self.queue.handle();
            let shm = self
                .state
                .shm
                .as_ref()
                .ok_or("The compositor offers no wl_shm.")?;
            let pool = shm.create_pool(mem.fd.as_fd(), len as i32, &qh, ());
            let buffer = pool.create_buffer(0, w as i32, h as i32, stride as i32, format, &qh, ());
            self.buffer = Some(Buffer {
                key,
                buffer,
                pool,
                mem,
            });
        }
        Ok(&self.buffer.as_ref().unwrap().buffer)
    }
}

const NO_WORKSPACES: &str =
    "The compositor does not support ext-workspace-v1 (list of workspaces).";
const NO_WINDOWS: &str =
    "The compositor does not support ext-foreign-toplevel-list-v1 (list of windows).";

fn is_active(ws: &WsEntry) -> bool {
    ws.state & handle_v1::State::Active.bits() != 0
}

/// Own Wayland connection. `TOUCHVEIL_WORKSPACES_DISPLAY` (a socket path) points it at
/// another compositor: the tests use a fake one that has the workspace protocols.
fn connect() -> Result<Connection, String> {
    match std::env::var_os("TOUCHVEIL_WORKSPACES_DISPLAY") {
        Some(path) => {
            let s = std::os::unix::net::UnixStream::connect(&path)
                .map_err(|e| format!("Wayland ({}): {e}", path.to_string_lossy()))?;
            Connection::from_socket(s).map_err(|e| wl_err(&e))
        }
        None => Connection::connect_to_env().map_err(|e| wl_err(&e)),
    }
}

/// Compares names so that "2" comes before "10".
fn natural(a: &str, b: &str) -> std::cmp::Ordering {
    match (a.parse::<i64>(), b.parse::<i64>()) {
        (Ok(x), Ok(y)) => x.cmp(&y),
        (Ok(_), Err(_)) => std::cmp::Ordering::Less,
        (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
        _ => a.cmp(b),
    }
}

/// Fits the picture into `bw` x `bh` (never larger), averaging a few samples per pixel.
fn downscale(
    src: &[u8],
    format: wl_shm::Format,
    w: u32,
    h: u32,
    stride: u32,
    bw: u32,
    bh: u32,
) -> Frame {
    let Some(([r, g, b, a], has_alpha)) = layout(format) else {
        return Frame::new(1, 1);
    };
    let scale = (bw as f32 / w.max(1) as f32)
        .min(bh as f32 / h.max(1) as f32)
        .min(1.0);
    let tw = ((w as f32 * scale).round() as u32).max(1);
    let th = ((h as f32 * scale).round() as u32).max(1);
    // Samples per axis: enough to see thin lines, at most 4.
    let n = ((w as f32 / tw as f32).ceil() as u32).clamp(1, 4);
    let mut out = Frame::new(tw, th);
    let dst = out.make_mut_bytes();
    let (fx, fy) = (w as f32 / tw as f32, h as f32 / th as f32);
    for ty in 0..th {
        for tx in 0..tw {
            let mut sum = [0u32; 4];
            for sy in 0..n {
                let y = ((ty as f32 + (sy as f32 + 0.5) / n as f32) * fy) as usize;
                let y = y.min(h as usize - 1);
                for sx in 0..n {
                    let x = ((tx as f32 + (sx as f32 + 0.5) / n as f32) * fx) as usize;
                    let x = x.min(w as usize - 1);
                    let p = y * stride as usize + x * 4;
                    let px = &src[p..p + 4];
                    sum[0] += u32::from(px[r]);
                    sum[1] += u32::from(px[g]);
                    sum[2] += u32::from(px[b]);
                    sum[3] += if has_alpha { u32::from(px[a]) } else { 255 };
                }
            }
            let cnt = n * n;
            let o = (ty * tw + tx) as usize * 4;
            for c in 0..4 {
                dst[o + c] = (sum[c] / cnt) as u8;
            }
        }
    }
    out
}

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        else {
            return;
        };
        match interface.as_str() {
            "wl_output" if version >= 4 => {
                let o =
                    registry.bind::<wl_output::WlOutput, _, _>(name, 4, qh, state.outputs.len());
                state.outputs.push((o, None));
                state.changed = true;
            }
            "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
            "ext_workspace_manager_v1" => state.manager_global = Some(name),
            "ext_image_copy_capture_manager_v1" => {
                state.copy = Some(registry.bind(name, 1, qh, ()))
            }
            "ext_output_image_capture_source_manager_v1" => {
                state.output_source = Some(registry.bind(name, 1, qh, ()));
            }
            "ext_foreign_toplevel_image_capture_source_manager_v1" => {
                state.toplevel_source = Some(registry.bind(name, 1, qh, ()));
            }
            "ext_foreign_toplevel_list_v1" => {
                state.toplevel_list = Some(registry.bind(name, 1, qh, ()));
            }
            "hyprland_workspace_image_capture_source_manager_v1" => {
                state.hypr = Some(registry.bind(name, 1, qh, ()));
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, usize> for State {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        idx: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_output::Event::Name { name } = event {
            state.outputs[*idx].1 = Some(name);
            state.changed = true;
        }
    }
}

impl Dispatch<manager_v1::ExtWorkspaceManagerV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &manager_v1::ExtWorkspaceManagerV1,
        event: manager_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            manager_v1::Event::WorkspaceGroup { workspace_group } => {
                state
                    .groups
                    .insert(workspace_group.id(), (workspace_group, Vec::new()));
            }
            manager_v1::Event::Workspace { workspace } => {
                state.workspaces.insert(
                    workspace.id().protocol_id(),
                    WsEntry {
                        handle: workspace,
                        name: String::new(),
                        coords: Vec::new(),
                        state: 0,
                        group: None,
                    },
                );
            }
            manager_v1::Event::Done => state.changed = true,
            manager_v1::Event::Finished => {
                state.manager = None;
                state.workspaces.clear();
                state.groups.clear();
                state.changed = true;
            }
            _ => {}
        }
    }

    event_created_child!(State, manager_v1::ExtWorkspaceManagerV1, [
        manager_v1::EVT_WORKSPACE_GROUP_OPCODE => (group_v1::ExtWorkspaceGroupHandleV1, ()),
        manager_v1::EVT_WORKSPACE_OPCODE => (handle_v1::ExtWorkspaceHandleV1, ()),
    ]);
}

impl Dispatch<group_v1::ExtWorkspaceGroupHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        group: &group_v1::ExtWorkspaceGroupHandleV1,
        event: group_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let id = group.id();
        match event {
            group_v1::Event::OutputEnter { output } => {
                if let Some((_, outs)) = state.groups.get_mut(&id) {
                    outs.push(output.id());
                }
            }
            group_v1::Event::OutputLeave { output } => {
                if let Some((_, outs)) = state.groups.get_mut(&id) {
                    outs.retain(|o| *o != output.id());
                }
            }
            group_v1::Event::WorkspaceEnter { workspace } => {
                if let Some(ws) = state.workspaces.get_mut(&workspace.id().protocol_id()) {
                    ws.group = Some(id);
                }
            }
            group_v1::Event::WorkspaceLeave { workspace } => {
                if let Some(ws) = state.workspaces.get_mut(&workspace.id().protocol_id()) {
                    if ws.group.as_ref() == Some(&id) {
                        ws.group = None;
                    }
                }
            }
            group_v1::Event::Removed => {
                if let Some((g, _)) = state.groups.remove(&id) {
                    g.destroy();
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<handle_v1::ExtWorkspaceHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &handle_v1::ExtWorkspaceHandleV1,
        event: handle_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let key = handle.id().protocol_id();
        if let handle_v1::Event::Removed = event {
            if let Some(ws) = state.workspaces.remove(&key) {
                ws.handle.destroy();
            }
            return;
        }
        let Some(ws) = state.workspaces.get_mut(&key) else {
            return;
        };
        match event {
            handle_v1::Event::Name { name } => ws.name = name,
            handle_v1::Event::Coordinates { coordinates } => {
                ws.coords = coordinates
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|c| u32::from_ne_bytes(*c))
                    .collect();
            }
            handle_v1::Event::State { state: s } => {
                ws.state = match s {
                    WEnum::Value(v) => v.bits(),
                    WEnum::Unknown(v) => v,
                };
            }
            _ => {}
        }
    }
}

impl Dispatch<toplevel_list_v1::ExtForeignToplevelListV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &toplevel_list_v1::ExtForeignToplevelListV1,
        event: toplevel_list_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            toplevel_list_v1::Event::Toplevel { toplevel } => {
                state.toplevels.insert(
                    toplevel.id().protocol_id(),
                    TlEntry {
                        handle: toplevel,
                        title: String::new(),
                        app_id: String::new(),
                        identifier: String::new(),
                        ready: false,
                    },
                );
            }
            toplevel_list_v1::Event::Finished => {
                if let Some(l) = state.toplevel_list.take() {
                    l.destroy();
                }
                for (_, t) in state.toplevels.drain() {
                    t.handle.destroy();
                }
                state.changed = true;
            }
            _ => {}
        }
    }

    event_created_child!(State, toplevel_list_v1::ExtForeignToplevelListV1, [
        toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (toplevel_v1::ExtForeignToplevelHandleV1, ()),
    ]);
}

impl Dispatch<toplevel_v1::ExtForeignToplevelHandleV1, ()> for State {
    fn event(
        state: &mut Self,
        handle: &toplevel_v1::ExtForeignToplevelHandleV1,
        event: toplevel_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let key = handle.id().protocol_id();
        if let toplevel_v1::Event::Closed = event {
            if let Some(t) = state.toplevels.remove(&key) {
                t.handle.destroy();
            }
            state.changed = true;
            return;
        }
        let Some(t) = state.toplevels.get_mut(&key) else {
            return;
        };
        match event {
            toplevel_v1::Event::Title { title } => t.title = title,
            toplevel_v1::Event::AppId { app_id } => t.app_id = app_id,
            toplevel_v1::Event::Identifier { identifier } => t.identifier = identifier,
            toplevel_v1::Event::Done => {
                t.ready = true;
                state.changed = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<session_v1::ExtImageCopyCaptureSessionV1, Pic> for State {
    fn event(
        state: &mut Self,
        _: &session_v1::ExtImageCopyCaptureSessionV1,
        event: session_v1::Event,
        key: &Pic,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(s) = state.sessions.get_mut(key) else {
            return;
        };
        match event {
            // Hyprland sends the formats first and the size last.
            session_v1::Event::BufferSize { width, height } => {
                s.new_set();
                s.size = Some((width, height));
            }
            session_v1::Event::ShmFormat { format } => {
                s.new_set();
                if let WEnum::Value(f) = format {
                    s.formats.push(f);
                }
            }
            session_v1::Event::DmabufFormat { .. } | session_v1::Event::DmabufDevice { .. } => {
                s.new_set();
            }
            session_v1::Event::Done => s.ready = true,
            session_v1::Event::Stopped => s.stopped = true,
            _ => {}
        }
    }
}

impl Dispatch<frame_v1::ExtImageCopyCaptureFrameV1, Pic> for State {
    fn event(
        state: &mut Self,
        _: &frame_v1::ExtImageCopyCaptureFrameV1,
        event: frame_v1::Event,
        key: &Pic,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(f) = state.frame.as_mut().filter(|f| f.key == *key) else {
            return;
        };
        match event {
            frame_v1::Event::Ready => f.ready = true,
            frame_v1::Event::Failed { reason } => f.failed = Some(reason),
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(State: ignore wl_shm::WlShm);
wayland_client::delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
wayland_client::delegate_noop!(State: ignore wl_buffer::WlBuffer);
wayland_client::delegate_noop!(State: ignore copy_manager_v1::ExtImageCopyCaptureManagerV1);
wayland_client::delegate_noop!(State: ignore output_source_v1::ExtOutputImageCaptureSourceManagerV1);
wayland_client::delegate_noop!(State: ignore hypr_source_v1::HyprlandWorkspaceImageCaptureSourceManagerV1);
wayland_client::delegate_noop!(State: ignore source_v1::ExtImageCaptureSourceV1);
wayland_client::delegate_noop!(State: ignore toplevel_source_v1::ExtForeignToplevelImageCaptureSourceManagerV1);

#[cfg(test)]
mod fake;

#[cfg(test)]
mod tests {
    use super::*;

    /// Next message of the thread (other kinds are skipped), at most 5 s.
    fn next(rx: &layer_shika::calloop::channel::Channel<Msg>, pick: impl Fn(&Msg) -> bool) -> Msg {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            match rx.try_recv() {
                Ok(m) if pick(&m) => return m,
                Ok(_) => {}
                Err(_) => std::thread::sleep(Duration::from_millis(5)),
            }
        }
        panic!("no message from the workspace thread");
    }

    fn listing(rx: &layer_shika::calloop::channel::Channel<Msg>) -> Listing {
        match next(rx, |m| matches!(m, Msg::Workspaces(_))) {
            Msg::Workspaces(Ok(l)) => l,
            Msg::Workspaces(Err(e)) => panic!("{e}"),
            _ => unreachable!(),
        }
    }

    #[test]
    fn lists_captures_and_switches_with_a_fake_compositor() {
        let fake = fake::FakeCompositor::start();
        // Only this module reads it (see `connect`).
        std::env::set_var("TOUCHVEIL_WORKSPACES_DISPLAY", &fake.path);
        std::env::set_var(
            "TOUCHVEIL_WORKSPACES_HYPRCTL",
            fake::hyprctl_path(&fake.path),
        );
        let (tx, rx) = layer_shika::calloop::channel::channel();
        let ws = Workspaces::spawn(tx);
        let mut want = Want {
            on: true,
            thumb_size: (32, 32),
            fps: 30,
            everything: true,
            ..Want::default()
        };
        ws.set(want.clone());

        // Sorted by monitor, numbers first; the special workspace is hidden.
        let l = listing(&rx);
        assert_eq!(l.outputs, ["DP-1", "HDMI-A-1"]);
        assert_eq!(l.previews, Previews::All);
        let names: Vec<(&str, Option<&str>, bool, bool)> = l
            .workspaces
            .iter()
            .map(|w| (w.name.as_str(), w.output.as_deref(), w.active, w.hidden))
            .collect();
        assert_eq!(
            names,
            [
                ("1", Some("DP-1"), true, false),
                ("2", Some("DP-1"), false, false),
                ("special:term", Some("DP-1"), false, true),
                ("3", Some("HDMI-A-1"), true, false),
            ]
        );
        let key = |n: &str| Pic::Ws(l.workspaces.iter().find(|w| w.name == n).unwrap().key);

        // Previews of a hidden and a shown workspace, fitted into 32x32.
        want.thumbs = vec![key("2"), key("3")];
        ws.set(want.clone());
        let mut got = HashMap::new();
        while got.len() < 2 {
            next(&rx, |m| matches!(m, Msg::WorkspaceThumbs));
            got.extend(ws.take_thumbs());
        }
        let t = &got[&key("2")];
        assert_eq!((t.width(), t.height()), (32, 18));
        let rgba = |c: [u8; 3]| [c[0], c[1], c[2], 255];
        assert_eq!(&t.as_bytes()[0..4], &rgba(fake::color("2")));
        assert_eq!(&got[&key("3")].as_bytes()[0..4], &rgba(fake::color("3")));

        // Live view in full size.
        want.thumbs.clear();
        want.live = Some(key("2"));
        ws.set(want.clone());
        next(&rx, |m| matches!(m, Msg::WorkspaceFrame));
        let (k, f) = ws.take_live().unwrap();
        assert_eq!(k, key("2"));
        assert_eq!((f.width(), f.height()), fake::SIZE);

        // Move workspace 2 to the other monitor and show it there.
        ws.show(Show {
            key: l.workspaces.iter().find(|w| w.name == "2").unwrap().key,
            output: Some("HDMI-A-1".into()),
        });
        let l = loop {
            let l = listing(&rx);
            if l.workspaces.iter().any(|w| w.name == "2" && w.active) {
                break l;
            }
        };
        let two = l.workspaces.iter().find(|w| w.name == "2").unwrap();
        assert_eq!(two.output.as_deref(), Some("HDMI-A-1"));
        let three = l.workspaces.iter().find(|w| w.name == "3").unwrap();
        assert!(!three.active);
        let log = fake.log.lock().unwrap().clone();
        assert!(log.contains(&"source 2 Everything".to_string()), "{log:?}");
        assert!(log.contains(&"assign 2 HDMI-A-1".to_string()), "{log:?}");
        assert!(log.contains(&"activate 2".to_string()), "{log:?}");

        // Windows, with where they are from the command socket.
        want.windows = true;
        want.live = None;
        ws.set(want.clone());
        let l = loop {
            let l = listing(&rx);
            if l.window_switch && l.windows.iter().all(|w| w.workspace.is_some()) {
                break l;
            }
        };
        assert!(l.window_previews);
        assert_eq!(l.no_windows, None);
        let wins: Vec<(&str, &str, Option<&str>, Option<u32>)> = l
            .windows
            .iter()
            .map(|w| {
                (
                    w.title.as_str(),
                    w.workspace.as_deref().unwrap(),
                    w.output.as_deref(),
                    w.recent,
                )
            })
            .collect();
        assert_eq!(
            wins,
            [
                ("Editor", "1", Some("DP-1"), Some(0)),
                // Workspace 2 is on the other monitor now.
                ("Browser", "2", Some("HDMI-A-1"), Some(2)),
                ("Terminal", "3", Some("HDMI-A-1"), Some(1)),
            ]
        );
        let win = |t: &str| l.windows.iter().find(|w| w.title == t).unwrap().key;

        // A window's preview (half as wide as the monitor) and its live view.
        want.thumbs = vec![Pic::Win(win("Browser"))];
        ws.set(want.clone());
        let thumb = loop {
            next(&rx, |m| matches!(m, Msg::WorkspaceThumbs));
            if let Some((_, f)) = ws
                .take_thumbs()
                .into_iter()
                .find(|(k, _)| *k == want.thumbs[0])
            {
                break f;
            }
        };
        // 32x36 fitted into 32x32.
        assert_eq!((thumb.width(), thumb.height()), (28, 32));
        assert_eq!(&thumb.as_bytes()[0..4], &rgba(fake::win_color("Browser")));
        want.thumbs.clear();
        want.live = Some(Pic::Win(win("Terminal")));
        ws.set(want.clone());
        next(&rx, |m| matches!(m, Msg::WorkspaceFrame));
        let (k, f) = ws.take_live().unwrap();
        assert_eq!(k, Pic::Win(win("Terminal")));
        assert_eq!((f.width(), f.height()), (fake::SIZE.0 / 2, fake::SIZE.1));

        // Focus the browser where it is, then move the terminal to DP-1.
        ws.focus_window(FocusWindow {
            key: win("Browser"),
            output: None,
        });
        ws.focus_window(FocusWindow {
            key: win("Terminal"),
            output: Some("DP-1".into()),
        });
        let l = loop {
            let l = listing(&rx);
            let t = l.windows.iter().find(|w| w.title == "Terminal").unwrap();
            if t.output.as_deref() == Some("DP-1") {
                break l;
            }
        };
        let recent: Vec<(&str, Option<u32>)> = l
            .windows
            .iter()
            .map(|w| (w.title.as_str(), w.recent))
            .collect();
        assert_eq!(
            recent,
            [
                ("Editor", Some(2)),
                ("Browser", Some(1)),
                ("Terminal", Some(0))
            ]
        );
        let log = fake.log.lock().unwrap().clone();
        assert!(
            log.contains(&"window source Browser".to_string()),
            "{log:?}"
        );
        assert!(log.contains(&"focus Browser".to_string()), "{log:?}");
        assert!(log.contains(&"move Terminal DP-1".to_string()), "{log:?}");

        ws.set(Want::default());
        std::env::remove_var("TOUCHVEIL_WORKSPACES_DISPLAY");
        std::env::remove_var("TOUCHVEIL_WORKSPACES_HYPRCTL");
    }

    #[test]
    fn names_sort_naturally() {
        let mut v = vec!["10", "b", "2", "a", "1"];
        v.sort_by(|a, b| natural(a, b));
        assert_eq!(v, ["1", "2", "10", "a", "b"]);
    }

    #[test]
    fn downscale_fits_the_box_and_averages() {
        // 4x2 XRGB: left half white, right half black.
        let mut src = vec![0u8; 4 * 2 * 4];
        for y in 0..2 {
            for x in 0..2 {
                let p = (y * 4 + x) * 4;
                src[p..p + 4].copy_from_slice(&[255, 255, 255, 0]);
            }
        }
        let t = downscale(&src, wl_shm::Format::Xrgb8888, 4, 2, 16, 2, 2);
        assert_eq!((t.width(), t.height()), (2, 1));
        assert_eq!(t.as_bytes(), &[255, 255, 255, 255, 0, 0, 0, 255]);
        // Never larger than the source.
        let t = downscale(&src, wl_shm::Format::Xrgb8888, 4, 2, 16, 100, 100);
        assert_eq!((t.width(), t.height()), (4, 2));
    }
}
