//! Touchveil SDK: show a picture on Touchveil's touchscreen and get its touches.
//!
//! A [`Surface`] is a *touch app*: Touchveil lists it under "Touch apps", and shown
//! fullscreen every finger on it comes back as an [`Event`] (multitouch, no zoom, no
//! delay). With [`Options::ask`] it asks to be shown right away: Touchveil shows a box
//! with Show, Always show and Not now.
//!
//! ```no_run
//! use touchveil::{Event, Options, Surface};
//!
//! let surface = Surface::open(&Options::new("My map", 640, 360).ask(true))?;
//! let mut pixels = vec![0u8; 640 * 360 * 4]; // RGBA
//! loop {
//!     while let Some(ev) = surface.poll_event() {
//!         if let Event::Down { x, y, .. } = ev {
//!             println!("touched at {x} {y}"); // 0..1 across the picture
//!         }
//!     }
//!     // ... draw into `pixels` ...
//!     surface.submit_rgba(&pixels, 640 * 4)?;
//!     std::thread::sleep(std::time::Duration::from_millis(16));
//! }
//! # Ok::<(), touchveil::Error>(())
//! ```
//!
//! A surface can put **buttons** over its picture: Touchveil draws them in its own look,
//! fingers on them do not reach the picture, and presses come back as events
//! ([`Surface::set_button`], [`Event::ButtonUp`]).
//!
//! ```no_run
//! # use touchveil::{Button, Event, Options, Surface};
//! # let surface = Surface::open(&Options::new("My map", 640, 360))?;
//! const JUMP: u32 = 1;
//! // Bottom right corner, x, y, width, height from 0 to 1 across the picture.
//! surface.set_button(JUMP, &Button::new("Jump", [0.8, 0.75, 0.18, 0.2]))?;
//! while let Some(ev) = surface.poll_event() {
//!     if ev == (Event::ButtonDown { id: JUMP }) {
//!         // jump while it is held, until ButtonUp or ButtonCancel
//!     }
//! }
//! # Ok::<(), touchveil::Error>(())
//! ```
//!
//! Underneath, the picture is a PipeWire video stream (so it also works with every
//! PipeWire tool) and the touches come over a Unix socket in `$XDG_RUNTIME_DIR`, in
//! Touchveil's touch protocol version 3 (see Touchveil's DEV.md, "Touch apps").
//!
//! A program that draws with the GPU (a game, OpenGL or Vulkan) can skip the copy over
//! the CPU: a surface opened with [`Options::gpu`] hands out [`GpuBuffer`]s, RGBA
//! DMA-BUFs, to render into ([`Surface::acquire_buffer`], [`Surface::submit_buffer`]).
//!
//! For C, C++, C#, Java and others there is a C interface: `include/touchveil.h` and
//! `libtouchveil.so` / `libtouchveil.a`.

mod ffi;
mod gpu;
mod pw;
mod readback;
mod touch;

use std::fmt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Largest picture side the SDK accepts.
pub const MAX_SIDE: u32 = 8192;

/// What happens on the touchscreen. `id` tells fingers apart while they are down; `x`
/// and `y` go from 0 to 1 across the picture (top left is 0, 0). New kinds of events may
/// be added.
#[derive(Clone, Copy, Debug, PartialEq)]
#[non_exhaustive]
pub enum Event {
    /// Touchveil connected (or the picture's size changed): the picture is this large on
    /// the touchscreen, in pixels. A good size to draw in.
    Hello {
        width: u32,
        height: u32,
    },
    /// The picture is shown fullscreen now.
    Shown,
    /// It is not any more.
    Hidden,
    Down {
        id: u32,
        x: f32,
        y: f32,
    },
    Move {
        id: u32,
        x: f32,
        y: f32,
    },
    Up {
        id: u32,
    },
    /// Touchveil took the finger back (its panel gesture, the view closed): forget it, it
    /// did not end as a release.
    Cancel {
        id: u32,
    },
    /// A finger came down on button `id` (a plain one, not a toggle).
    ButtonDown {
        id: u32,
    },
    /// It lifted on the button: the button was pressed ("clicked").
    ButtonUp {
        id: u32,
    },
    /// It slid off the button, or Touchveil took it back: no press.
    ButtonCancel {
        id: u32,
    },
    /// A tap switched toggle button `id` on or off (Touchveil already shows it so).
    ButtonToggle {
        id: u32,
        on: bool,
    },
}

/// A button over the picture, drawn by Touchveil ([`Surface::set_button`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Button {
    pub label: String,
    /// x, y, width, height from 0 to 1 across the picture (top left is 0, 0).
    pub rect: [f32; 4],
    /// A toggle: a tap switches it on or off ([`Event::ButtonToggle`]) instead of
    /// down / up.
    pub toggle: bool,
    /// A toggle is on.
    pub on: bool,
}

impl Button {
    /// A plain button: [`Event::ButtonDown`], then [`Event::ButtonUp`] or
    /// [`Event::ButtonCancel`].
    pub fn new(label: &str, rect: [f32; 4]) -> Self {
        Self {
            label: label.to_string(),
            rect,
            toggle: false,
            on: false,
        }
    }

    /// A toggle button that starts `on` or off.
    pub fn toggle(label: &str, rect: [f32; 4], on: bool) -> Self {
        Self {
            toggle: true,
            on,
            ..Self::new(label, rect)
        }
    }
}

#[derive(Debug)]
pub enum Error {
    /// Width or height is 0 or larger than [`MAX_SIDE`].
    Size,
    /// A frame does not fit the surface's size.
    Frame(String),
    /// The touch socket could not be made.
    Socket(std::io::Error),
    /// PipeWire is not running, or the stream could not be made.
    PipeWire(String),
    /// The PipeWire thread is gone.
    Closed,
    /// No GPU buffers for a GPU surface (no GPU or no libgbm), or a call that needs a
    /// GPU surface (or one that does not).
    Gpu(String),
    /// A button id of 0, a rectangle outside the picture, too many buttons, or no such
    /// button.
    Button(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Size => write!(f, "width and height must be 1 to {MAX_SIDE}"),
            Error::Frame(e) => write!(f, "frame: {e}"),
            Error::Socket(e) => write!(f, "touch socket: {e}"),
            Error::PipeWire(e) => f.write_str(e),
            Error::Closed => f.write_str("the surface's PipeWire thread has ended"),
            Error::Gpu(e) => write!(f, "GPU: {e}"),
            Error::Button(e) => write!(f, "button: {e}"),
        }
    }
}

impl std::error::Error for Error {}

/// How a [`Surface`] presents itself.
#[derive(Clone, Debug)]
pub struct Options {
    /// Shown in Touchveil's list and box.
    pub title: String,
    /// The sending program; defaults to the executable's name.
    pub app_name: Option<String>,
    /// Size of the frames in pixels.
    pub width: u32,
    pub height: u32,
    /// Ask to be shown as soon as it exists (Touchveil shows a box).
    pub ask: bool,
    /// Frames come in GPU buffers ([`Surface::acquire_buffer`]) instead of
    /// [`Surface::submit_rgba`].
    pub gpu: bool,
}

impl Options {
    pub fn new(title: &str, width: u32, height: u32) -> Self {
        Self {
            title: title.to_string(),
            app_name: None,
            width,
            height,
            ask: false,
            gpu: false,
        }
    }

    pub fn ask(mut self, ask: bool) -> Self {
        self.ask = ask;
        self
    }

    /// A GPU surface: see [`GpuBuffer`]. Opening fails without a GPU (DRM render node,
    /// `TOUCHVEIL_RENDER_NODE` picks one) or libgbm.
    pub fn gpu(mut self, gpu: bool) -> Self {
        self.gpu = gpu;
        self
    }

    pub fn app_name(mut self, name: &str) -> Self {
        self.app_name = Some(name.to_string());
        self
    }
}

/// A GPU buffer of a GPU surface to render the next frame into: `width` × `height`
/// pixels, DRM format `fourcc` (`DRM_FORMAT_ABGR8888`: R, G, B, A bytes, OpenGL's
/// `GL_RGBA8`), one plane at `offset` with rows `stride` bytes apart. Row 0 is the top of
/// the picture. The layout is `modifier`: linear (0) where the GPU can render into that,
/// else the driver's own (NVIDIA), so always pass it on when importing.
///
/// Import it once per `id` (e.g. with `EGL_EXT_image_dma_buf_import` as the color
/// attachment of a framebuffer) and keep it: a surface has the same few buffers for its
/// whole life. `fd` belongs to the surface: do not close it (`dup` it if you need it
/// longer than the surface).
///
/// Wait for the GPU to finish before [`Surface::submit_buffer`] (`glFinish`, or a fence),
/// Touchveil may read the buffer right after.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GpuBuffer {
    pub id: u32,
    pub fd: std::os::fd::RawFd,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub offset: u32,
    pub fourcc: u32,
    pub modifier: u64,
}

/// A picture on Touchveil's touchscreen and its touches. Closes when dropped.
pub struct Surface {
    width: u32,
    height: u32,
    slot: Arc<Mutex<pw::Slot>>,
    cmds: pipewire::channel::Sender<pw::Cmd>,
    thread: Option<std::thread::JoinHandle<()>>,
    queue: Arc<touch::Queue>,
    stop: Arc<AtomicBool>,
    socket: PathBuf,
    /// A GPU surface's buffers.
    gpu: Option<Arc<Vec<gpu::Bo>>>,
}

impl Surface {
    /// Makes the surface: a PipeWire stream and its touch socket. Fails if PipeWire is
    /// not running.
    pub fn open(opts: &Options) -> Result<Self, Error> {
        let (w, h) = (opts.width, opts.height);
        if !(1..=MAX_SIDE).contains(&w) || !(1..=MAX_SIDE).contains(&h) {
            return Err(Error::Size);
        }
        let ring = if opts.gpu {
            Some(Arc::new(gpu::ring(w, h).map_err(Error::Gpu)?))
        } else {
            None
        };
        let queue = Arc::new(touch::Queue::default());
        let stop = Arc::new(AtomicBool::new(false));
        let socket = touch::socket_path();
        touch::listen(&socket, queue.clone(), stop.clone()).map_err(Error::Socket)?;
        let app_name = opts.app_name.clone().unwrap_or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                .unwrap_or_else(|| "touchveil-app".into())
        });
        let slot = Arc::new(Mutex::new(pw::Slot::default()));
        let setup = pw::Setup {
            title: opts.title.clone(),
            app_name,
            width: w,
            height: h,
            socket: socket.to_string_lossy().into_owned(),
            ask: opts.ask,
            gpu: ring.clone(),
        };
        let (cmds, thread) = match pw::spawn(setup, slot.clone()) {
            Ok(t) => t,
            Err(e) => {
                stop.store(true, Ordering::Relaxed);
                let _ = std::fs::remove_file(&socket);
                return Err(Error::PipeWire(e));
            }
        };
        Ok(Self {
            width: w,
            height: h,
            slot,
            cmds,
            thread: Some(thread),
            queue,
            stop,
            socket,
            gpu: ring,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// Sends a frame: `width` × `height` RGBA pixels (straight alpha), rows `stride`
    /// bytes apart. Only the newest frame counts; sending faster than Touchveil shows
    /// just drops frames.
    pub fn submit_rgba(&self, pixels: &[u8], stride: usize) -> Result<(), Error> {
        if self.gpu.is_some() {
            return Err(Error::Gpu(
                "a GPU surface takes GPU buffers (acquire_buffer, submit_buffer)".into(),
            ));
        }
        let row = self.width as usize * 4;
        let h = self.height as usize;
        if stride < row {
            return Err(Error::Frame(format!("stride {stride} < {row}")));
        }
        let need = stride * (h - 1) + row;
        if pixels.len() < need {
            return Err(Error::Frame(format!(
                "{} bytes, needs {need}",
                pixels.len()
            )));
        }
        {
            let mut s = self.slot.lock().unwrap();
            s.pixels.clear();
            s.pixels.reserve(row * h);
            for y in 0..h {
                s.pixels
                    .extend_from_slice(&pixels[y * stride..y * stride + row]);
            }
            s.fresh = true;
        }
        self.cmds.send(pw::Cmd::Frame).map_err(|_| Error::Closed)
    }

    /// GPU surface: the buffer to render the next frame into, `None` while all are busy
    /// (Touchveil still shows the others; skip this frame). Until it is submitted, this
    /// returns the same buffer again.
    pub fn acquire_buffer(&self) -> Result<Option<GpuBuffer>, Error> {
        let Some(ring) = &self.gpu else {
            return Err(Error::Gpu("not a GPU surface (Options::gpu)".into()));
        };
        let (tx, rx) = std::sync::mpsc::channel();
        self.cmds
            .send(pw::Cmd::Acquire(tx))
            .map_err(|_| Error::Closed)?;
        let Some(i) = rx
            .recv_timeout(Duration::from_secs(2))
            .map_err(|_| Error::Closed)?
        else {
            return Ok(None);
        };
        let bo = &ring[i];
        Ok(Some(GpuBuffer {
            id: i as u32,
            fd: std::os::fd::AsRawFd::as_raw_fd(&bo.fd),
            width: self.width,
            height: self.height,
            stride: bo.stride,
            offset: bo.offset,
            fourcc: gpu::FOURCC_ABGR8888,
            modifier: bo.modifier,
        }))
    }

    /// GPU surface: the frame in buffer `id` (from [`Surface::acquire_buffer`]) is
    /// rendered; send it. The GPU must be done with it.
    pub fn submit_buffer(&self, id: u32) -> Result<(), Error> {
        let Some(ring) = &self.gpu else {
            return Err(Error::Gpu("not a GPU surface (Options::gpu)".into()));
        };
        if id as usize >= ring.len() {
            return Err(Error::Gpu(format!("no buffer {id}")));
        }
        self.cmds
            .send(pw::Cmd::Submit(id as usize))
            .map_err(|_| Error::Closed)
    }

    /// The next event, if there is one (does not wait).
    pub fn poll_event(&self) -> Option<Event> {
        self.queue.pop()
    }

    /// The next event, waiting at most `timeout` (`None`: until there is one).
    pub fn wait_event(&self, timeout: Option<Duration>) -> Option<Event> {
        self.queue.wait(timeout)
    }

    /// The picture is shown fullscreen on the touchscreen now.
    pub fn is_shown(&self) -> bool {
        self.queue.shown.load(Ordering::Relaxed)
    }

    /// Touchveil is connected to the surface's touch socket now. It connects when it
    /// shows the picture (or to send a touch), so this is `false` while the picture
    /// waits in its list or in the box that asks to show it.
    pub fn is_connected(&self) -> bool {
        self.queue.connected.load(Ordering::Relaxed)
    }

    /// The touch protocol version Touchveil speaks on the current connection, once it
    /// said `hello` (2: touches, 3: also buttons). `None` when not connected.
    pub fn protocol_version(&self) -> Option<u32> {
        let v = self.queue.version.load(Ordering::Relaxed);
        (v > 0 && self.is_connected()).then_some(v)
    }

    /// Size of the picture on the touchscreen in pixels, once Touchveil said it.
    pub fn shown_size(&self) -> Option<(u32, u32)> {
        self.queue.size()
    }

    /// Puts button `id` (1 or more, chosen by you) over the picture, or changes it if it
    /// is there already. Its rectangle must lie on the picture and be at least a little
    /// large; at most 64 buttons. Touchveil gets the buttons whenever it shows the
    /// picture, so they can be set at any time.
    pub fn set_button(&self, id: u32, button: &Button) -> Result<(), Error> {
        if id == 0 {
            return Err(Error::Button("id 0 is not a button".into()));
        }
        let [x, y, w, h] = button.rect;
        let inside = |v: f32| (0.0..=1.0).contains(&v);
        let valid =
            inside(x) && inside(y) && w >= 0.01 && h >= 0.01 && x + w <= 1.0001 && y + h <= 1.0001;
        if !valid {
            return Err(Error::Button(format!(
                "{id}: x, y, width, height = {x}, {y}, {w}, {h} must lie on the picture (0 to 1)"
            )));
        }
        if !self.queue.set_button(id, button.clone()) {
            return Err(Error::Button(format!(
                "at most {} buttons",
                touch::MAX_BUTTONS
            )));
        }
        Ok(())
    }

    /// Switches toggle button `id` on or off (Touchveil shows it at once).
    pub fn set_button_on(&self, id: u32, on: bool) -> Result<(), Error> {
        if self.queue.set_button_on(id, on) {
            Ok(())
        } else {
            Err(Error::Button(format!("no button {id}")))
        }
    }

    /// Takes button `id` away.
    pub fn remove_button(&self, id: u32) -> Result<(), Error> {
        if self.queue.remove_button(id) {
            Ok(())
        } else {
            Err(Error::Button(format!("no button {id}")))
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = self.cmds.send(pw::Cmd::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        let _ = std::fs::remove_file(&self.socket);
    }
}
