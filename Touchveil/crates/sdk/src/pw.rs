//! The picture side: a PipeWire video source (`Video/Source`, RGBA, the program's size)
//! with the stream properties that make it a touch app. Runs PipeWire's loop in a thread
//! of its own; the program's frames reach it through a shared slot.
//!
//! The stream drives itself (`DRIVER`): every submitted frame triggers one `process`,
//! which copies the newest frame into a buffer. When a consumer (Touchveil) starts
//! streaming, the last frame is sent again, so a picture that rarely changes still shows.
//!
//! A GPU surface (`setup.gpu`) offers its ring of DMA-BUFs first and shared
//! memory second, and allocates the buffers itself (`ALLOC_BUFFERS`): as DMA-BUF the
//! consumer gets the ring's buffers themselves (the program renders into the one
//! PipeWire gives it, see [`GpuState`]); as shared memory the PipeWire thread copies
//! the submitted ring buffer into a memory file (a tiled one is read by the GPU).

use crate::gpu::{self, Bo};
use crate::readback::Reader;
use pipewire as pw;
use pw::spa;
use std::cell::RefCell;
use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::rc::Rc;
use std::sync::{Arc, Mutex, Once};

/// What the program sends; the PipeWire thread copies `pixels` (tightly packed RGBA).
#[derive(Default)]
pub struct Slot {
    pub pixels: Vec<u8>,
    /// A frame came that was not sent yet.
    pub fresh: bool,
}

/// Messages to the PipeWire thread.
pub enum Cmd {
    /// A new frame is in the slot.
    Frame,
    /// GPU surface: hand the program a ring buffer to render into (its index), or
    /// `None` when all are busy.
    Acquire(std::sync::mpsc::Sender<Option<usize>>),
    /// GPU surface: the program finished rendering into this ring buffer.
    Submit(usize),
    Quit,
}

pub struct Setup {
    pub title: String,
    pub app_name: String,
    pub width: u32,
    pub height: u32,
    /// `touchveil.input`, without `unix:`.
    pub socket: String,
    pub ask: bool,
    /// GPU surface: its ring of buffers.
    pub gpu: Option<Arc<Vec<Bo>>>,
}

fn init() {
    static INIT: Once = Once::new();
    INIT.call_once(pw::init);
}

/// Starts the thread. Returns once the stream is connected (or why it is not).
pub fn spawn(
    setup: Setup,
    slot: Arc<Mutex<Slot>>,
) -> Result<(pw::channel::Sender<Cmd>, std::thread::JoinHandle<()>), String> {
    init();
    let (tx, rx) = pw::channel::channel::<Cmd>();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let handle = std::thread::Builder::new()
        .name("touchveil-pipewire".into())
        .spawn(move || {
            if let Err(e) = run(setup, slot, rx, &ready_tx) {
                let _ = ready_tx.send(Err(e));
            }
        })
        .map_err(|e| e.to_string())?;
    match ready_rx.recv() {
        Ok(Ok(())) => Ok((tx, handle)),
        Ok(Err(e)) => {
            let _ = handle.join();
            Err(e)
        }
        Err(_) => Err("the PipeWire thread ended".into()),
    }
}

fn run(
    setup: Setup,
    slot: Arc<Mutex<Slot>>,
    rx: pw::channel::Receiver<Cmd>,
    ready: &std::sync::mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
    let err = |e: pw::Error| format!("PipeWire: {e}");
    let main = pw::main_loop::MainLoopRc::new(None).map_err(err)?;
    let context = pw::context::ContextRc::new(&main, None).map_err(err)?;
    let core = context
        .connect_rc(None)
        .map_err(|_| "PipeWire is not running.".to_string())?;
    let node_name = format!(
        "touchveil-app-{}",
        setup
            .title
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            })
            .collect::<String>()
    );
    let mut props = pw::properties::properties! {
        *pw::keys::MEDIA_CLASS => "Video/Source",
        *pw::keys::MEDIA_TYPE => "Video",
        *pw::keys::MEDIA_CATEGORY => "Source",
        *pw::keys::MEDIA_ROLE => "Game",
        *pw::keys::NODE_NAME => node_name.as_str(),
        *pw::keys::NODE_DESCRIPTION => setup.title.as_str(),
        *pw::keys::APP_NAME => setup.app_name.as_str(),
        "touchveil.mode" => "app",
        "touchveil.input" => format!("unix:{}", setup.socket),
        "touchveil.input.version" => "3",
    };
    if setup.ask {
        props.insert("touchveil.show", "ask");
    }
    let stream = pw::stream::StreamRc::new(core.clone(), &node_name, props).map_err(err)?;
    let (w, h) = (setup.width, setup.height);
    if let Some(ring) = setup.gpu {
        return run_gpu(main, stream, ring, (w, h), rx, ready);
    }
    let stride = w as usize * 4;

    let listener = stream
        .add_local_listener_with_user_data(slot.clone())
        .state_changed(|stream, _, _, new| {
            // A consumer started: send the last frame again.
            if matches!(new, pw::stream::StreamState::Streaming) {
                let _ = stream.trigger_process();
            }
        })
        .param_changed(move |stream, _, id, param| {
            if param.is_none() || id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            let bytes = buffers_param(stride as u32, h);
            if let Some(pod) = spa::pod::Pod::from_bytes(&bytes) {
                let _ = stream.update_params(&mut [pod]);
            }
        })
        .process(move |stream, slot| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let datas = buffer.datas_mut();
            let Some(d) = datas.first_mut() else {
                return;
            };
            let mut s = slot.lock().unwrap();
            let size = stride * h as usize;
            let written = match d.data() {
                Some(out) if s.pixels.len() == size && out.len() >= size => {
                    out[..size].copy_from_slice(&s.pixels);
                    size
                }
                _ => 0,
            };
            s.fresh = false;
            drop(s);
            let chunk = d.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = stride as i32;
            *chunk.size_mut() = written as u32;
        })
        .register()
        .map_err(err)?;

    let values = format_param(w, h);
    let mut params = [spa::pod::Pod::from_bytes(&values).ok_or("format")?];
    stream
        .connect(
            spa::utils::Direction::Output,
            None,
            pw::stream::StreamFlags::DRIVER | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .map_err(err)?;

    let _cmds = rx.attach(main.loop_(), {
        let main = main.clone();
        let stream = stream.clone();
        move |cmd| match cmd {
            Cmd::Frame => {
                if matches!(stream.state(), pw::stream::StreamState::Streaming) {
                    let _ = stream.trigger_process();
                }
            }
            Cmd::Acquire(reply) => {
                let _ = reply.send(None);
            }
            Cmd::Submit(_) => {}
            Cmd::Quit => main.quit(),
        }
    });
    let _ = ready.send(Ok(()));
    main.run();
    drop(listener);
    let _ = stream.disconnect();
    Ok(())
}

/// A shared-memory buffer the GPU surface made for PipeWire.
struct MemBuf {
    _fd: OwnedFd,
    ptr: *mut libc::c_void,
    len: usize,
}

impl Drop for MemBuf {
    fn drop(&mut self) {
        unsafe { libc::munmap(self.ptr, self.len) };
    }
}

/// Which ring buffers are where, on the PipeWire thread of a GPU surface.
///
/// As DMA-BUF, PipeWire buffer `i` is ring buffer `i`: the program gets a ring buffer
/// by dequeuing its PipeWire buffer (so never one the consumer still reads) and
/// submitting queues it. As shared memory (or with no consumer), the program gets the
/// ring buffers in turn, and `process` copies the submitted one into a memory buffer.
struct GpuState {
    ring: Arc<Vec<Bo>>,
    width: u32,
    height: u32,
    /// The negotiated format is DMA-BUF.
    dma: bool,
    /// DMA-BUF: the PipeWire buffer of each ring buffer.
    attached: HashMap<usize, *mut pw::sys::pw_buffer>,
    /// Shared memory: the buffers made for PipeWire, by their `pw_buffer`.
    mem: HashMap<usize, MemBuf>,
    /// The ring buffer the program renders into, and its dequeued PipeWire buffer.
    held: Option<(usize, Option<*mut pw::sys::pw_buffer>)>,
    /// Shared memory: the ring buffer to copy in the next `process`.
    pending: Option<usize>,
    /// Shared memory: the last one sent, sent again when a consumer starts.
    last: Option<usize>,
    /// Shared memory: the next ring buffer to hand out.
    next: usize,
    /// Shared memory, linear buffers: mapped when they are first copied.
    maps: Vec<Option<gpu::Map>>,
    /// Shared memory, tiled buffers: opened for the first one. The error was reported.
    reader: Option<Result<Reader, ()>>,
}

/// Bytes from one row to the next in shared memory: as in a linear ring buffer; tiled ones
/// are read tightly packed.
fn mem_stride(bo: &Bo, width: u32) -> u32 {
    if bo.modifier == gpu::MOD_LINEAR {
        bo.stride
    } else {
        width * 4
    }
}

impl GpuState {
    fn acquire(&mut self, stream: &pw::stream::Stream) -> Option<usize> {
        if let Some((i, _)) = self.held {
            return Some(i);
        }
        if self.dma && !self.attached.is_empty() {
            let b = unsafe { stream.dequeue_raw_buffer() };
            if b.is_null() {
                return None;
            }
            let i = unsafe { (*b).user_data as usize };
            if !self.attached.contains_key(&i) {
                unsafe { stream.queue_raw_buffer(b) };
                return None;
            }
            self.held = Some((i, Some(b)));
            return Some(i);
        }
        let n = self.ring.len();
        let i = (0..n)
            .map(|k| (self.next + k) % n)
            .find(|&i| Some(i) != self.pending)?;
        self.next = (i + 1) % n;
        self.held = Some((i, None));
        Some(i)
    }

    /// Returns whether to run `process` (after the state is no longer borrowed, as
    /// PipeWire may call `process` right away).
    fn submit(&mut self, stream: &pw::stream::Stream, i: usize) -> bool {
        let Some((held, b)) = self.held else {
            return false;
        };
        if held != i {
            return false;
        }
        self.held = None;
        match b {
            Some(b) if self.attached.get(&i) == Some(&b) => unsafe {
                let bo = &self.ring[i];
                let d = &mut *(*(*b).buffer).datas;
                let chunk = &mut *d.chunk;
                chunk.offset = bo.offset;
                chunk.stride = bo.stride as i32;
                chunk.size = bo.stride * self.height;
                chunk.flags = 0;
                stream.queue_raw_buffer(b);
            },
            // Its PipeWire buffer went away meanwhile: the frame is dropped.
            Some(_) => {}
            None if !self.dma => {
                self.pending = Some(i);
                self.last = Some(i);
            }
            None => {}
        }
        matches!(stream.state(), pw::stream::StreamState::Streaming)
    }

    /// Shared memory: copies the pending ring buffer into a PipeWire buffer.
    fn process(&mut self, stream: &pw::stream::Stream) {
        if self.dma {
            return;
        }
        let Some(i) = self.pending.take() else {
            return;
        };
        let b = unsafe { stream.dequeue_raw_buffer() };
        if b.is_null() {
            return;
        }
        let stride = mem_stride(&self.ring[i], self.width);
        let len = stride as usize * self.height as usize;
        let out = match self.mem.get(&(b as usize)) {
            Some(mem) if mem.len >= len => {
                Some(unsafe { std::slice::from_raw_parts_mut(mem.ptr.cast::<u8>(), len) })
            }
            _ => None,
        };
        let copied = out.is_some_and(|out| self.copy(i, out));
        let written = if copied { len } else { 0 };
        unsafe {
            let d = &mut *(*(*b).buffer).datas;
            let chunk = &mut *d.chunk;
            chunk.offset = 0;
            chunk.stride = stride as i32;
            chunk.size = written as u32;
            chunk.flags = 0;
            stream.queue_raw_buffer(b);
        }
    }

    /// Copies ring buffer `i` into `out`, rows [`mem_stride`] apart.
    fn copy(&mut self, i: usize, out: &mut [u8]) -> bool {
        let bo = &self.ring[i];
        if bo.modifier != gpu::MOD_LINEAR {
            let reader = self.reader.get_or_insert_with(|| {
                Reader::open(self.ring.len())
                    .map_err(|e| eprintln!("touchveil: cannot read this GPU's buffers: {e}"))
            });
            let Ok(r) = reader else {
                return false;
            };
            if let Err(e) = r.read(i, bo, (self.width, self.height), out) {
                eprintln!("touchveil: cannot read this GPU's buffers: {e}");
                self.reader = Some(Err(()));
                return false;
            }
            return true;
        }
        if self.maps[i].is_none() {
            match gpu::Map::new(bo) {
                Ok(m) => self.maps[i] = Some(m),
                Err(e) => eprintln!("touchveil: {e}"),
            }
        }
        let Some(map) = &self.maps[i] else {
            return false;
        };
        let start = bo.offset as usize;
        map.read(|src| match src.get(start..start + out.len()) {
            Some(src) => {
                out.copy_from_slice(src);
                true
            }
            None => false,
        })
    }

    /// PipeWire made a buffer: give it a ring buffer (DMA-BUF) or memory.
    fn add_buffer(&mut self, b: *mut pw::sys::pw_buffer) {
        unsafe {
            let buf = &mut *(*b).buffer;
            if buf.n_datas < 1 {
                return;
            }
            let d = &mut *buf.datas;
            if self.dma {
                let Some(i) = (0..self.ring.len()).find(|i| !self.attached.contains_key(i)) else {
                    return;
                };
                let bo = &self.ring[i];
                d.type_ = spa::sys::SPA_DATA_DmaBuf;
                d.flags = spa::sys::SPA_DATA_FLAG_READABLE;
                d.fd = bo.fd.as_raw_fd() as i64;
                d.mapoffset = 0;
                d.maxsize = bo.size as u32;
                d.data = std::ptr::null_mut();
                (*b).user_data = i as *mut libc::c_void;
                self.attached.insert(i, b);
            } else {
                let stride = mem_stride(&self.ring[0], self.width);
                let len = stride as usize * self.height as usize;
                let Ok(mem) = mem_buffer(len) else {
                    return;
                };
                d.type_ = spa::sys::SPA_DATA_MemFd;
                d.flags = spa::sys::SPA_DATA_FLAG_READABLE | spa::sys::SPA_DATA_FLAG_MAPPABLE;
                d.fd = mem._fd.as_raw_fd() as i64;
                d.mapoffset = 0;
                d.maxsize = len as u32;
                d.data = mem.ptr;
                self.mem.insert(b as usize, mem);
            }
        }
    }

    fn remove_buffer(&mut self, b: *mut pw::sys::pw_buffer) {
        self.attached.retain(|_, a| *a != b);
        self.mem.remove(&(b as usize));
        if let Some((i, Some(h))) = self.held {
            if h == b {
                self.held = Some((i, None));
            }
        }
    }
}

/// A memory file of `len` bytes, mapped.
fn mem_buffer(len: usize) -> Result<MemBuf, String> {
    let fd = unsafe { libc::memfd_create(c"touchveil-frame".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    if unsafe { libc::ftruncate(fd.as_raw_fd(), len as libc::off_t) } != 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let ptr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            fd.as_raw_fd(),
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(MemBuf { _fd: fd, ptr, len })
}

fn run_gpu(
    main: pw::main_loop::MainLoopRc,
    stream: pw::stream::StreamRc,
    ring: Arc<Vec<Bo>>,
    (w, h): (u32, u32),
    rx: pw::channel::Receiver<Cmd>,
    ready: &std::sync::mpsc::Sender<Result<(), String>>,
) -> Result<(), String> {
    let err = |e: pw::Error| format!("PipeWire: {e}");
    let bo = &ring[0];
    let (stride, size, modifier) = (bo.stride, bo.size, bo.modifier);
    let mem_stride = mem_stride(bo, w);
    let state = Rc::new(RefCell::new(GpuState {
        maps: (0..ring.len()).map(|_| None).collect(),
        reader: None,
        ring: ring.clone(),
        width: w,
        height: h,
        dma: false,
        attached: HashMap::new(),
        mem: HashMap::new(),
        held: None,
        pending: None,
        last: None,
        next: 0,
    }));
    let listener = stream
        .add_local_listener_with_user_data(state.clone())
        .state_changed(|stream, state, _, new| {
            // A consumer started: send the last frame again (shared memory; as DMA-BUF
            // the buffers are new, the program's next frame comes soon).
            if matches!(new, pw::stream::StreamState::Streaming) {
                let mut s = state.borrow_mut();
                if !s.dma && s.pending.is_none() && s.held.map(|h| h.0) != s.last {
                    s.pending = s.last;
                }
                drop(s);
                let _ = stream.trigger_process();
            }
        })
        .param_changed(move |stream, state, id, param| {
            let Some(param) = param else {
                return;
            };
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            let mut info = spa::param::video::VideoInfoRaw::new();
            if info.parse(param).is_err() {
                return;
            }
            let flags = info.flags().bits();
            if flags & FLAG_MODIFIER_FIXATION != 0 {
                // The modifier is still a choice: there is only one.
                let values = gpu_format_params(w, h, modifier);
                let mut params: Vec<&spa::pod::Pod> = values
                    .iter()
                    .filter_map(|v| spa::pod::Pod::from_bytes(v))
                    .collect();
                let _ = stream.update_params(&mut params);
                return;
            }
            let dma = flags & FLAG_MODIFIER != 0;
            state.borrow_mut().dma = dma;
            let bytes = if dma {
                buffers_param_typed(
                    ring_len(&state.borrow().ring),
                    stride,
                    size as u32,
                    spa::sys::SPA_DATA_DmaBuf,
                )
            } else {
                buffers_param_typed(4, mem_stride, mem_stride * h, spa::sys::SPA_DATA_MemFd)
            };
            if let Some(pod) = spa::pod::Pod::from_bytes(&bytes) {
                let _ = stream.update_params(&mut [pod]);
            }
        })
        .add_buffer(|_, state, b| state.borrow_mut().add_buffer(b))
        .remove_buffer(|_, state, b| state.borrow_mut().remove_buffer(b))
        .process(|stream, state| state.borrow_mut().process(stream))
        .register()
        .map_err(err)?;

    let values = gpu_format_params(w, h, modifier);
    let mut params: Vec<&spa::pod::Pod> = values
        .iter()
        .filter_map(|v| spa::pod::Pod::from_bytes(v))
        .collect();
    stream
        .connect(
            spa::utils::Direction::Output,
            None,
            pw::stream::StreamFlags::DRIVER | pw::stream::StreamFlags::ALLOC_BUFFERS,
            &mut params,
        )
        .map_err(err)?;

    let _cmds = rx.attach(main.loop_(), {
        let main = main.clone();
        let stream = stream.clone();
        move |cmd| match cmd {
            Cmd::Frame => {}
            Cmd::Acquire(reply) => {
                let _ = reply.send(state.borrow_mut().acquire(&stream));
            }
            Cmd::Submit(i) => {
                let run = state.borrow_mut().submit(&stream, i);
                if run {
                    let _ = stream.trigger_process();
                }
            }
            Cmd::Quit => main.quit(),
        }
    });
    let _ = ready.send(Ok(()));
    main.run();
    drop(listener);
    let _ = stream.disconnect();
    Ok(())
}

fn ring_len(ring: &[Bo]) -> u32 {
    ring.len() as u32
}

/// `SPA_VIDEO_FLAG_MODIFIER`: the format has a modifier (DMA-BUF).
const FLAG_MODIFIER: u32 = 1 << 2;
/// `SPA_VIDEO_FLAG_MODIFIER_FIXATION_REQUIRED`: the modifier is still a choice.
const FLAG_MODIFIER_FIXATION: u32 = 1 << 3;

/// A GPU surface's formats: RGBA as DMA-BUF with the ring's modifier, then RGBA in
/// memory.
fn gpu_format_params(width: u32, height: u32, modifier: u64) -> Vec<Vec<u8>> {
    use spa::param::format::FormatProperties as P;
    use spa::pod::{Object, Property, PropertyFlags, Value};
    let memory = format_object(width, height);
    let mut dma = format_object(width, height);
    dma.properties.push(Property {
        key: P::VideoModifier.as_raw(),
        flags: PropertyFlags::MANDATORY,
        value: Value::Long(modifier as i64),
    });
    [dma, memory]
        .into_iter()
        .map(|o: Object| serialize(o))
        .collect()
}

/// The one format offered: RGBA in the program's size, any frame rate.
fn format_param(width: u32, height: u32) -> Vec<u8> {
    serialize(format_object(width, height))
}

fn format_object(width: u32, height: u32) -> spa::pod::Object {
    use spa::param::format::{FormatProperties as P, MediaSubtype, MediaType};
    use spa::pod::{Object, Property, PropertyFlags, Value};
    use spa::utils::{Fraction, Id, Rectangle, SpaTypes};
    let prop = |key: P, value: Value| Property {
        key: key.as_raw(),
        flags: PropertyFlags::empty(),
        value,
    };
    Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: vec![
            prop(P::MediaType, Value::Id(Id(MediaType::Video.as_raw()))),
            prop(P::MediaSubtype, Value::Id(Id(MediaSubtype::Raw.as_raw()))),
            prop(
                P::VideoFormat,
                Value::Id(Id(spa::param::video::VideoFormat::RGBA.as_raw())),
            ),
            prop(P::VideoSize, Value::Rectangle(Rectangle { width, height })),
            prop(
                P::VideoFramerate,
                Value::Fraction(Fraction { num: 0, denom: 1 }),
            ),
        ],
    }
}

/// Buffers of one plane in shared memory (PipeWire allocates them).
fn buffers_param(stride: u32, height: u32) -> Vec<u8> {
    use spa::pod::{ChoiceValue, Object, Property, PropertyFlags, Value};
    use spa::utils::{Choice, ChoiceEnum, ChoiceFlags, SpaTypes};
    let int = |key: u32, v: i32| Property {
        key,
        flags: PropertyFlags::empty(),
        value: Value::Int(v),
    };
    let obj = Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: spa::param::ParamType::Buffers.as_raw(),
        properties: vec![
            Property {
                key: spa::sys::SPA_PARAM_BUFFERS_buffers,
                flags: PropertyFlags::empty(),
                value: Value::Choice(ChoiceValue::Int(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Range {
                        default: 4,
                        min: 2,
                        max: 8,
                    },
                ))),
            },
            int(spa::sys::SPA_PARAM_BUFFERS_blocks, 1),
            int(spa::sys::SPA_PARAM_BUFFERS_size, (stride * height) as i32),
            int(spa::sys::SPA_PARAM_BUFFERS_stride, stride as i32),
        ],
    };
    serialize(obj)
}

/// Buffers of one plane of data type `data_type` (`SPA_DATA_*`) that the stream makes
/// itself: at most `count` (a GPU surface has as many DMA-BUFs as ring buffers).
fn buffers_param_typed(count: u32, stride: u32, size: u32, data_type: u32) -> Vec<u8> {
    use spa::pod::{ChoiceValue, Object, Property, PropertyFlags, Value};
    use spa::utils::{Choice, ChoiceEnum, ChoiceFlags, SpaTypes};
    let int = |key: u32, v: i32| Property {
        key,
        flags: PropertyFlags::empty(),
        value: Value::Int(v),
    };
    let count = count as i32;
    let obj = Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: spa::param::ParamType::Buffers.as_raw(),
        properties: vec![
            Property {
                key: spa::sys::SPA_PARAM_BUFFERS_buffers,
                flags: PropertyFlags::empty(),
                value: Value::Choice(ChoiceValue::Int(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Range {
                        default: count,
                        min: 2.min(count),
                        max: count,
                    },
                ))),
            },
            int(spa::sys::SPA_PARAM_BUFFERS_blocks, 1),
            int(spa::sys::SPA_PARAM_BUFFERS_size, size as i32),
            int(spa::sys::SPA_PARAM_BUFFERS_stride, stride as i32),
            Property {
                key: spa::sys::SPA_PARAM_BUFFERS_dataType,
                flags: PropertyFlags::empty(),
                value: Value::Choice(ChoiceValue::Int(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Flags {
                        default: 1 << data_type,
                        flags: vec![1 << data_type],
                    },
                ))),
            },
        ],
    };
    serialize(obj)
}

fn serialize(obj: spa::pod::Object) -> Vec<u8> {
    spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(obj),
    )
    .map(|(c, _)| c.into_inner())
    .unwrap_or_default()
}
