//! The PipeWire side of the streams: one connection while streams are wanted.

use super::convert::{self, Pix, Plane};
use super::gpu::{DmaPlane, Gpu};
use super::{Shared, Source};
use crate::app::Msg;
use crate::mirror::Frame;
use layer_shika::calloop::channel::Sender;
use pipewire as pw;
use pw::spa;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Wait this long before connecting to PipeWire again after it failed or went away.
const RETRY: Duration = Duration::from_secs(2);

/// Largest frame of the live view (both sides).
const LIVE_MAX: u32 = 4096;

pub(super) fn run(shared: &Arc<Shared>, tx: &Sender<Msg>) {
    pw::init();
    let gpu = Rc::new(GpuSlot::default());
    loop {
        {
            let mut w = shared.want.lock().unwrap();
            while !w.on {
                w = shared.wake.wait(w).unwrap();
            }
        }
        if let Err(e) = session(shared, tx, &gpu) {
            if tx.send(Msg::Streams(Err(e))).is_err() {
                return;
            }
            // Retry later, or at once when something else is wanted.
            let w = shared.want.lock().unwrap();
            let before = w.clone();
            let _ = shared.wake.wait_timeout_while(w, RETRY, |w| *w == before);
        }
        shared.thumbs.lock().unwrap().clear();
        shared.live.lock().unwrap().take();
    }
}

/// The thread's GPU context for DMA-BUF frames, opened the first time it is wanted.
#[derive(Default)]
struct GpuSlot(RefCell<Option<Option<Rc<RefCell<Gpu>>>>>);

impl GpuSlot {
    /// The context, or `None` if it cannot be opened (tried once, then remembered).
    fn get(&self) -> Option<Rc<RefCell<Gpu>>> {
        self.0
            .borrow_mut()
            .get_or_insert_with(|| match Gpu::open() {
                Ok(g) => {
                    eprintln!("Streams: DMA-BUF import on the GPU ({}).", g.describe());
                    Some(Rc::new(RefCell::new(g)))
                }
                Err(e) => {
                    eprintln!("Streams: DMA-BUF not available ({e}), using shared memory.");
                    None
                }
            })
            .clone()
    }
}

/// The negotiated format of a stream.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fmt {
    pix: Pix,
    width: u32,
    height: u32,
    /// DMA-BUF with this modifier; `None` for buffers in memory.
    modifier: Option<u64>,
}

/// What a Format param says.
#[derive(Debug, PartialEq)]
enum Parsed {
    Ok(Fmt),
    /// DMA-BUF whose modifier the sender has not picked yet; another Format follows.
    Wait,
    Unsupported,
}

/// How a connected stream is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Role {
    max: (u32, u32),
    every: Duration,
    live: bool,
}

/// A connection to one stream.
struct Conn {
    stream: pw::stream::StreamRc,
    _listener: pw::stream::StreamListener<Data>,
    role: Rc<Cell<Role>>,
    /// DMA-BUF was offered.
    dmabuf: bool,
}

impl Drop for Conn {
    fn drop(&mut self) {
        let _ = self.stream.disconnect();
    }
}

/// State of a stream's callbacks.
struct Data {
    id: u32,
    format: Option<Fmt>,
    /// Imports DMA-BUF frames; `None` once the stream fell back to shared memory.
    gpu: Option<Rc<RefCell<Gpu>>>,
    role: Rc<Cell<Role>>,
    last: Option<Instant>,
    shared: Arc<Shared>,
    tx: Sender<Msg>,
    /// An error was reported and not followed by a frame yet.
    failed: bool,
}

struct State {
    sources: BTreeMap<u32, Source>,
    /// Bound video nodes: the registry only carries some of their properties, their info
    /// has all of them (e.g. `touchveil.input`).
    nodes: HashMap<u32, (pw::node::Node, pw::node::NodeListener)>,
    conns: HashMap<u32, Conn>,
    /// The first sync with PipeWire is done: lists are complete from now on.
    synced: bool,
}

/// One connection to PipeWire, until nothing is wanted (`Ok`) or it fails.
fn session(shared: &Arc<Shared>, tx: &Sender<Msg>, gpu: &Rc<GpuSlot>) -> Result<(), String> {
    let main = pw::main_loop::MainLoopRc::new(None).map_err(|e| format!("PipeWire: {e}"))?;
    let context = pw::context::ContextRc::new(&main, None).map_err(|e| format!("PipeWire: {e}"))?;
    let core = context
        .connect_rc(None)
        .map_err(|_| "PipeWire is not running.".to_string())?;
    let registry = core
        .get_registry_rc()
        .map_err(|e| format!("PipeWire: {e}"))?;
    let state = Rc::new(RefCell::new(State {
        sources: BTreeMap::new(),
        nodes: HashMap::new(),
        conns: HashMap::new(),
        synced: false,
    }));
    let failure: Rc<RefCell<Option<String>>> = Rc::default();

    let send_list = {
        let state = state.clone();
        let tx = tx.clone();
        move || {
            let s = state.borrow();
            if s.synced {
                let list: Vec<Source> = s.sources.values().cloned().collect();
                let _ = tx.send(Msg::Streams(Ok(list)));
            }
        }
    };
    let send_list = Rc::new(send_list);

    let _reg_listener = registry
        .add_listener_local()
        .global({
            let state = state.clone();
            let send_list = send_list.clone();
            let registry = registry.downgrade();
            move |g| {
                if g.type_ != pw::types::ObjectType::Node {
                    return;
                }
                let Some(src) = g.props.and_then(|p| Source::from_props(g.id, |k| p.get(k))) else {
                    return;
                };
                state.borrow_mut().sources.insert(g.id, src);
                send_list();
                // The full properties come with the node's info.
                let Some(registry) = registry.upgrade() else {
                    return;
                };
                let Ok(node) = registry.bind::<pw::node::Node, _>(g) else {
                    return;
                };
                let id = g.id;
                let listener = node
                    .add_listener_local()
                    .info({
                        let state = state.clone();
                        let send_list = send_list.clone();
                        move |info| {
                            let Some(p) = info.props() else {
                                return;
                            };
                            let Some(src) = Source::from_props(id, |k| p.get(k)) else {
                                return;
                            };
                            let changed = {
                                let mut s = state.borrow_mut();
                                let old = s.sources.get(&id);
                                let changed = old.is_some() && old != Some(&src);
                                if changed {
                                    s.sources.insert(id, src);
                                }
                                changed
                            };
                            if changed {
                                send_list();
                            }
                        }
                    })
                    .register();
                state.borrow_mut().nodes.insert(id, (node, listener));
            }
        })
        .global_remove({
            let state = state.clone();
            let send_list = send_list.clone();
            move |id| {
                let removed = {
                    let mut s = state.borrow_mut();
                    s.conns.remove(&id);
                    s.nodes.remove(&id);
                    s.sources.remove(&id).is_some()
                };
                if removed {
                    send_list();
                }
            }
        })
        .register();

    // Wait for the first full list before reporting it (one message instead of many).
    let pending = core.sync(0).map_err(|e| format!("PipeWire: {e}"))?;
    let reconcile: Rc<dyn Fn()> = {
        let state = state.clone();
        let shared = shared.clone();
        let tx = tx.clone();
        let core = core.clone();
        let main = main.downgrade();
        let gpu = gpu.clone();
        Rc::new(move || {
            let want = shared.want.lock().unwrap().clone();
            if !want.on {
                if let Some(m) = main.upgrade() {
                    m.quit();
                }
                return;
            }
            let mut s = state.borrow_mut();
            let mut roles: HashMap<u32, Role> = HashMap::new();
            for &id in &want.thumbs {
                roles.insert(
                    id,
                    Role {
                        max: want.thumb_size,
                        every: want.thumb_every,
                        live: false,
                    },
                );
            }
            if let Some(id) = want.live {
                roles.insert(
                    id,
                    Role {
                        max: (LIVE_MAX, LIVE_MAX),
                        every: want.live_every,
                        live: true,
                    },
                );
            }
            let gpu = want.dmabuf.then(|| gpu.get()).flatten();
            // Reconnect when `dmabuf` was switched.
            s.conns
                .retain(|id, c| roles.contains_key(id) && c.dmabuf == gpu.is_some());
            for (id, role) in roles {
                if let Some(c) = s.conns.get(&id) {
                    c.role.set(role);
                    continue;
                }
                if !s.sources.contains_key(&id) {
                    continue;
                }
                match connect(&core, id, role, &shared, &tx, gpu.clone()) {
                    Ok(c) => {
                        s.conns.insert(id, c);
                    }
                    Err(e) => {
                        let _ = tx.send(Msg::StreamError(id, e));
                    }
                }
            }
        })
    };

    let _core_listener = core
        .add_listener_local()
        .done({
            let state = state.clone();
            let send_list = send_list.clone();
            let reconcile = reconcile.clone();
            move |id, seq| {
                if id == pw::core::PW_ID_CORE && seq == pending && !state.borrow().synced {
                    state.borrow_mut().synced = true;
                    send_list();
                    reconcile();
                }
            }
        })
        .error({
            let main = main.downgrade();
            let failure = failure.clone();
            move |id, _seq, res, message| {
                // Errors of single streams arrive in their state; only the core's end the
                // session (PipeWire stopped or restarted).
                if id == pw::core::PW_ID_CORE {
                    *failure.borrow_mut() = Some(format!("PipeWire: {message} ({res})"));
                    if let Some(m) = main.upgrade() {
                        m.quit();
                    }
                }
            }
        })
        .register();

    let (poke_tx, poke_rx) = pw::channel::channel::<()>();
    // Before the first sync this only connects streams already listed (or ends the
    // session); the sync connects the rest.
    let _poke = poke_rx.attach(main.loop_(), {
        let reconcile = reconcile.clone();
        move |()| reconcile()
    });
    *shared.poke.lock().unwrap() = Some(poke_tx);
    // Something may have changed between reading `want` in the worker and now.
    shared.poke();
    main.run();
    *shared.poke.lock().unwrap() = None;
    state.borrow_mut().conns.clear();
    state.borrow_mut().nodes.clear();
    let failed = failure.borrow_mut().take();
    match failed {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Connects to stream `id` and offers every format `convert` understands, and with a
/// GPU context the DMA-BUF formats it can import.
fn connect(
    core: &pw::core::CoreRc,
    id: u32,
    role: Role,
    shared: &Arc<Shared>,
    tx: &Sender<Msg>,
    gpu: Option<Rc<RefCell<Gpu>>>,
) -> Result<Conn, String> {
    let props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Video",
        *pw::keys::MEDIA_CATEGORY => "Capture",
        *pw::keys::MEDIA_ROLE => "Screen",
        *pw::keys::APP_NAME => "Touchveil",
        *pw::keys::NODE_NAME => "touchveil-stream",
        // Never move to another stream when this one goes away.
        "node.dont-reconnect" => "true",
    };
    let stream = pw::stream::StreamRc::new(core.clone(), "touchveil-stream", props)
        .map_err(|e| format!("stream: {e}"))?;
    let role = Rc::new(Cell::new(role));
    let dmabuf = gpu.is_some();
    let values = match &gpu {
        Some(g) => format_params(Some(&g.borrow())),
        None => format_params(None),
    };
    let data = Data {
        id,
        format: None,
        gpu,
        role: role.clone(),
        last: None,
        shared: shared.clone(),
        tx: tx.clone(),
        failed: false,
    };
    let listener = stream
        .add_local_listener_with_user_data(data)
        .state_changed(|_, d, _, new| {
            if let pw::stream::StreamState::Error(e) = new {
                d.failed = true;
                let _ = d.tx.send(Msg::StreamError(d.id, e));
            }
        })
        .param_changed(|stream, d, id, param| {
            let Some(param) = param else {
                return;
            };
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            d.format = None;
            match parse_format(param) {
                Parsed::Ok(f) => {
                    d.format = Some(f);
                    if f.modifier.is_some() {
                        // Ask for the buffers as DMA-BUF (not mapped memory).
                        let bytes = buffers_param(1 << spa::buffer::DataType::DmaBuf.as_raw());
                        if let Some(pod) = spa::pod::Pod::from_bytes(&bytes) {
                            let _ = stream.update_params(&mut [pod]);
                        }
                    }
                }
                Parsed::Wait => {}
                Parsed::Unsupported => {
                    d.failed = true;
                    let _ =
                        d.tx.send(Msg::StreamError(d.id, "Unsupported video format.".into()));
                }
            }
        })
        .process(|stream, d| {
            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };
            let Some(fmt) = d.format else {
                return;
            };
            let role = d.role.get();
            let now = Instant::now();
            if d.last.is_some_and(|t| now.duration_since(t) < role.every) {
                return;
            }
            // The event loop has not taken the last frame yet: skip this one.
            let busy = if role.live {
                d.shared.live.lock().unwrap().is_some()
            } else {
                d.shared.thumbs.lock().unwrap().contains_key(&d.id)
            };
            if busy {
                return;
            }
            let frame = match (fmt.modifier, &d.gpu) {
                (Some(modifier), Some(gpu)) => dma_frame_of(
                    buffer.datas_mut(),
                    fmt,
                    modifier,
                    &mut gpu.borrow_mut(),
                    role.max,
                ),
                (Some(_), None) => Err("DMA-BUF frame without a GPU context.".into()),
                (None, _) => frame_of(buffer.datas_mut(), fmt.pix, fmt.width, fmt.height, role.max),
            };
            if let (Err(e), Some(_)) = (&frame, fmt.modifier) {
                if d.gpu.take().is_some() {
                    // Offer shared memory only; a sender that cannot do that reports an
                    // error through the stream's state.
                    eprintln!(
                        "Streams: {e} Falling back to shared memory for stream {}.",
                        d.id
                    );
                    d.format = None;
                    let values = format_params(None);
                    let mut params: Vec<&spa::pod::Pod> = values
                        .iter()
                        .filter_map(|v| spa::pod::Pod::from_bytes(v))
                        .collect();
                    let _ = stream.update_params(&mut params);
                    return;
                }
            }
            match frame {
                Ok(f) => {
                    d.last = Some(now);
                    d.failed = false;
                    let msg = if role.live {
                        *d.shared.live.lock().unwrap() = Some((d.id, f));
                        Msg::StreamFrame
                    } else {
                        d.shared.thumbs.lock().unwrap().insert(d.id, f);
                        Msg::StreamThumbs
                    };
                    let _ = d.tx.send(msg);
                }
                // Report once, not for every frame.
                Err(e) if !d.failed => {
                    d.failed = true;
                    let _ = d.tx.send(Msg::StreamError(d.id, e));
                }
                Err(_) => {}
            }
        })
        .register()
        .map_err(|e| format!("stream: {e}"))?;
    let mut params: Vec<&spa::pod::Pod> = values
        .iter()
        .filter_map(|v| spa::pod::Pod::from_bytes(v))
        .collect();
    stream
        .connect(
            spa::utils::Direction::Input,
            Some(id),
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut params,
        )
        .map_err(|e| format!("connect: {e}"))?;
    Ok(Conn {
        stream,
        _listener: listener,
        role,
        dmabuf,
    })
}

/// Raw formats offered to senders, in order of preference (cheapest to convert first).
const RAW_FORMATS: [(spa::param::video::VideoFormat, Pix); 18] = {
    use spa::param::video::VideoFormat as F;
    [
        (F::RGBA, Pix::Rgba),
        (F::RGBx, Pix::Rgbx),
        (F::BGRA, Pix::Bgra),
        (F::BGRx, Pix::Bgrx),
        (F::ARGB, Pix::Argb),
        (F::xRGB, Pix::Xrgb),
        (F::ABGR, Pix::Abgr),
        (F::xBGR, Pix::Xbgr),
        (F::RGB, Pix::Rgb),
        (F::BGR, Pix::Bgr),
        (F::YUY2, Pix::Yuy2),
        (F::YVYU, Pix::Yvyu),
        (F::UYVY, Pix::Uyvy),
        (F::NV12, Pix::Nv12),
        (F::NV21, Pix::Nv21),
        (F::I420, Pix::I420),
        (F::YV12, Pix::Yv12),
        (F::GRAY8, Pix::Gray8),
    ]
};

/// EnumFormat params: with a GPU context first DMA-BUF in every format above that it
/// imports (with the modifiers it takes), then raw video in all formats above in memory,
/// and MJPEG.
fn format_params(gpu: Option<&Gpu>) -> Vec<Vec<u8>> {
    let dma: Vec<(spa::param::video::VideoFormat, Vec<u64>)> = gpu
        .map(|g| {
            RAW_FORMATS
                .iter()
                .filter_map(|&(f, pix)| Some((f, g.modifiers(pix)?)))
                .collect()
        })
        .unwrap_or_default();
    format_params_with(&dma)
}

/// [`format_params`] with the DMA-BUF formats and their modifiers given.
fn format_params_with(dma: &[(spa::param::video::VideoFormat, Vec<u64>)]) -> Vec<Vec<u8>> {
    use spa::param::format::{FormatProperties as P, MediaSubtype, MediaType};
    use spa::pod::{ChoiceValue, Object, Property, PropertyFlags, Value};
    use spa::utils::{Choice, ChoiceEnum, ChoiceFlags, Fraction, Id, Rectangle, SpaTypes};

    let size = Property {
        key: P::VideoSize.as_raw(),
        flags: PropertyFlags::empty(),
        value: Value::Choice(ChoiceValue::Rectangle(Choice(
            ChoiceFlags::empty(),
            ChoiceEnum::Range {
                default: Rectangle {
                    width: 1280,
                    height: 720,
                },
                min: Rectangle {
                    width: 1,
                    height: 1,
                },
                max: Rectangle {
                    width: 16384,
                    height: 16384,
                },
            },
        ))),
    };
    let rate = Property {
        key: P::VideoFramerate.as_raw(),
        flags: PropertyFlags::empty(),
        value: Value::Choice(ChoiceValue::Fraction(Choice(
            ChoiceFlags::empty(),
            ChoiceEnum::Range {
                default: Fraction { num: 30, denom: 1 },
                min: Fraction { num: 0, denom: 1 },
                max: Fraction {
                    num: 1000,
                    denom: 1,
                },
            },
        ))),
    };
    let id_prop = |key: P, id: u32| Property {
        key: key.as_raw(),
        flags: PropertyFlags::empty(),
        value: Value::Id(Id(id)),
    };
    // DMA-BUF: one object per format, the modifier left for the sender to pick
    // (PipeWire's DMA-BUF negotiation: MANDATORY and DONT_FIXATE).
    let gpu_objects = dma.iter().map(|(f, mods)| Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: vec![
            id_prop(P::MediaType, MediaType::Video.as_raw()),
            id_prop(P::MediaSubtype, MediaSubtype::Raw.as_raw()),
            id_prop(P::VideoFormat, f.as_raw()),
            Property {
                key: P::VideoModifier.as_raw(),
                // SPA_POD_PROP_FLAG_DONT_FIXATE (1 << 4); pipewire-rs only names it
                // with a newer libpipewire feature.
                flags: PropertyFlags::from_bits_retain(PropertyFlags::MANDATORY.bits() | 1 << 4),
                value: Value::Choice(ChoiceValue::Long(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Enum {
                        default: mods[0] as i64,
                        alternatives: mods.iter().map(|&m| m as i64).collect(),
                    },
                ))),
            },
            size.clone(),
            rate.clone(),
        ],
    });
    let gpu_objects: Vec<Object> = gpu_objects.collect();
    let formats: Vec<Id> = RAW_FORMATS.iter().map(|(f, _)| Id(f.as_raw())).collect();
    let raw = Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: vec![
            id_prop(P::MediaType, MediaType::Video.as_raw()),
            id_prop(P::MediaSubtype, MediaSubtype::Raw.as_raw()),
            Property {
                key: P::VideoFormat.as_raw(),
                flags: PropertyFlags::empty(),
                value: Value::Choice(ChoiceValue::Id(Choice(
                    ChoiceFlags::empty(),
                    ChoiceEnum::Enum {
                        default: formats[0],
                        alternatives: formats.clone(),
                    },
                ))),
            },
            size.clone(),
            rate.clone(),
        ],
    };
    let mjpg = Object {
        type_: SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: vec![
            id_prop(P::MediaType, MediaType::Video.as_raw()),
            id_prop(P::MediaSubtype, MediaSubtype::Mjpg.as_raw()),
            size,
            rate,
        ],
    };
    gpu_objects
        .into_iter()
        .chain([raw, mjpg])
        .filter_map(|o| {
            spa::pod::serialize::PodSerializer::serialize(
                std::io::Cursor::new(Vec::new()),
                &Value::Object(o),
            )
            .ok()
            .map(|(c, _)| c.into_inner())
        })
        .collect()
}

/// `SPA_VIDEO_FLAG_MODIFIER`: the format has a modifier (DMA-BUF).
const FLAG_MODIFIER: u32 = 1 << 2;
/// `SPA_VIDEO_FLAG_MODIFIER_FIXATION_REQUIRED`: the modifier is still a choice.
const FLAG_MODIFIER_FIXATION: u32 = 1 << 3;

/// The negotiated format, if `convert` (or the GPU) can show it.
fn parse_format(param: &spa::pod::Pod) -> Parsed {
    use spa::param::format::{MediaSubtype, MediaType};
    let Ok((media, sub)) = spa::param::format_utils::parse_format(param) else {
        return Parsed::Unsupported;
    };
    if media != MediaType::Video {
        return Parsed::Unsupported;
    }
    if sub == MediaSubtype::Mjpg {
        // The size comes with every picture.
        return Parsed::Ok(Fmt {
            pix: Pix::Mjpg,
            width: 0,
            height: 0,
            modifier: None,
        });
    }
    if sub != MediaSubtype::Raw {
        return Parsed::Unsupported;
    }
    let mut info = spa::param::video::VideoInfoRaw::new();
    if info.parse(param).is_err() {
        return Parsed::Unsupported;
    }
    let f = info.format();
    let Some(&(_, pix)) = RAW_FORMATS.iter().find(|(v, _)| *v == f) else {
        return Parsed::Unsupported;
    };
    let flags = info.flags().bits();
    if flags & FLAG_MODIFIER_FIXATION != 0 {
        return Parsed::Wait;
    }
    let size = info.size();
    Parsed::Ok(Fmt {
        pix,
        width: size.width,
        height: size.height,
        modifier: (flags & FLAG_MODIFIER != 0).then(|| info.modifier()),
    })
}

/// A Buffers param that only allows the data types in `mask` (bits of `spa_data_type`).
fn buffers_param(mask: u32) -> Vec<u8> {
    use spa::pod::{ChoiceValue, Object, Property, PropertyFlags, Value};
    use spa::utils::{Choice, ChoiceEnum, ChoiceFlags, SpaTypes};
    let obj = Object {
        type_: SpaTypes::ObjectParamBuffers.as_raw(),
        id: spa::param::ParamType::Buffers.as_raw(),
        properties: vec![Property {
            key: spa::sys::SPA_PARAM_BUFFERS_dataType,
            flags: PropertyFlags::empty(),
            value: Value::Choice(ChoiceValue::Int(Choice(
                ChoiceFlags::empty(),
                ChoiceEnum::Flags {
                    default: mask as i32,
                    flags: vec![mask as i32],
                },
            ))),
        }],
    };
    spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &Value::Object(obj),
    )
    .map(|(c, _)| c.into_inner())
    .unwrap_or_default()
}

/// Imports the planes of a DMA-BUF buffer on the GPU and reads them back.
fn dma_frame_of(
    datas: &mut [spa::buffer::Data],
    fmt: Fmt,
    modifier: u64,
    gpu: &mut Gpu,
    max: (u32, u32),
) -> Result<Frame, String> {
    let mut planes = Vec::new();
    for d in datas.iter() {
        if d.type_() != spa::buffer::DataType::DmaBuf {
            return Err(format!("Expected a DMA-BUF, got {:?}.", d.type_()));
        }
        let c = d.chunk();
        if c.flags().contains(spa::buffer::ChunkFlags::CORRUPTED) {
            return Err("The stream sent a damaged GPU buffer.".into());
        }
        planes.push(DmaPlane {
            fd: d.fd(),
            offset: c.offset(),
            stride: c.stride().max(0) as u32,
        });
    }
    // Packed formats have one plane, NV12 two, I420 three; some senders add more data
    // blocks (e.g. metadata), which are not planes.
    planes.truncate(fmt.pix.planes());
    if planes.len() < fmt.pix.planes() {
        return Err("The stream's GPU buffer has too few planes.".into());
    }
    gpu.read(fmt.pix, (fmt.width, fmt.height), modifier, &planes, max)
}

/// Converts the planes of a buffer.
fn frame_of(
    datas: &mut [spa::buffer::Data],
    pix: Pix,
    w: u32,
    h: u32,
    max: (u32, u32),
) -> Result<Frame, String> {
    // Bytes of each data block as the chunk says (offset, size, stride).
    let mut blocks: Vec<(&[u8], usize)> = Vec::new();
    for d in datas.iter_mut() {
        let (offset, size, stride) = {
            let c = d.chunk();
            (c.offset() as usize, c.size() as usize, c.stride())
        };
        let Some(bytes) = d.data() else {
            return Err("The stream sends buffers that cannot be read (DMA-BUF?).".into());
        };
        let end = offset.saturating_add(size).min(bytes.len());
        let bytes: &[u8] = bytes.get(offset..end).unwrap_or(&[]);
        blocks.push((bytes, stride.max(0) as usize));
    }
    if pix == Pix::Mjpg {
        let (bytes, _) = blocks.first().ok_or("empty buffer")?;
        return convert::decode_jpeg(bytes, max);
    }
    let (wu, hu) = (w as usize, h as usize);
    let planes: Vec<Plane> = if blocks.len() >= pix.planes() {
        // One block per plane.
        blocks
            .iter()
            .enumerate()
            .take(pix.planes())
            .map(|(i, &(data, stride))| Plane {
                data,
                stride: if stride > 0 {
                    stride
                } else {
                    pix.min_stride(i, wu)
                },
            })
            .collect()
    } else {
        // All planes in one block, one after another (as GStreamer packs them).
        let (data, stride) = blocks.first().copied().ok_or("empty buffer")?;
        let s0 = if stride > 0 {
            stride
        } else {
            pix.min_stride(0, wu)
        };
        let mut planes = Vec::new();
        let mut at = 0usize;
        for i in 0..pix.planes() {
            // Chroma rows are half as long as luma rows (NV12: as long, two values).
            let s = match i {
                0 => s0,
                _ if pix.planes() == 2 => s0,
                _ => s0.div_ceil(2),
            };
            planes.push(Plane {
                data: data.get(at..).unwrap_or(&[]),
                stride: s,
            });
            at += s * pix.rows(i, hu);
        }
        planes
    };
    convert::convert(pix, w, h, &planes, max)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_params_serialize() {
        let p = format_params(None);
        assert_eq!(p.len(), 2);
        for v in &p {
            assert!(spa::pod::Pod::from_bytes(v).is_some());
        }
        use spa::param::video::VideoFormat as F;
        let dma = [
            (F::BGRx, vec![0u64, 0x0100_0000_0000_0001]),
            (F::NV12, vec![0]),
        ];
        let p = format_params_with(&dma);
        assert_eq!(p.len(), 4);
        for v in &p {
            assert!(spa::pod::Pod::from_bytes(v).is_some());
        }
        assert!(spa::pod::Pod::from_bytes(&buffers_param(1 << 3)).is_some());
    }

    /// Serializes a fixed Format like the one PipeWire hands over after negotiation.
    fn fixed_format(modifier: Option<i64>) -> Vec<u8> {
        use spa::param::format::{FormatProperties as P, MediaSubtype, MediaType};
        use spa::pod::{Object, Property, PropertyFlags, Value};
        use spa::utils::{Id, Rectangle, SpaTypes};
        let mut props = vec![
            Property::new(
                P::MediaType.as_raw(),
                Value::Id(Id(MediaType::Video.as_raw())),
            ),
            Property::new(
                P::MediaSubtype.as_raw(),
                Value::Id(Id(MediaSubtype::Raw.as_raw())),
            ),
            Property::new(
                P::VideoFormat.as_raw(),
                Value::Id(Id(spa::param::video::VideoFormat::NV12.as_raw())),
            ),
            Property::new(
                P::VideoSize.as_raw(),
                Value::Rectangle(Rectangle {
                    width: 640,
                    height: 480,
                }),
            ),
        ];
        if let Some(m) = modifier {
            props.push(Property {
                key: P::VideoModifier.as_raw(),
                flags: PropertyFlags::MANDATORY,
                value: Value::Long(m),
            });
        }
        let obj = Object {
            type_: SpaTypes::ObjectParamFormat.as_raw(),
            id: spa::param::ParamType::Format.as_raw(),
            properties: props,
        };
        spa::pod::serialize::PodSerializer::serialize(
            std::io::Cursor::new(Vec::new()),
            &Value::Object(obj),
        )
        .unwrap()
        .0
        .into_inner()
    }

    #[test]
    fn parses_memory_and_dmabuf_formats() {
        let mem = fixed_format(None);
        let want = Fmt {
            pix: Pix::Nv12,
            width: 640,
            height: 480,
            modifier: None,
        };
        assert_eq!(
            parse_format(spa::pod::Pod::from_bytes(&mem).unwrap()),
            Parsed::Ok(want)
        );
        let dma = fixed_format(Some(0x0100_0000_0000_0002));
        assert_eq!(
            parse_format(spa::pod::Pod::from_bytes(&dma).unwrap()),
            Parsed::Ok(Fmt {
                modifier: Some(0x0100_0000_0000_0002),
                ..want
            })
        );
    }
}
