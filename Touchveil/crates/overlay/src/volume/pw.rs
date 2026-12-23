//! The PipeWire side of the volume panel: one connection while the volume is wanted.

use super::{cubic_of, linear_for, Channel, Class, Cmd, Shared};
use crate::app::Msg;
use layer_shika::calloop::channel::Sender;
use pipewire as pw;
use pw::spa;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Wait this long before connecting to PipeWire again after it failed or went away.
const RETRY: Duration = Duration::from_secs(2);

pub(super) fn run(shared: &Arc<Shared>, tx: &Sender<Msg>) {
    pw::init();
    let wpctl = Wpctl::spawn();
    loop {
        {
            let mut s = shared.state.lock().unwrap();
            while !s.on {
                s = shared.wake.wait(s).unwrap();
            }
        }
        if let Err(e) = session(shared, tx, &wpctl) {
            if tx.send(Msg::Volume(Err(e))).is_err() {
                return;
            }
            // Retry later, or at once when it is switched off and on again.
            let s = shared.state.lock().unwrap();
            let _ = shared.wake.wait_timeout_while(s, RETRY, |s| s.on);
        }
    }
}

struct State {
    chans: BTreeMap<u32, Channel>,
    /// Bound audio nodes: the registry carries only some properties, the info all of
    /// them; the `Props` param has volume and mute.
    nodes: HashMap<u32, (pw::node::Node, pw::node::NodeListener)>,
    /// Linear channel volumes of each node, as PipeWire last said.
    linear: HashMap<u32, Vec<f32>>,
    /// `node.name` of the default output and input (the `default` metadata).
    default_sink: Option<String>,
    default_source: Option<String>,
    metadata: Option<(pw::metadata::Metadata, pw::metadata::MetadataListener)>,
    /// Icon files by icon name (looked up once each).
    icons: HashMap<String, Option<PathBuf>>,
    /// The first sync with PipeWire is done: lists are complete from now on.
    synced: bool,
}

impl State {
    fn icon(&mut self, name: &str) -> Option<PathBuf> {
        if name.is_empty() {
            return None;
        }
        self.icons
            .entry(name.to_string())
            .or_insert_with(|| {
                let dirs = crate::workspaces::appicon::data_dirs();
                crate::workspaces::appicon::lookup(name)
                    .or_else(|| crate::workspaces::appicon::resolve(&dirs, name))
            })
            .clone()
    }

    /// Adds or updates a channel from node properties; keeps what the params said.
    fn put(&mut self, mut c: Channel) {
        c.icon = self.icon(&c.icon_name);
        if let Some(old) = self.chans.get(&c.id) {
            c.volume = old.volume;
            c.mute = old.mute;
        }
        self.chans.insert(c.id, c);
    }

    fn list(&self) -> Vec<Channel> {
        self.chans
            .values()
            .map(|c| {
                let default = match c.class {
                    Class::Output => self.default_sink.as_deref() == Some(c.node.as_str()),
                    Class::Input => self.default_source.as_deref() == Some(c.node.as_str()),
                    Class::App | Class::Recorder => false,
                };
                Channel {
                    default,
                    ..c.clone()
                }
            })
            .collect()
    }
}

fn session(shared: &Arc<Shared>, tx: &Sender<Msg>, wpctl: &Wpctl) -> Result<(), String> {
    let main = pw::main_loop::MainLoopRc::new(None).map_err(|e| format!("PipeWire: {e}"))?;
    let context = pw::context::ContextRc::new(&main, None).map_err(|e| format!("PipeWire: {e}"))?;
    let core = context
        .connect_rc(None)
        .map_err(|_| "PipeWire is not running.".to_string())?;
    let registry = core
        .get_registry_rc()
        .map_err(|e| format!("PipeWire: {e}"))?;
    let state = Rc::new(RefCell::new(State {
        chans: BTreeMap::new(),
        nodes: HashMap::new(),
        linear: HashMap::new(),
        default_sink: None,
        default_source: None,
        metadata: None,
        icons: HashMap::new(),
        synced: false,
    }));
    let failure: Rc<RefCell<Option<String>>> = Rc::default();

    let send_list: Rc<dyn Fn()> = {
        let state = state.clone();
        let tx = tx.clone();
        Rc::new(move || {
            let s = state.borrow();
            if s.synced {
                let _ = tx.send(Msg::Volume(Ok(s.list())));
            }
        })
    };

    let _reg_listener = registry
        .add_listener_local()
        .global({
            let state = state.clone();
            let send_list = send_list.clone();
            let registry = registry.downgrade();
            move |g| {
                let Some(registry) = registry.upgrade() else {
                    return;
                };
                if g.type_ == pw::types::ObjectType::Metadata {
                    let default = g
                        .props
                        .and_then(|p| p.get("metadata.name"))
                        .is_some_and(|n| n == "default");
                    if default {
                        bind_metadata(&registry, g, &state, &send_list);
                    }
                    return;
                }
                if g.type_ != pw::types::ObjectType::Node {
                    return;
                }
                let Some(c) = g
                    .props
                    .and_then(|p| Channel::from_props(g.id, |k| p.get(k)))
                else {
                    return;
                };
                state.borrow_mut().put(c);
                send_list();
                bind_node(&registry, g, &state, &send_list);
            }
        })
        .global_remove({
            let state = state.clone();
            let send_list = send_list.clone();
            move |id| {
                let removed = {
                    let mut s = state.borrow_mut();
                    s.nodes.remove(&id);
                    s.linear.remove(&id);
                    s.chans.remove(&id).is_some()
                };
                if removed {
                    send_list();
                }
            }
        })
        .register();

    // Wait for the first full list before reporting it (one message instead of many).
    let pending = core.sync(0).map_err(|e| format!("PipeWire: {e}"))?;
    let _core_listener = core
        .add_listener_local()
        .done({
            let state = state.clone();
            let send_list = send_list.clone();
            move |id, seq| {
                if id == pw::core::PW_ID_CORE && seq == pending && !state.borrow().synced {
                    state.borrow_mut().synced = true;
                    send_list();
                }
            }
        })
        .error({
            let main = main.downgrade();
            let failure = failure.clone();
            move |id, _seq, res, message| {
                if id == pw::core::PW_ID_CORE {
                    *failure.borrow_mut() = Some(format!("PipeWire: {message} ({res})"));
                    if let Some(m) = main.upgrade() {
                        m.quit();
                    }
                }
            }
        })
        .register();

    // Changes from the event loop, or the end of the session.
    let apply = {
        let state = state.clone();
        let shared = shared.clone();
        let main = main.downgrade();
        let wpctl = wpctl.clone();
        move || {
            let cmds = {
                let mut s = shared.state.lock().unwrap();
                if !s.on {
                    if let Some(m) = main.upgrade() {
                        m.quit();
                    }
                    return;
                }
                std::mem::take(&mut s.cmds)
            };
            let s = state.borrow();
            for cmd in cmds {
                let id = match cmd {
                    Cmd::Volume(id, _) | Cmd::Mute(id, _) => id,
                };
                let (Some(c), Some((node, _))) = (s.chans.get(&id), s.nodes.get(&id)) else {
                    continue;
                };
                if c.device && wpctl.available {
                    wpctl.run(cmd);
                    continue;
                }
                let prop = match cmd {
                    Cmd::Volume(_, v) => {
                        let old = s.linear.get(&id).map(Vec::as_slice).unwrap_or(&[]);
                        props_volume(&linear_for(old, v))
                    }
                    Cmd::Mute(_, m) => props_mute(m),
                };
                if let Some(pod) = spa::pod::Pod::from_bytes(&prop) {
                    node.set_param(spa::param::ParamType::Props, 0, pod);
                }
            }
        }
    };
    let (poke_tx, poke_rx) = pw::channel::channel::<()>();
    let _poke = poke_rx.attach(main.loop_(), move |()| apply());
    *shared.poke.lock().unwrap() = Some(poke_tx);
    // Something may have changed between reading `on` in the worker and now.
    shared.poke();
    main.run();
    *shared.poke.lock().unwrap() = None;
    {
        let mut s = state.borrow_mut();
        s.nodes.clear();
        s.metadata = None;
    }
    let failed = failure.borrow_mut().take();
    match failed {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// Follows an audio node: its full properties (info) and volume and mute (`Props`).
fn bind_node(
    registry: &pw::registry::RegistryRc,
    g: &pw::registry::GlobalObject<&spa::utils::dict::DictRef>,
    state: &Rc<RefCell<State>>,
    send_list: &Rc<dyn Fn()>,
) {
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
                let Some(c) = info
                    .props()
                    .and_then(|p| Channel::from_props(id, |k| p.get(k)))
                else {
                    return;
                };
                let changed = {
                    let mut s = state.borrow_mut();
                    let before = s.chans.get(&id).cloned();
                    s.put(c);
                    before.as_ref() != s.chans.get(&id)
                };
                if changed {
                    send_list();
                }
            }
        })
        .param({
            let state = state.clone();
            let send_list = send_list.clone();
            move |_seq, kind, _index, _next, param| {
                if kind != spa::param::ParamType::Props {
                    return;
                }
                let Some((linear, mute)) = param.map(parse_props) else {
                    return;
                };
                let changed = {
                    let mut s = state.borrow_mut();
                    if let Some(l) = &linear {
                        s.linear.insert(id, l.clone());
                    }
                    let Some(c) = s.chans.get_mut(&id) else {
                        return;
                    };
                    let before = (c.volume, c.mute);
                    if let Some(v) = linear.as_deref().and_then(cubic_of) {
                        c.volume = Some(v);
                    }
                    if let Some(m) = mute {
                        c.mute = m;
                    }
                    before != (c.volume, c.mute)
                };
                if changed {
                    send_list();
                }
            }
        })
        .register();
    node.subscribe_params(&[spa::param::ParamType::Props]);
    state.borrow_mut().nodes.insert(id, (node, listener));
}

/// Follows the `default` metadata: which output and input are the default ones.
fn bind_metadata(
    registry: &pw::registry::RegistryRc,
    g: &pw::registry::GlobalObject<&spa::utils::dict::DictRef>,
    state: &Rc<RefCell<State>>,
    send_list: &Rc<dyn Fn()>,
) {
    let Ok(meta) = registry.bind::<pw::metadata::Metadata, _>(g) else {
        return;
    };
    let listener = meta
        .add_listener_local()
        .property({
            let state = state.clone();
            let send_list = send_list.clone();
            move |subject, key, _type, value| {
                if subject != pw::core::PW_ID_CORE {
                    return 0;
                }
                let name = value.and_then(default_name);
                {
                    let mut s = state.borrow_mut();
                    match key {
                        Some("default.audio.sink") => s.default_sink = name,
                        Some("default.audio.source") => s.default_source = name,
                        // All keys removed.
                        None => {
                            s.default_sink = None;
                            s.default_source = None;
                        }
                        _ => return 0,
                    }
                }
                send_list();
                0
            }
        })
        .register();
    state.borrow_mut().metadata = Some((meta, listener));
}

/// The node name in a `default.audio.*` value: `{"name": "alsa_output…"}`.
fn default_name(value: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(value).ok()?;
    Some(v.get("name")?.as_str()?.to_string())
}

/// Linear channel volumes and mute of a `Props` param, where present.
fn parse_props(param: &spa::pod::Pod) -> (Option<Vec<f32>>, Option<bool>) {
    use spa::pod::{deserialize::PodDeserializer, Value, ValueArray};
    let Ok((_, Value::Object(obj))) = PodDeserializer::deserialize_any_from(param.as_bytes())
    else {
        return (None, None);
    };
    let (mut linear, mut mute) = (None, None);
    for p in obj.properties {
        match (p.key, p.value) {
            (spa::sys::SPA_PROP_channelVolumes, Value::ValueArray(ValueArray::Float(v))) => {
                linear = Some(v)
            }
            (spa::sys::SPA_PROP_mute, Value::Bool(b)) => mute = Some(b),
            _ => {}
        }
    }
    (linear, mute)
}

fn props_pod(key: u32, value: spa::pod::Value) -> Vec<u8> {
    use spa::pod::{Object, Property, PropertyFlags, Value};
    let obj = Object {
        type_: spa::utils::SpaTypes::ObjectParamProps.as_raw(),
        id: spa::param::ParamType::Props.as_raw(),
        properties: vec![Property {
            key,
            flags: PropertyFlags::empty(),
            value,
        }],
    };
    spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &Value::Object(obj),
    )
    .map(|(c, _)| c.into_inner())
    .unwrap_or_default()
}

fn props_volume(linear: &[f32]) -> Vec<u8> {
    use spa::pod::{Value, ValueArray};
    props_pod(
        spa::sys::SPA_PROP_channelVolumes,
        Value::ValueArray(ValueArray::Float(linear.to_vec())),
    )
}

fn props_mute(mute: bool) -> Vec<u8> {
    props_pod(spa::sys::SPA_PROP_mute, spa::pod::Value::Bool(mute))
}

/// Runs `wpctl` for devices in its own thread, one at a time; while one runs, newer
/// changes of the same node replace older ones (a slider dragged fast).
#[derive(Clone)]
struct Wpctl {
    available: bool,
    queue: Arc<(Mutex<Vec<Cmd>>, Condvar)>,
}

impl Wpctl {
    fn spawn() -> Self {
        let available = std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("wpctl").is_file()));
        let queue: Arc<(Mutex<Vec<Cmd>>, Condvar)> = Arc::default();
        if available {
            let q = queue.clone();
            std::thread::Builder::new()
                .name("wpctl".into())
                .spawn(move || loop {
                    let cmd = {
                        let (m, cv) = &*q;
                        let mut v = m.lock().unwrap();
                        while v.is_empty() {
                            v = cv.wait(v).unwrap();
                        }
                        v.remove(0)
                    };
                    let args = wpctl_args(cmd);
                    match std::process::Command::new("wpctl").args(&args).status() {
                        Ok(s) if s.success() => {}
                        Ok(s) => eprintln!("Volume: wpctl {} failed ({s})", args.join(" ")),
                        Err(e) => eprintln!("Volume: wpctl: {e}"),
                    }
                })
                .expect("thread for wpctl");
        }
        Self { available, queue }
    }

    fn run(&self, cmd: Cmd) {
        let (m, cv) = &*self.queue;
        let mut v = m.lock().unwrap();
        if let Cmd::Volume(id, _) = cmd {
            v.retain(|c| !matches!(c, Cmd::Volume(i, _) if *i == id));
        }
        v.push(cmd);
        cv.notify_one();
    }
}

fn wpctl_args(cmd: Cmd) -> Vec<String> {
    match cmd {
        Cmd::Volume(id, v) => vec![
            "set-volume".into(),
            id.to_string(),
            format!("{:.3}", v.max(0.0)),
        ],
        Cmd::Mute(id, m) => vec!["set-mute".into(), id.to_string(), u8::from(m).to_string()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn props_round_trip() {
        let bytes = props_volume(&[0.125, 0.25]);
        let pod = spa::pod::Pod::from_bytes(&bytes).unwrap();
        assert_eq!(parse_props(pod), (Some(vec![0.125, 0.25]), None));
        let bytes = props_mute(true);
        let pod = spa::pod::Pod::from_bytes(&bytes).unwrap();
        assert_eq!(parse_props(pod), (None, Some(true)));
    }

    #[test]
    fn default_names_and_wpctl_args() {
        assert_eq!(
            default_name(r#"{ "name": "alsa_output.usb" }"#).as_deref(),
            Some("alsa_output.usb")
        );
        assert_eq!(default_name("nonsense"), None);
        assert_eq!(
            wpctl_args(Cmd::Volume(42, 0.5)),
            vec!["set-volume", "42", "0.500"]
        );
        assert_eq!(wpctl_args(Cmd::Mute(7, true)), vec!["set-mute", "7", "1"]);
    }
}
