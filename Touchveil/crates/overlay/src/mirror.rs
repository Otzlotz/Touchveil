//! Mirror of another monitor: captures (a region of) an output with wlr-screencopy in its
//! own thread and its own Wayland connection, so it never gets in layer-shika's way.
//!
//! Frames are converted to RGBA and handed to the event loop through a one-frame slot:
//! if the overlay has not shown the last frame yet, the new one replaces it, so a slow
//! renderer never builds up a queue. While the mirror is off, the thread sleeps.

use crate::app::Msg;
use crate::dmabuf::{DmaFrame, Gbm, GbmBuffer, RING};
use crate::shm::ShmMap;
use crate::upright::{self, Transform};
use layer_shika::calloop::channel::Sender;
use layer_shika::slint::{Rgba8Pixel, SharedPixelBuffer};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use wayland_client::protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1 as params_v1, zwp_linux_dmabuf_feedback_v1 as feedback_v1,
    zwp_linux_dmabuf_v1 as dmabuf_v1,
};
use wayland_protocols::xdg::xdg_output::zv1::client::{
    zxdg_output_manager_v1 as xdg_manager, zxdg_output_v1 as xdg_output,
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1 as frame_v1, zwlr_screencopy_manager_v1 as manager_v1,
};

/// What to capture.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    /// Connector name of the monitor, e.g. "DP-1".
    pub output: String,
    /// x, y, width, height in logical pixels of that monitor; `None` = the whole monitor.
    pub region: Option<[i32; 4]>,
    /// Draw the mouse cursor into the mirror.
    pub cursor: bool,
    /// Upper limit for frames per second.
    pub fps: u32,
    /// Try GPU buffers (DMA-BUF) instead of shared memory (experimental).
    pub dmabuf: bool,
    /// How frames of a rotated or flipped monitor are turned upright.
    pub transform: upright::Mode,
}

pub type Frame = SharedPixelBuffer<Rgba8Pixel>;

/// A captured picture: converted pixels, or a GPU buffer for the zero-copy path.
pub enum Picture {
    Pixels(Frame),
    Gpu(DmaFrame),
}

impl Picture {
    pub fn size(&self) -> (u32, u32) {
        match self {
            Picture::Pixels(f) => (f.width(), f.height()),
            Picture::Gpu(d) => (d.width, d.height),
        }
    }
}

/// Numbers the rings of GPU buffers, so textures of an old ring are never reused.
static RING_IDS: AtomicU64 = AtomicU64::new(1);

/// What a frame shows on the mirrored monitor: x, y, width, height normalized to its
/// logical size. `None` if that size is unknown (compositor without xdg-output).
pub type Area = Option<[f32; 4]>;

struct Shared {
    running: AtomicBool,
    request: Mutex<Option<Request>>,
    /// Newest frame that the event loop has not taken yet.
    latest: Mutex<Option<(Picture, Area)>>,
    /// The GPU path failed: shared memory for as long as the overlay runs.
    dma_off: AtomicBool,
}

impl Shared {
    /// The mirror is on and still wants `req`.
    fn wants(&self, req: &Request) -> bool {
        self.running.load(Ordering::Relaxed) && self.request.lock().unwrap().as_ref() == Some(req)
    }
}

/// Handle in the event loop; the capture thread lives as long as the overlay.
pub struct Mirror {
    shared: Arc<Shared>,
    thread: std::thread::Thread,
}

impl Mirror {
    pub fn spawn(tx: Sender<Msg>) -> Self {
        let shared = Arc::new(Shared {
            running: AtomicBool::new(false),
            request: Mutex::new(None),
            latest: Mutex::new(None),
            dma_off: AtomicBool::new(false),
        });
        let s = shared.clone();
        let handle = std::thread::spawn(move || worker(&s, &tx));
        Self {
            shared,
            thread: handle.thread().clone(),
        }
    }

    pub fn start(&self, req: Request) {
        *self.shared.request.lock().unwrap() = Some(req);
        // A frame of the previous request must not show up as one of this.
        self.shared.latest.lock().unwrap().take();
        self.shared.running.store(true, Ordering::Relaxed);
        self.thread.unpark();
    }

    pub fn stop(&self) {
        self.shared.running.store(false, Ordering::Relaxed);
        self.shared.latest.lock().unwrap().take();
    }

    /// The newest frame, if there is one that was not taken yet.
    pub fn take(&self) -> Option<(Picture, Area)> {
        self.shared.latest.lock().unwrap().take()
    }
}

/// One picture of a whole monitor (a screenshot), upright, as straight RGBA. Uses its own
/// Wayland connection; blocks until the frame is there.
pub fn capture_once(
    output: &str,
    cursor: bool,
    transform: upright::Mode,
) -> Result<image::RgbaImage, String> {
    let req = Request {
        output: output.to_string(),
        region: None,
        cursor,
        fps: 60,
        dmabuf: false,
        transform,
    };
    let shared = Shared {
        running: AtomicBool::new(true),
        request: Mutex::new(Some(req.clone())),
        latest: Mutex::new(None),
        dma_off: AtomicBool::new(true),
    };
    let mut session = Session::connect()?;
    session.run(&req, &shared, None)?;
    let frame = shared.latest.lock().unwrap().take();
    match frame {
        Some((Picture::Pixels(f), _)) => {
            let (w, h) = (f.width(), f.height());
            let mut bytes = f.as_bytes().to_vec();
            // A screen has no see-through parts.
            for px in bytes.as_chunks_mut::<4>().0 {
                px[3] = 255;
            }
            image::RgbaImage::from_raw(w, h, bytes)
                .ok_or_else(|| "The screenshot has a wrong size.".to_string())
        }
        _ => Err(format!("No picture came from \"{output}\".")),
    }
}

fn worker(shared: &Shared, tx: &Sender<Msg>) {
    let mut session: Option<Session> = None;
    loop {
        if !shared.running.load(Ordering::Relaxed) {
            std::thread::park();
            continue;
        }
        let Some(req) = shared.request.lock().unwrap().clone() else {
            std::thread::park();
            continue;
        };
        let s = match session.take() {
            Some(s) => Ok(s),
            None => Session::connect(),
        };
        let result = s.and_then(|mut s| {
            let r = s.run(&req, shared, Some(tx));
            session = Some(s);
            r
        });
        if let Err(e) = result {
            // A connection that died while GPU buffers were tried and none had worked yet
            // most likely died of them (some compositors reject a buffer with a protocol
            // error): do not try them again.
            if let Some(s) = &session {
                if s.ring.is_some() && !s.gpu_worked {
                    eprintln!("Mirror: giving up on DMA-BUF after: {e}");
                    shared.dma_off.store(true, Ordering::Relaxed);
                }
            }
            // Report once, then retry calmly (the monitor may come back).
            session = None;
            if tx.send(Msg::MirrorError(e)).is_err() {
                return;
            }
            let until = Instant::now() + Duration::from_secs(2);
            while shared.running.load(Ordering::Relaxed) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

#[derive(Default)]
struct FrameInfo {
    /// Supported SHM formats offered for this frame: (format, width, height, stride).
    shm: Vec<(wl_shm::Format, u32, u32, u32)>,
    /// GPU buffer offered for this frame (version 3): (DRM format, width, height).
    dmabuf: Option<(u32, u32, u32)>,
    buffer_done: bool,
    y_invert: bool,
    ready: bool,
    failed: bool,
}

struct State {
    outputs: Vec<(wl_output::WlOutput, Option<String>)>,
    /// Transform of each output (same order), from wl_output.
    transforms: Vec<Transform>,
    /// Logical size of each output (same order), from xdg-output.
    logical: Vec<Option<(i32, i32)>>,
    xdg: Option<xdg_manager::ZxdgOutputManagerV1>,
    dmabuf: Option<dmabuf_v1::ZwpLinuxDmabufV1>,
    shm: Option<wl_shm::WlShm>,
    manager: Option<(manager_v1::ZwlrScreencopyManagerV1, u32)>,
    frame: FrameInfo,
    /// The compositor's main GPU (dev_t), from linux-dmabuf feedback (version 4).
    main_device: Option<u64>,
    /// Answer to the last `create` of a GPU buffer: the buffer, or `None` if it failed.
    created: Option<Option<wl_buffer::WlBuffer>>,
}

/// A shared memory buffer the compositor copies into.
struct ShmBuffer {
    key: (wl_shm::Format, u32, u32, u32),
    buffer: wl_buffer::WlBuffer,
    pool: wl_shm_pool::WlShmPool,
    mem: ShmMap,
}

impl Drop for ShmBuffer {
    fn drop(&mut self) {
        self.buffer.destroy();
        self.pool.destroy();
    }
}

struct Session {
    conn: Connection,
    queue: EventQueue<State>,
    state: State,
    buffer: Option<ShmBuffer>,
    /// GPU buffers; declared before `gbm`, so they are freed first.
    ring: Option<Ring>,
    gbm: Option<Gbm>,
    /// The GPU path failed once in this session: shared memory from now on.
    dma_failed: bool,
    /// A frame arrived in a GPU buffer.
    gpu_worked: bool,
    /// Told the log that a rotated monitor uses shared memory.
    dma_turn_noted: bool,
    /// The compositor is Hyprland (for [`upright::decide`]).
    hyprland: bool,
}

/// GPU buffers the compositor copies into, used in turn.
struct Ring {
    id: u64,
    /// (DRM format, width, height)
    key: (u32, u32, u32),
    bufs: Vec<RingBuf>,
    next: usize,
}

struct RingBuf {
    wl: wl_buffer::WlBuffer,
    fd: Arc<OwnedFd>,
    stride: u32,
    offset: u32,
    modifier: u64,
    _bo: GbmBuffer,
}

impl Drop for Ring {
    fn drop(&mut self) {
        for b in &self.bufs {
            b.wl.destroy();
        }
    }
}

impl Session {
    fn connect() -> Result<Self, String> {
        let conn = Connection::connect_to_env().map_err(|e| format!("Wayland: {e}"))?;
        let mut queue = conn.new_event_queue();
        conn.display().get_registry(&queue.handle(), ());
        let mut state = State {
            outputs: Vec::new(),
            transforms: Vec::new(),
            logical: Vec::new(),
            xdg: None,
            dmabuf: None,
            shm: None,
            manager: None,
            frame: FrameInfo::default(),
            main_device: None,
            created: None,
        };
        // Globals and binds, then the names of the outputs.
        for _ in 0..2 {
            queue
                .roundtrip(&mut state)
                .map_err(|e| format!("Wayland: {e}"))?;
        }
        if state.manager.is_none() {
            return Err("The compositor does not support wlr-screencopy.".into());
        }
        // Logical sizes, to know which part of the monitor a region is.
        if let Some(xdg) = &state.xdg {
            let qh = queue.handle();
            for (i, (o, _)) in state.outputs.iter().enumerate() {
                xdg.get_xdg_output(o, &qh, i);
            }
            queue
                .roundtrip(&mut state)
                .map_err(|e| format!("Wayland: {e}"))?;
        }
        if state.shm.is_none() {
            return Err("The compositor offers no wl_shm.".into());
        }
        Ok(Self {
            conn,
            queue,
            state,
            buffer: None,
            ring: None,
            gbm: None,
            dma_failed: false,
            gpu_worked: false,
            dma_turn_noted: false,
            hyprland: std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some(),
        })
    }

    /// Captures frames until the mirror is switched off or the request changes. Without
    /// `tx` only one frame (a screenshot), left in `shared.latest`.
    fn run(
        &mut self,
        req: &Request,
        shared: &Shared,
        tx: Option<&Sender<Msg>>,
    ) -> Result<(), String> {
        let (index, output) = self
            .state
            .outputs
            .iter()
            .enumerate()
            .find(|(_, (_, n))| n.as_deref() == Some(req.output.as_str()))
            .map(|(i, (o, _))| (i, o.clone()))
            .ok_or_else(|| {
                let names: Vec<&str> = self
                    .state
                    .outputs
                    .iter()
                    .filter_map(|(_, n)| n.as_deref())
                    .collect();
                format!(
                    "Monitor \"{}\" not found. Available: {}",
                    req.output,
                    names.join(", ")
                )
            })?;
        let (manager, version) = self.state.manager.clone().unwrap();
        let min_interval = Duration::from_secs(1) / req.fps.clamp(1, 240);
        let mut first = true;
        loop {
            if !shared.wants(req) {
                return Ok(());
            }
            let started = Instant::now();
            self.state.frame = FrameInfo::default();
            let qh = self.queue.handle();
            let cursor = i32::from(req.cursor);
            let frame = match req.region {
                Some([x, y, w, h]) => {
                    manager.capture_output_region(cursor, &output, x, y, w, h, &qh, ())
                }
                None => manager.capture_output(cursor, &output, &qh, ()),
            };
            // Buffer parameters: with version 3 all formats are announced before buffer_done.
            let have_info = |f: &FrameInfo| {
                f.failed
                    || if version >= 3 {
                        f.buffer_done
                    } else {
                        !f.shm.is_empty()
                    }
            };
            if !self.dispatch_until(shared, req, have_info)? {
                frame.destroy();
                return Ok(()); // switched off or to another monitor
            }
            if self.state.frame.failed {
                frame.destroy();
                return Err(format!("Capturing \"{}\" failed.", req.output));
            }
            // Frames of rotated or flipped monitors may need turning upright.
            let turn = self.turn(req, index);
            if !turn.is_normal() && req.dmabuf && !self.dma_turn_noted {
                // The GPU path shows buffers as they are; turning them needs the CPU.
                eprintln!(
                    "Mirror: \"{}\" is rotated, using shared memory.",
                    req.output
                );
                self.dma_turn_noted = true;
            }
            // GPU buffer if wanted and possible, otherwise shared memory.
            let gpu = match self.state.frame.dmabuf {
                Some(key)
                    if req.dmabuf
                        && !self.dma_failed
                        && !shared.dma_off.load(Ordering::Relaxed)
                        && turn.is_normal() =>
                {
                    match self.ring_for(key) {
                        Ok(i) => Some(i),
                        Err(e) => {
                            eprintln!("Mirror: DMA-BUF not available ({e}), using shared memory.");
                            self.dma_failed = true;
                            self.ring = None;
                            None
                        }
                    }
                }
                _ => None,
            };
            let buffer = match gpu {
                Some(i) => &self.ring.as_ref().unwrap().bufs[i].wl,
                None => {
                    let Some(&key) = self.state.frame.shm.first() else {
                        frame.destroy();
                        return Err("No supported pixel format offered for the mirror.".into());
                    };
                    self.buffer_for(key)?
                }
            };
            // copy_with_damage waits until something changed (version 2 and up).
            if first || version < 2 {
                frame.copy(buffer);
            } else {
                frame.copy_with_damage(buffer);
            }
            first = false;
            let done = self.dispatch_until(shared, req, |f| f.ready || f.failed);
            frame.destroy();
            if !done? {
                return Ok(()); // switched off or to another monitor while waiting
            }
            if self.state.frame.failed && gpu.is_some() {
                eprintln!("Mirror: copying into a GPU buffer failed, using shared memory.");
                self.dma_failed = true;
                shared.dma_off.store(true, Ordering::Relaxed);
                self.ring = None;
                first = true;
                continue;
            }
            self.gpu_worked |= gpu.is_some();
            if self.state.frame.failed {
                return Err(format!("Capturing \"{}\" failed.", req.output));
            }
            let y_invert = self.state.frame.y_invert;
            let pixels = match gpu {
                Some(i) => {
                    let ring = self.ring.as_mut().unwrap();
                    ring.next = (i + 1) % ring.bufs.len();
                    let b = &ring.bufs[i];
                    let (format, width, height) = ring.key;
                    Picture::Gpu(DmaFrame {
                        fd: b.fd.clone(),
                        key: (ring.id, i),
                        width,
                        height,
                        stride: b.stride,
                        offset: b.offset,
                        modifier: b.modifier,
                        format,
                        y_invert,
                    })
                }
                None => Picture::Pixels(self.convert(y_invert, turn)),
            };
            let logical = self.state.logical.get(index).copied().flatten();
            let area = area(req.region, logical);
            if !shared.wants(req) {
                return Ok(()); // switched while converting
            }
            let was_empty = shared
                .latest
                .lock()
                .unwrap()
                .replace((pixels, area))
                .is_none();
            let Some(tx) = tx else {
                return Ok(()); // one frame only
            };
            if was_empty && tx.send(Msg::MirrorFrame).is_err() {
                return Ok(());
            }
            if let Some(rest) = min_interval.checked_sub(started.elapsed()) {
                std::thread::sleep(rest);
            }
        }
    }

    /// Dispatches events until `done` holds. Wakes up every 100 ms to check whether `req`
    /// is still wanted; returns `Ok(false)` if the mirror was switched off or to another
    /// monitor (a static picture would otherwise never let go).
    fn dispatch_until(
        &mut self,
        shared: &Shared,
        req: &Request,
        done: impl Fn(&FrameInfo) -> bool,
    ) -> Result<bool, String> {
        let err = |e: &dyn std::fmt::Display| format!("Wayland: {e}");
        loop {
            self.queue
                .dispatch_pending(&mut self.state)
                .map_err(|e| err(&e))?;
            if done(&self.state.frame) {
                return Ok(true);
            }
            if !shared.wants(req) {
                return Ok(false);
            }
            self.conn.flush().map_err(|e| err(&e))?;
            if let Some(guard) = self.queue.prepare_read() {
                let mut pfd = libc::pollfd {
                    fd: guard.connection_fd().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                let n = unsafe { libc::poll(&mut pfd, 1, 100) };
                if n > 0 {
                    guard.read().map_err(|e| err(&e))?;
                }
            }
        }
    }

    /// Index of a free GPU buffer of the ring for `key`; creates the ring if needed.
    /// A buffer is free when the event loop holds no frame of it (neither waiting to be
    /// shown nor on screen), so the compositor never writes into the picture on screen.
    fn ring_for(&mut self, key: (u32, u32, u32)) -> Result<usize, String> {
        if let Some(r) = self.ring.as_ref().filter(|r| r.key == key) {
            let n = r.bufs.len();
            let free = (0..n)
                .map(|k| (r.next + k) % n)
                .find(|&i| Arc::strong_count(&r.bufs[i].fd) == 1);
            // All busy cannot happen with RING buffers; if it does, take the oldest.
            return Ok(free.unwrap_or(r.next));
        }
        self.ring = None;
        let manager = self
            .state
            .dmabuf
            .clone()
            .ok_or("the compositor offers no zwp_linux_dmabuf_v1")?;
        if self.gbm.is_none() {
            // Allocate on the GPU the compositor renders with (multi-GPU systems).
            if manager.version() >= 4 && self.state.main_device.is_none() {
                let fb = manager.get_default_feedback(&self.queue.handle(), ());
                self.queue
                    .roundtrip(&mut self.state)
                    .map_err(|e| format!("Wayland: {e}"))?;
                fb.destroy();
            }
            self.gbm = Some(Gbm::open(self.state.main_device)?);
        }
        let gbm = self.gbm.as_ref().unwrap();
        let (format, w, h) = key;
        let qh = self.queue.handle();
        let mut bufs: Vec<RingBuf> = Vec::with_capacity(RING);
        for _ in 0..RING {
            let bo = gbm.buffer(w, h, format)?;
            let (fd, stride, offset, modifier) = bo.export()?;
            let params = manager.create_params(&qh, ());
            params.add(
                fd.as_fd(),
                0,
                offset,
                stride,
                (modifier >> 32) as u32,
                (modifier & 0xffff_ffff) as u32,
            );
            // `create` instead of `create_immed`: a buffer the compositor cannot import
            // is answered with `failed`, not with a protocol error that ends the connection.
            self.state.created = None;
            params.create(w as i32, h as i32, format, params_v1::Flags::empty());
            while self.state.created.is_none() {
                self.queue
                    .blocking_dispatch(&mut self.state)
                    .map_err(|e| format!("Wayland: {e}"))?;
            }
            params.destroy();
            let Some(wl) = self.state.created.take().flatten() else {
                for b in &bufs {
                    b.wl.destroy();
                }
                return Err(format!(
                    "the compositor did not accept a GPU buffer ({w}x{h}, format {format:#x}, \
                     modifier {modifier:#x})"
                ));
            };
            bufs.push(RingBuf {
                wl,
                fd: Arc::new(fd),
                stride,
                offset,
                modifier,
                _bo: bo,
            });
        }
        self.ring = Some(Ring {
            id: RING_IDS.fetch_add(1, Ordering::Relaxed),
            key,
            bufs,
            next: 0,
        });
        Ok(0)
    }

    /// Reuses the buffer if size and format stay the same.
    fn buffer_for(
        &mut self,
        key: (wl_shm::Format, u32, u32, u32),
    ) -> Result<&wl_buffer::WlBuffer, String> {
        if self.buffer.as_ref().is_none_or(|b| b.key != key) {
            self.buffer = None;
            let (format, w, h, stride) = key;
            let len = stride as usize * h as usize;
            let mem = ShmMap::new(c"touchveil-mirror", len)?;
            let qh = self.queue.handle();
            let shm = self.state.shm.as_ref().unwrap();
            let pool = shm.create_pool(mem.fd.as_fd(), len as i32, &qh, ());
            let buffer = pool.create_buffer(0, w as i32, h as i32, stride as i32, format, &qh, ());
            self.buffer = Some(ShmBuffer {
                key,
                buffer,
                pool,
                mem,
            });
        }
        Ok(&self.buffer.as_ref().unwrap().buffer)
    }

    /// How the frames of the current capture are turned upright.
    fn turn(&self, req: &Request, index: usize) -> Transform {
        let f = &self.state.frame;
        let size = match (f.shm.first(), f.dmabuf) {
            (Some(&(_, w, h, _)), _) | (None, Some((_, w, h))) => (w, h),
            _ => (0, 0),
        };
        let expected = match req.region {
            Some([_, _, w, h]) => Some((w, h)),
            None => self.state.logical.get(index).copied().flatten(),
        };
        let t = self
            .state
            .transforms
            .get(index)
            .copied()
            .unwrap_or_default();
        upright::decide(req.transform, t, size, expected, self.hyprland)
    }

    /// Copies the captured pixels into an upright RGBA buffer for Slint.
    fn convert(&self, y_invert: bool, turn: Transform) -> Frame {
        let b = self.buffer.as_ref().unwrap();
        let (format, w, h, stride) = b.key;
        let src = b.mem.bytes();
        let (uw, uh) = turn.upright_size(w, h);
        let mut out = Frame::new(uw, uh);
        upright::convert(
            src,
            out.make_mut_bytes(),
            format,
            w,
            h,
            stride,
            y_invert,
            turn,
        );
        out
    }
}

/// Byte order in memory of the formats we accept: index of R, G, B, A and whether the
/// alpha channel is meaningful.
pub(crate) fn layout(format: wl_shm::Format) -> Option<([usize; 4], bool)> {
    use wl_shm::Format as F;
    match format {
        // Little endian: ARGB8888 is B, G, R, A in memory.
        F::Argb8888 => Some(([2, 1, 0, 3], true)),
        F::Xrgb8888 => Some(([2, 1, 0, 3], false)),
        F::Abgr8888 => Some(([0, 1, 2, 3], true)),
        F::Xbgr8888 => Some(([0, 1, 2, 3], false)),
        _ => None,
    }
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
                state.transforms.push(Transform::NORMAL);
                state.logical.push(None);
            }
            "zwp_linux_dmabuf_v1" if version >= 3 => {
                state.dmabuf = Some(registry.bind(name, version.min(4), qh, ()));
            }
            "zxdg_output_manager_v1" => {
                state.xdg = Some(registry.bind(name, 2.min(version), qh, ()))
            }
            "wl_shm" => state.shm = Some(registry.bind(name, 1, qh, ())),
            "zwlr_screencopy_manager_v1" => {
                let v = version.min(3);
                state.manager = Some((registry.bind(name, v, qh, ()), v));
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
        match event {
            wl_output::Event::Name { name } => state.outputs[*idx].1 = Some(name),
            wl_output::Event::Geometry {
                transform: WEnum::Value(t),
                ..
            } => state.transforms[*idx] = Transform::from_wl(t.into()),
            _ => {}
        }
    }
}

impl Dispatch<frame_v1::ZwlrScreencopyFrameV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &frame_v1::ZwlrScreencopyFrameV1,
        event: frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let f = &mut state.frame;
        match event {
            frame_v1::Event::Buffer {
                format: WEnum::Value(format),
                width,
                height,
                stride,
            } if upright::supported(format) => f.shm.push((format, width, height, stride)),
            frame_v1::Event::Flags {
                flags: WEnum::Value(flags),
            } => f.y_invert = flags.contains(frame_v1::Flags::YInvert),
            frame_v1::Event::LinuxDmabuf {
                format,
                width,
                height,
            } => f.dmabuf = Some((format, width, height)),
            frame_v1::Event::BufferDone => f.buffer_done = true,
            frame_v1::Event::Ready { .. } => f.ready = true,
            frame_v1::Event::Failed => f.failed = true,
            _ => {}
        }
    }
}

impl Dispatch<xdg_output::ZxdgOutputV1, usize> for State {
    fn event(
        state: &mut Self,
        _: &xdg_output::ZxdgOutputV1,
        event: xdg_output::Event,
        idx: &usize,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_output::Event::LogicalSize { width, height } = event {
            state.logical[*idx] = Some((width, height));
        }
    }
}

/// Part of the monitor that `region` covers, normalized to its logical size.
fn area(region: Option<[i32; 4]>, logical: Option<(i32, i32)>) -> Area {
    let Some([x, y, w, h]) = region else {
        return Some([0.0, 0.0, 1.0, 1.0]);
    };
    let (lw, lh) = logical.filter(|&(w, h)| w > 0 && h > 0)?;
    let (lw, lh) = (lw as f32, lh as f32);
    let x0 = (x as f32 / lw).clamp(0.0, 1.0);
    let y0 = (y as f32 / lh).clamp(0.0, 1.0);
    let x1 = ((x + w) as f32 / lw).clamp(0.0, 1.0);
    let y1 = ((y + h) as f32 / lh).clamp(0.0, 1.0);
    Some([x0, y0, x1 - x0, y1 - y0])
}

wayland_client::delegate_noop!(State: ignore xdg_manager::ZxdgOutputManagerV1);
wayland_client::delegate_noop!(State: ignore dmabuf_v1::ZwpLinuxDmabufV1);

impl Dispatch<params_v1::ZwpLinuxBufferParamsV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &params_v1::ZwpLinuxBufferParamsV1,
        event: params_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            params_v1::Event::Created { buffer } => state.created = Some(Some(buffer)),
            params_v1::Event::Failed => state.created = Some(None),
            _ => {}
        }
    }

    wayland_client::event_created_child!(State, params_v1::ZwpLinuxBufferParamsV1, [
        params_v1::EVT_CREATED_OPCODE => (wl_buffer::WlBuffer, ()),
    ]);
}

impl Dispatch<feedback_v1::ZwpLinuxDmabufFeedbackV1, ()> for State {
    fn event(
        state: &mut Self,
        _: &feedback_v1::ZwpLinuxDmabufFeedbackV1,
        event: feedback_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        // The format table's fd is closed when the event is dropped.
        if let feedback_v1::Event::MainDevice { device } = event {
            state.main_device = crate::dmabuf::dev_t_from(&device);
        }
    }
}
wayland_client::delegate_noop!(State: ignore wl_shm::WlShm);
wayland_client::delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
wayland_client::delegate_noop!(State: ignore wl_buffer::WlBuffer);
wayland_client::delegate_noop!(State: ignore manager_v1::ZwlrScreencopyManagerV1);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn region_area_on_the_monitor() {
        assert_eq!(area(None, None), Some([0.0, 0.0, 1.0, 1.0]));
        assert_eq!(
            area(Some([960, 0, 960, 540]), Some((1920, 1080))),
            Some([0.5, 0.0, 0.5, 0.5])
        );
        // Unknown monitor size, or a region reaching past the monitor.
        assert_eq!(area(Some([0, 0, 10, 10]), None), None);
        assert_eq!(
            area(Some([960, 540, 1920, 1080]), Some((1920, 1080))),
            Some([0.5, 0.5, 0.5, 0.5])
        );
    }

    #[test]
    fn layout_knows_eight_bit_formats() {
        assert_eq!(layout(wl_shm::Format::Abgr8888), Some(([0, 1, 2, 3], true)));
        assert!(layout(wl_shm::Format::Rgb565).is_none());
    }
}
