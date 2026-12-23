//! A fake compositor for the tests: just the globals the workspace thread uses
//! (wl_output, wl_shm, ext-workspace, ext-foreign-toplevel-list, ext-image-copy-capture
//! with Hyprland's workspace source and the toplevel source). Two monitors, four
//! workspaces, three windows; a captured workspace shows a colored background with a
//! lighter "window" on it, a captured window its own color.
//!
//! It also answers like Hyprland's command socket (`hyprctl`), at `<socket>.hyprctl`:
//! `j/monitors`, `j/clients` and the dispatchers that focus or move a window.
//!
//! `serve_fake_compositor` (an ignored test) runs it on its own for UI tests, see
//! `tests/workspaces.sh`.

use std::io::{Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use wayland_protocols::ext::foreign_toplevel_list::v1::server::{
    ext_foreign_toplevel_handle_v1 as toplevel_v1, ext_foreign_toplevel_list_v1 as toplevel_list_v1,
};
use wayland_protocols::ext::image_capture_source::v1::server::{
    ext_foreign_toplevel_image_capture_source_manager_v1 as toplevel_source_v1,
    ext_image_capture_source_v1 as source_v1,
};
use wayland_protocols::ext::image_copy_capture::v1::server::{
    ext_image_copy_capture_frame_v1 as frame_v1,
    ext_image_copy_capture_manager_v1 as copy_manager_v1,
    ext_image_copy_capture_session_v1 as session_v1,
};
use wayland_protocols::ext::workspace::v1::server::{
    ext_workspace_group_handle_v1 as group_v1, ext_workspace_handle_v1 as handle_v1,
    ext_workspace_manager_v1 as manager_v1,
};
use wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use wayland_server::protocol::{wl_buffer, wl_output, wl_shm, wl_shm_pool};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, ListeningSocket, New,
    Resource,
};

#[allow(
    dead_code,
    non_camel_case_types,
    unused_imports,
    missing_docs,
    clippy::all
)]
mod hyprland {
    use wayland_protocols::ext::image_capture_source::v1::server::*;
    use wayland_protocols::ext::workspace::v1::server::*;
    use wayland_server;
    use wayland_server::protocol::*;

    pub mod __interfaces {
        use wayland_protocols::ext::image_capture_source::v1::server::__interfaces::*;
        use wayland_protocols::ext::workspace::v1::server::__interfaces::*;
        use wayland_server::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!(
            "protocols/hyprland-workspace-image-capture-source-v1.xml"
        );
    }
    use self::__interfaces::*;

    wayland_scanner::generate_server_code!(
        "protocols/hyprland-workspace-image-capture-source-v1.xml"
    );
}

use hyprland::hyprland_workspace_image_capture_source_manager_v1 as hypr_source_v1;

/// Size of the captured pictures in the unit tests.
pub const SIZE: (u32, u32) = (64, 36);

struct Ws {
    name: &'static str,
    output: usize,
    active: bool,
    hidden: bool,
}

/// A window: title, app id, stable id (hex, like Hyprland's), workspace index.
struct Win {
    title: &'static str,
    app_id: &'static str,
    stable_id: &'static str,
    ws: usize,
}

/// Sources of windows carry this plus the window's index (workspaces: their index).
const WIN_SOURCE: usize = 100;

/// Background of a window's picture.
pub fn win_color(title: &str) -> [u8; 3] {
    match title {
        "Editor" => [200, 180, 60],
        "Browser" => [60, 160, 200],
        _ => [30, 30, 30],
    }
}

/// Background of a workspace's picture.
pub fn color(name: &str) -> [u8; 3] {
    match name {
        "1" => [40, 70, 140],
        "2" => [140, 60, 60],
        "3" => [50, 120, 70],
        _ => [120, 100, 40],
    }
}

/// Pixel of a workspace's picture (RGB): background, and a lighter window whose place
/// depends on the workspace.
fn pixel(name: &str, i: usize, x: u32, y: u32, w: u32, h: u32) -> [u8; 3] {
    let [r, g, b] = color(name);
    let (x0, y0) = (
        w / 10 + (i as u32 % 3) * w / 5,
        h / 8 + (i as u32 % 2) * h / 4,
    );
    let win = x >= x0 && x < x0 + w / 2 && y >= y0 && y < y0 + h / 2;
    let title = win && y < y0 + h / 16;
    let lift = |c: u8, by: u8| c.saturating_add(by);
    match (win, title) {
        (true, true) => [lift(r, 30), lift(g, 30), lift(b, 30)],
        (true, false) => [230, 232, 236],
        _ => [r, g, b],
    }
}

struct State {
    names: Vec<String>,
    ws: Vec<Ws>,
    outputs: Vec<(wl_output::WlOutput, usize)>,
    manager: Option<manager_v1::ExtWorkspaceManagerV1>,
    groups: Vec<group_v1::ExtWorkspaceGroupHandleV1>,
    handles: Vec<handle_v1::ExtWorkspaceHandleV1>,
    /// Requests since the last commit: (workspace, assign to output, activate).
    pending: Vec<(usize, Option<usize>, bool)>,
    wins: Vec<Win>,
    /// Focus history: window indexes, most recent first.
    history: Vec<usize>,
    log: Arc<Mutex<Vec<String>>>,
}

impl State {
    fn note(&self, s: String) {
        eprintln!("fake compositor: {s}");
        self.log.lock().unwrap().push(s);
    }

    fn send_state(&self, i: usize) {
        let ws = &self.ws[i];
        let mut s = handle_v1::State::empty();
        if ws.active {
            s |= handle_v1::State::Active;
        }
        if ws.hidden {
            s |= handle_v1::State::Hidden;
        }
        self.handles[i].state(s);
    }

    fn commit(&mut self) {
        for (i, assign, activate) in std::mem::take(&mut self.pending) {
            if let Some(o) = assign.filter(|o| *o != self.ws[i].output) {
                let old = self.ws[i].output;
                self.note(format!("assign {} {}", self.ws[i].name, self.names[o]));
                self.groups[old].workspace_leave(&self.handles[i]);
                self.groups[o].workspace_enter(&self.handles[i]);
                self.ws[i].output = o;
                if self.ws[i].active {
                    // The old monitor shows another of its workspaces.
                    self.ws[i].active = false;
                    if let Some(w) = self.ws.iter_mut().find(|w| w.output == old && !w.hidden) {
                        w.active = true;
                    }
                }
            }
            if activate {
                self.note(format!("activate {}", self.ws[i].name));
                self.activate(i);
            }
        }
        self.send_all();
    }

    fn activate(&mut self, i: usize) {
        let out = self.ws[i].output;
        for w in self.ws.iter_mut().filter(|w| w.output == out && !w.hidden) {
            w.active = false;
        }
        self.ws[i].active = true;
    }

    fn send_all(&self) {
        if self.handles.len() == self.ws.len() {
            for i in 0..self.ws.len() {
                self.send_state(i);
            }
        }
        if let Some(m) = &self.manager {
            m.done();
        }
    }

    /// Answers a request on the fake command socket.
    fn hyprctl(&mut self, req: &str) -> String {
        if req == "j/monitors" {
            let m: Vec<String> = (self.names.iter().enumerate())
                .map(|(i, n)| format!(r#"{{"id": {i}, "name": "{n}"}}"#))
                .collect();
            return format!("[{}]", m.join(","));
        }
        if req == "j/clients" {
            let c: Vec<String> = (self.wins.iter().enumerate())
                .map(|(j, w)| {
                    let ws = &self.ws[w.ws];
                    let recent = self.history.iter().position(|h| *h == j);
                    format!(
                        r#"{{"address": "{}", "workspace": {{"id": {}, "name": "{}"}}, "monitor": {}, "class": "{}", "title": "{}", "focusHistoryID": {}, "stableId": "{}"}}"#,
                        address(j),
                        w.ws + 1,
                        ws.name,
                        ws.output,
                        w.app_id,
                        w.title,
                        recent.map_or(-1, |r| r as i64),
                        w.stable_id
                    )
                })
                .collect();
            return format!("[{}]", c.join(","));
        }
        // dispatch hl.dsp.focus({ window = "address:0x.." }) or
        // dispatch hl.dsp.exec_cmd("cmd", { workspace = "2" }): only noted.
        if let Some(rest) = req.strip_prefix("dispatch hl.dsp.exec_cmd(") {
            self.note(format!("exec {}", rest.trim_end_matches(')')));
            return "ok".into();
        }
        // dispatch hl.dsp.window.move({ monitor = "NAME", window = "address:0x.." })
        let field = |key: &str| {
            let start = req.find(key)? + key.len();
            let rest = &req[start..];
            Some(rest[..rest.find('"')?].to_string())
        };
        let Some(j) =
            field("address:").and_then(|a| (0..self.wins.len()).find(|j| address(*j) == a))
        else {
            return format!("unknown request: {req}");
        };
        let title = self.wins[j].title;
        if req.starts_with("dispatch hl.dsp.window.move(") {
            let Some(o) =
                field("monitor = \"").and_then(|m| self.names.iter().position(|n| *n == m))
            else {
                return "invalid monitor".into();
            };
            self.note(format!("move {title} {}", self.names[o]));
            let Some(ws) =
                (0..self.ws.len()).find(|i| self.ws[*i].output == o && self.ws[*i].active)
            else {
                return "no workspace".into();
            };
            self.wins[j].ws = ws;
        } else if req.starts_with("dispatch hl.dsp.focus(") {
            self.note(format!("focus {title}"));
            let ws = self.wins[j].ws;
            self.activate(ws);
        } else {
            return format!("unknown request: {req}");
        }
        self.history.retain(|h| *h != j);
        self.history.insert(0, j);
        self.send_all();
        "ok".into()
    }
}

fn address(j: usize) -> String {
    format!("0x{:x}", 0x5a00 + j)
}

pub struct FakeCompositor {
    pub path: PathBuf,
    pub log: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl FakeCompositor {
    /// Monitors "DP-1" and "HDMI-A-1", pictures of `SIZE`, in a temporary directory.
    pub fn start() -> Self {
        let dir = std::env::temp_dir().join(format!("touchveil-fake-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let outputs = vec!["DP-1".into(), "HDMI-A-1".into()];
        Self::start_at(dir.join("wayland-fake"), outputs, SIZE)
    }

    pub fn start_at(path: PathBuf, outputs: Vec<String>, size: (u32, u32)) -> Self {
        let _ = std::fs::remove_file(&path);
        let socket = ListeningSocket::bind_absolute(path.clone()).unwrap();
        let log = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (l, s) = (log.clone(), stop.clone());
        let ctl = hyprctl_path(&path);
        let _ = std::fs::remove_file(&ctl);
        let ctl = UnixListener::bind(ctl).unwrap();
        ctl.set_nonblocking(true).unwrap();
        let thread = std::thread::spawn(move || serve(&socket, &ctl, &l, &s, outputs, size));
        Self {
            path,
            log,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for FakeCompositor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let _ = std::fs::remove_file(&self.path);
        let _ = std::fs::remove_file(hyprctl_path(&self.path));
    }
}

/// The fake command socket next to the Wayland socket.
pub fn hyprctl_path(socket: &std::path::Path) -> PathBuf {
    let mut p = socket.as_os_str().to_owned();
    p.push(".hyprctl");
    PathBuf::from(p)
}

struct NoData;
impl ClientData for NoData {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

fn serve(
    socket: &ListeningSocket,
    ctl: &UnixListener,
    log: &Arc<Mutex<Vec<String>>>,
    stop: &AtomicBool,
    names: Vec<String>,
    size: (u32, u32),
) {
    let mut display = Display::<State>::new().unwrap();
    let dh = display.handle();
    for i in 0..names.len() {
        dh.create_global::<State, wl_output::WlOutput, usize>(4, i);
    }
    dh.create_global::<State, wl_shm::WlShm, ()>(1, ());
    dh.create_global::<State, manager_v1::ExtWorkspaceManagerV1, ()>(1, ());
    dh.create_global::<State, copy_manager_v1::ExtImageCopyCaptureManagerV1, (u32, u32)>(1, size);
    dh.create_global::<State, hypr_source_v1::HyprlandWorkspaceImageCaptureSourceManagerV1, ()>(
        1,
        (),
    );
    dh.create_global::<State, toplevel_list_v1::ExtForeignToplevelListV1, ()>(1, ());
    dh.create_global::<State, toplevel_source_v1::ExtForeignToplevelImageCaptureSourceManagerV1, ()>(
        1,
        (),
    );
    let ws = |name, output, active, hidden| Ws {
        name,
        output,
        active,
        hidden,
    };
    let last = names.len() - 1;
    let mut state = State {
        names,
        ws: vec![
            ws("1", 0, true, false),
            ws("2", 0, false, false),
            ws("3", last, true, false),
            ws("special:term", 0, false, true),
        ],
        outputs: Vec::new(),
        manager: None,
        groups: Vec::new(),
        handles: Vec::new(),
        pending: Vec::new(),
        wins: vec![
            Win {
                title: "Editor",
                app_id: "org.example.Editor",
                stable_id: "a1",
                ws: 0,
            },
            Win {
                title: "Browser",
                app_id: "firefox",
                stable_id: "b2",
                ws: 1,
            },
            Win {
                title: "Terminal",
                app_id: "foot",
                stable_id: "c3",
                ws: 2,
            },
        ],
        history: vec![0, 2, 1],
        log: log.clone(),
    };
    while !stop.load(Ordering::Relaxed) {
        if let Ok(Some(stream)) = socket.accept() {
            let _ = display.handle().insert_client(stream, Arc::new(NoData));
        }
        if let Ok((mut conn, _)) = ctl.accept() {
            let _ = conn.set_nonblocking(false);
            let _ = conn.set_read_timeout(Some(Duration::from_secs(1)));
            let mut req = String::new();
            if conn.read_to_string(&mut req).is_ok() {
                let reply = state.hyprctl(req.trim());
                let _ = conn.write_all(reply.as_bytes());
            }
        }
        let _ = display.dispatch_clients(&mut state);
        let _ = display.flush_clients();
        std::thread::sleep(Duration::from_millis(2));
    }
}

impl GlobalDispatch<wl_output::WlOutput, usize> for State {
    fn bind(
        state: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<wl_output::WlOutput>,
        idx: &usize,
        init: &mut DataInit<'_, Self>,
    ) {
        let o = init.init(resource, *idx);
        o.name(state.names[*idx].clone());
        o.done();
        state.outputs.push((o, *idx));
    }
}

impl Dispatch<wl_output::WlOutput, usize> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &wl_output::WlOutput,
        _: wl_output::Request,
        _: &usize,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl GlobalDispatch<wl_shm::WlShm, ()> for State {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<wl_shm::WlShm>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let shm = init.init(resource, ());
        shm.format(wl_shm::Format::Xrgb8888);
        shm.format(wl_shm::Format::Argb8888);
    }
}

impl Dispatch<wl_shm::WlShm, ()> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &wl_shm::WlShm,
        req: wl_shm::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let wl_shm::Request::CreatePool { id, fd, .. } = req {
            init.init(id, Arc::new(fd));
        }
    }
}

/// A buffer: the pool's memory, offset, width, height, stride.
type BufData = (Arc<OwnedFd>, i32, i32, i32, i32);

impl Dispatch<wl_shm_pool::WlShmPool, Arc<OwnedFd>> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &wl_shm_pool::WlShmPool,
        req: wl_shm_pool::Request,
        fd: &Arc<OwnedFd>,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let wl_shm_pool::Request::CreateBuffer {
            id,
            offset,
            width,
            height,
            stride,
            ..
        } = req
        {
            init.init(id, (fd.clone(), offset, width, height, stride));
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, BufData> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &wl_buffer::WlBuffer,
        _: wl_buffer::Request,
        _: &BufData,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl GlobalDispatch<manager_v1::ExtWorkspaceManagerV1, ()> for State {
    fn bind(
        state: &mut Self,
        dh: &DisplayHandle,
        client: &Client,
        resource: New<manager_v1::ExtWorkspaceManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let m = init.init(resource, ());
        state.groups.clear();
        state.handles.clear();
        for i in 0..state.names.len() {
            let g = client
                .create_resource::<group_v1::ExtWorkspaceGroupHandleV1, usize, Self>(dh, 1, i)
                .unwrap();
            m.workspace_group(&g);
            g.capabilities(group_v1::GroupCapabilities::empty());
            // Only this client's outputs (an earlier connection may have left some).
            let mine = |o: &wl_output::WlOutput| o.client().is_some_and(|c| c.id() == client.id());
            for (o, idx) in &state.outputs {
                if *idx == i && mine(o) {
                    g.output_enter(o);
                }
            }
            state.groups.push(g);
        }
        for i in 0..state.ws.len() {
            let h = client
                .create_resource::<handle_v1::ExtWorkspaceHandleV1, usize, Self>(dh, 1, i)
                .unwrap();
            m.workspace(&h);
            let ws = &state.ws[i];
            h.id(format!("ws-{i}"));
            h.name(ws.name.into());
            if !ws.hidden {
                h.coordinates((i as u32 + 1).to_ne_bytes().to_vec());
            }
            h.capabilities(
                handle_v1::WorkspaceCapabilities::Activate
                    | handle_v1::WorkspaceCapabilities::Assign,
            );
            state.groups[ws.output].workspace_enter(&h);
            state.handles.push(h);
            state.send_state(i);
        }
        m.done();
        state.manager = Some(m);
    }
}

impl Dispatch<manager_v1::ExtWorkspaceManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        m: &manager_v1::ExtWorkspaceManagerV1,
        req: manager_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        match req {
            manager_v1::Request::Commit => state.commit(),
            manager_v1::Request::Stop => m.finished(),
            _ => {}
        }
    }
}

impl Dispatch<group_v1::ExtWorkspaceGroupHandleV1, usize> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &group_v1::ExtWorkspaceGroupHandleV1,
        _: group_v1::Request,
        _: &usize,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<handle_v1::ExtWorkspaceHandleV1, usize> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &handle_v1::ExtWorkspaceHandleV1,
        req: handle_v1::Request,
        i: &usize,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        match req {
            handle_v1::Request::Activate => state.pending.push((*i, None, true)),
            handle_v1::Request::Assign { workspace_group } => {
                let o = *workspace_group.data::<usize>().unwrap();
                state.pending.push((*i, Some(o), false));
            }
            _ => {}
        }
    }
}

impl GlobalDispatch<hypr_source_v1::HyprlandWorkspaceImageCaptureSourceManagerV1, ()> for State {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<hypr_source_v1::HyprlandWorkspaceImageCaptureSourceManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<hypr_source_v1::HyprlandWorkspaceImageCaptureSourceManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &hypr_source_v1::HyprlandWorkspaceImageCaptureSourceManagerV1,
        req: hypr_source_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let hypr_source_v1::Request::CreateSource {
            source,
            workspace,
            mode,
        } = req
        {
            let i = *workspace.data::<usize>().unwrap();
            let mode = match mode {
                wayland_server::WEnum::Value(m) => format!("{m:?}"),
                wayland_server::WEnum::Unknown(v) => v.to_string(),
            };
            state.note(format!("source {} {mode}", state.ws[i].name));
            init.init(source, i);
        }
    }
}

impl GlobalDispatch<toplevel_list_v1::ExtForeignToplevelListV1, ()> for State {
    fn bind(
        state: &mut Self,
        dh: &DisplayHandle,
        client: &Client,
        resource: New<toplevel_list_v1::ExtForeignToplevelListV1>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let list = init.init(resource, ());
        for (j, w) in state.wins.iter().enumerate() {
            let h = client
                .create_resource::<toplevel_v1::ExtForeignToplevelHandleV1, usize, Self>(dh, 1, j)
                .unwrap();
            list.toplevel(&h);
            h.identifier(w.stable_id.into());
            h.app_id(w.app_id.into());
            h.title(w.title.into());
            h.done();
        }
    }
}

impl Dispatch<toplevel_list_v1::ExtForeignToplevelListV1, ()> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        list: &toplevel_list_v1::ExtForeignToplevelListV1,
        req: toplevel_list_v1::Request,
        _: &(),
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        if let toplevel_list_v1::Request::Stop = req {
            list.finished();
        }
    }
}

impl Dispatch<toplevel_v1::ExtForeignToplevelHandleV1, usize> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &toplevel_v1::ExtForeignToplevelHandleV1,
        _: toplevel_v1::Request,
        _: &usize,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl GlobalDispatch<toplevel_source_v1::ExtForeignToplevelImageCaptureSourceManagerV1, ()>
    for State
{
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<toplevel_source_v1::ExtForeignToplevelImageCaptureSourceManagerV1>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(resource, ());
    }
}

impl Dispatch<toplevel_source_v1::ExtForeignToplevelImageCaptureSourceManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        _: &toplevel_source_v1::ExtForeignToplevelImageCaptureSourceManagerV1,
        req: toplevel_source_v1::Request,
        _: &(),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let toplevel_source_v1::Request::CreateSource {
            source,
            toplevel_handle,
        } = req
        {
            let j = *toplevel_handle.data::<usize>().unwrap();
            state.note(format!("window source {}", state.wins[j].title));
            init.init(source, WIN_SOURCE + j);
        }
    }
}

impl Dispatch<source_v1::ExtImageCaptureSourceV1, usize> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &source_v1::ExtImageCaptureSourceV1,
        _: source_v1::Request,
        _: &usize,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
    }
}

impl GlobalDispatch<copy_manager_v1::ExtImageCopyCaptureManagerV1, (u32, u32)> for State {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        resource: New<copy_manager_v1::ExtImageCopyCaptureManagerV1>,
        size: &(u32, u32),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(resource, *size);
    }
}

impl Dispatch<copy_manager_v1::ExtImageCopyCaptureManagerV1, (u32, u32)> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &copy_manager_v1::ExtImageCopyCaptureManagerV1,
        req: copy_manager_v1::Request,
        &(w, h): &(u32, u32),
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let copy_manager_v1::Request::CreateSession {
            session, source, ..
        } = req
        {
            let i = *source.data::<usize>().unwrap();
            // Windows are narrower than the monitor.
            let (w, h) = if i >= WIN_SOURCE { (w / 2, h) } else { (w, h) };
            let s = init.init(session, (i, (w, h)));
            // Like Hyprland's workspace source: formats first, size last, and only
            // ARGB8888 (plus one the client cannot use).
            s.shm_format(wl_shm::Format::Abgr16161616);
            s.shm_format(wl_shm::Format::Argb8888);
            s.buffer_size(w, h);
            s.done();
        }
    }
}

/// Workspace and picture size of a session.
type SessionData = (usize, (u32, u32));

impl Dispatch<session_v1::ExtImageCopyCaptureSessionV1, SessionData> for State {
    fn request(
        _: &mut Self,
        _: &Client,
        _: &session_v1::ExtImageCopyCaptureSessionV1,
        req: session_v1::Request,
        &(i, size): &SessionData,
        _: &DisplayHandle,
        init: &mut DataInit<'_, Self>,
    ) {
        if let session_v1::Request::CreateFrame { frame } = req {
            init.init(frame, (i, size, Mutex::new(None)));
        }
    }
}

type FrameData = (usize, (u32, u32), Mutex<Option<wl_buffer::WlBuffer>>);

impl Dispatch<frame_v1::ExtImageCopyCaptureFrameV1, FrameData> for State {
    fn request(
        state: &mut Self,
        _: &Client,
        frame: &frame_v1::ExtImageCopyCaptureFrameV1,
        req: frame_v1::Request,
        (i, size, buffer): &FrameData,
        _: &DisplayHandle,
        _: &mut DataInit<'_, Self>,
    ) {
        match req {
            frame_v1::Request::AttachBuffer { buffer: b } => *buffer.lock().unwrap() = Some(b),
            frame_v1::Request::Capture => {
                let (name, win) = match i.checked_sub(WIN_SOURCE) {
                    Some(j) => (state.wins[j].title, true),
                    None => (state.ws[*i].name, false),
                };
                state.note(format!("capture {name}"));
                let b = buffer.lock().unwrap().clone();
                let Some(b) = b else {
                    frame.failed(frame_v1::FailureReason::Unknown);
                    return;
                };
                let (fd, offset, w, h, stride) = b.data::<BufData>().unwrap().clone();
                if (w as u32, h as u32) != *size {
                    frame.failed(frame_v1::FailureReason::BufferConstraints);
                    return;
                }
                fill(&fd, offset, (w as u32, h as u32), stride, |x, y| {
                    if win {
                        win_color(name)
                    } else {
                        pixel(name, *i, x, y, w as u32, h as u32)
                    }
                });
                frame.ready();
            }
            _ => {}
        }
    }
}

/// Paints the buffer (ARGB, opaque).
fn fill(
    fd: &OwnedFd,
    offset: i32,
    (w, h): (u32, u32),
    stride: i32,
    px: impl Fn(u32, u32) -> [u8; 3],
) {
    let len = offset as usize + h as usize * stride as usize;
    unsafe {
        let p = libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd.as_raw_fd(),
            0,
        );
        assert_ne!(p, libc::MAP_FAILED);
        let bytes = std::slice::from_raw_parts_mut(
            p.cast::<u8>().add(offset as usize),
            len - offset as usize,
        );
        for y in 0..h {
            let row = &mut bytes[y as usize * stride as usize..][..w as usize * 4];
            for (x, p) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let [r, g, b] = px(x as u32, y);
                p.copy_from_slice(&[b, g, r, 255]);
            }
        }
        libc::munmap(p, len);
    }
}

/// Runs the fake compositor for a UI test until its socket is removed:
/// `TOUCHVEIL_FAKE_COMPOSITOR=/path/to/socket TOUCHVEIL_FAKE_OUTPUTS=A,B
/// cargo test -p touchveil-overlay serve_fake_compositor -- --ignored --nocapture`
#[test]
#[ignore]
fn serve_fake_compositor() {
    let path = PathBuf::from(std::env::var_os("TOUCHVEIL_FAKE_COMPOSITOR").expect("socket path"));
    let outputs = std::env::var("TOUCHVEIL_FAKE_OUTPUTS").unwrap_or("DP-1,HDMI-A-1".into());
    let outputs: Vec<String> = outputs.split(',').map(String::from).collect();
    let _fake = FakeCompositor::start_at(path.clone(), outputs, (1280, 720));
    eprintln!("fake compositor: listening on {}", path.display());
    while path.exists() {
        std::thread::sleep(Duration::from_millis(200));
    }
}
