//! Routes each finger: to the applications (virtual device), to the edge gesture or,
//! while the overlay is open, to the overlay (socket) or, through the mirror, to the
//! mirrored monitor (second virtual device). Pure state machine without its own I/O
//! polling; the main loop lives in `server.rs`.

use crate::config::{Config, Edge};
use crate::device::MIRROR_MAX;
use crate::gestures::{self, Outcome};
use crate::server::Link;
use evdev::uinput::VirtualDevice;
use evdev::{AbsoluteAxisCode, EventType, InputEvent, KeyCode};
use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::process::Command;
use std::time::{Duration, Instant};
use touchveil_common::gesture::{Gestures, Kind as GestureKind};
use touchveil_common::{MirrorMap, ToDaemon, ToOverlay};

pub(crate) const SLOT: u16 = AbsoluteAxisCode::ABS_MT_SLOT.0;
const TRACKING_ID: u16 = AbsoluteAxisCode::ABS_MT_TRACKING_ID.0;
pub(crate) const POS_X: u16 = AbsoluteAxisCode::ABS_MT_POSITION_X.0;
pub(crate) const POS_Y: u16 = AbsoluteAxisCode::ABS_MT_POSITION_Y.0;
const BTN_TOUCH: u16 = KeyCode::BTN_TOUCH.0;
/// If the overlay hangs longer, it is disconnected and the touchscreen released.
const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_millis(200);
/// The flick speed is measured over this period.
const FLING_WINDOW: Duration = Duration::from_millis(100);
/// From this speed (progress per second) on, lifting counts as a flick.
const FLING_SPEED: f32 = 1.5;
/// A flick only opens from this progress on, so a twitch at the edge is not enough.
const FLING_MIN: f32 = 0.1;
/// A single finger on the mirror's picture waits this long for a second one (pinch)
/// before it goes to the mirrored monitor.
const MIRROR_WAIT: Duration = Duration::from_millis(60);
/// Longest line the overlay may send.
const MAX_LINE: usize = 4096;
/// While gathered fingers are undecided, look at them again at least this often (holds,
/// the end of the gathering time).
const GROUP_TICK: Duration = Duration::from_millis(20);

pub(crate) fn is_mt(code: u16) -> bool {
    (0x2f..=0x3d).contains(&code) // ABS_MT_SLOT .. ABS_MT_TOOL_Y
}

#[derive(Clone, Copy, PartialEq, Default, Debug)]
enum Role {
    #[default]
    Idle,
    Pending,    // new finger, position unknown -> buffered
    Candidate,  // in the edge strip, waiting for more fingers -> buffered
    Forward,    // normal touch -> virtual device
    Gesture,    // part of the edge gesture -> swallowed
    Overlay,    // belongs to the overlay -> socket
    MirrorWait, // alone on the mirror's picture, waiting for a second finger -> held back
    Mirror,     // on the mirror's picture -> mirror device (the mirrored monitor)
    Gather,     // landed with others for a custom gesture, undecided -> buffered
    Taken,      // part of a custom gesture that fired -> swallowed, still followed
    Dead,       // swallowed until lifted
}

/// What a gesture opens.
#[derive(Clone, Copy, PartialEq, Default, Debug)]
enum Target {
    #[default]
    Panel,
    /// Straight into the mirror of another monitor ([mirror]).
    Mirror,
    /// Straight into the scratchpad ([scratchpad]).
    Pad,
    /// Straight into the bar with the touch apps ([switcher]).
    Switcher,
    /// Custom edge gesture `n` (index into the overlay's gestures): fires, opens nothing.
    Custom(usize),
}

/// Fingers that landed together, for a custom gesture away from the edges.
#[derive(Clone, Debug)]
struct Group {
    since: Instant,
    /// Slots and where each one came down.
    members: Vec<(usize, (f32, f32))>,
    /// The gesture that fired and how many times (repeats).
    fired: Option<(usize, u32)>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Normal,
    Dragging,
    Active,
}

#[derive(Clone, Default)]
struct Slot {
    role: Role,
    x: Option<i32>,
    y: Option<i32>,
    /// Start point (normalized, screen orientation) of an edge finger.
    start: (f32, f32),
    since: Option<Instant>,
    /// Touched down in the start zone of the panel gesture (for the edge hint in the overlay).
    edge: bool,
    /// Which gesture an edge finger belongs to.
    target: Target,
    dirty: bool,
    buf: Vec<InputEvent>,
}

/// Value range of the device and orientation relative to the screen.
pub(crate) struct Geo {
    pub(crate) x: (i32, i32),
    pub(crate) y: (i32, i32),
    pub(crate) rotate: u16,
}

impl Geo {
    /// Raw coordinates -> normalized (0..1) in screen orientation.
    fn norm(&self, x: i32, y: i32) -> (f32, f32) {
        let span = |(lo, hi): (i32, i32)| (hi - lo).max(1) as f32;
        let nx = ((x - self.x.0) as f32 / span(self.x)).clamp(0.0, 1.0);
        let ny = ((y - self.y.0) as f32 / span(self.y)).clamp(0.0, 1.0);
        touchveil_common::rotate(self.rotate, nx, ny)
    }
}

/// Target of the forwarded events (the uinput device in operation, a buffer in tests).
pub(crate) trait Sink {
    fn emit(&mut self, events: &[InputEvent]) -> io::Result<()>;
}

/// Creates the mirror device of a monitor.
pub(crate) type MakeMirror<S> = Box<dyn FnMut(&str) -> io::Result<S>>;

/// Most mirror devices the daemon creates (one per mirrored monitor).
const MAX_MIRROR_DEVICES: usize = 8;

/// The mirror devices, one per mirrored monitor, created when first needed.
pub(crate) struct MirrorDevices<S: Sink> {
    devs: Vec<(String, S)>,
    make: MakeMirror<S>,
    /// Monitors whose device could not be created (not tried again until the config changes).
    failed: Vec<String>,
}

impl<S: Sink> MirrorDevices<S> {
    pub(crate) fn new(make: MakeMirror<S>) -> Self {
        Self {
            devs: Vec::new(),
            make,
            failed: Vec::new(),
        }
    }

    /// The device for `output`; creates it if `create` is set and it does not exist yet.
    pub(crate) fn get(&mut self, output: &str, create: bool) -> Option<&mut S> {
        let pos = self.devs.iter().position(|(o, _)| o == output);
        let i = match pos {
            Some(i) => i,
            None => {
                if !create || self.failed.iter().any(|o| o == output) {
                    return None;
                }
                if self.devs.len() >= MAX_MIRROR_DEVICES {
                    eprintln!("Mirror device for {output}: already {MAX_MIRROR_DEVICES} devices.");
                    self.failed.push(output.to_string());
                    return None;
                }
                match (self.make)(output) {
                    Ok(dev) => {
                        self.devs.push((output.to_string(), dev));
                        self.devs.len() - 1
                    }
                    Err(e) => {
                        eprintln!("Mirror device for {output}: {e}; touches on it stay local.");
                        self.failed.push(output.to_string());
                        return None;
                    }
                }
            }
        };
        Some(&mut self.devs[i].1)
    }
}

impl Sink for VirtualDevice {
    fn emit(&mut self, events: &[InputEvent]) -> io::Result<()> {
        VirtualDevice::emit(self, events) // appends SYN_REPORT itself
    }
}

pub(crate) struct Router<S: Sink> {
    cfg: Config,
    geo: Geo,
    vdev: S,
    slots: Vec<Slot>,
    cur: usize,
    out: Vec<InputEvent>,
    out_slot: i32,
    mode: Mode,
    /// What the running gesture opens.
    drag: Target,
    progress: f32,
    /// Progress of the last [`FLING_WINDOW`] while dragging, for the flick speed.
    samples: VecDeque<(Instant, f32)>,
    /// Last reported edge hint (position of the finger in the start zone).
    hint: Option<(f32, f32)>,
    pub(crate) client: Option<UnixStream>,
    /// BTN_TOUCH state on the virtual device.
    touching: bool,
    /// Virtual devices for single touches on the mirror, one per mirrored monitor.
    mirrors: MirrorDevices<S>,
    mout: Vec<InputEvent>,
    mout_slot: i32,
    /// BTN_TOUCH state on the mirror device.
    mtouching: bool,
    /// Next tracking ID on the mirror device.
    next_id: i32,
    /// The finger on the mirrored monitor drives the overlay's virtual pointer instead
    /// of a mirror device (`MirrorMap::pointer` when it came down).
    mpointer: bool,
    /// Where the overlay shows the mirror's picture and what it shows; `None`: not shown.
    map: Option<MirrorMap>,
    /// Start of a line from the overlay whose end has not arrived yet.
    rbuf: Vec<u8>,
    /// Custom gestures, as the overlay last sent them.
    gestures: Gestures,
    /// Fingers gathered for a custom gesture away from the edges.
    group: Option<Group>,
    /// Times the running custom edge gesture fired.
    edge_steps: u32,
    /// The overlay asked to read the config again.
    reload: bool,
}

impl<S: Sink> Router<S> {
    pub(crate) fn new(
        cfg: Config,
        geo: Geo,
        vdev: S,
        mirrors: MirrorDevices<S>,
        nslots: usize,
        cur: usize,
        link: Link,
    ) -> Self {
        let mut router = Self {
            cfg: Config::default(),
            geo,
            vdev,
            slots: vec![Slot::default(); nslots],
            cur,
            out: Vec::new(),
            out_slot: -1,
            mode: Mode::Normal,
            drag: Target::Panel,
            progress: 0.0,
            samples: VecDeque::new(),
            hint: None,
            client: link.client,
            touching: false,
            mirrors,
            mout: Vec::new(),
            mout_slot: -1,
            mtouching: false,
            next_id: 0,
            mpointer: false,
            map: None,
            rbuf: link.rbuf,
            gestures: link.gestures,
            group: None,
            edge_steps: 0,
            reload: false,
        };
        router.set_config(cfg);
        router
    }

    /// Whether to read the config again now: the overlay asked for it, and no gesture is
    /// running or about to start.
    pub(crate) fn wants_config(&mut self) -> bool {
        let busy = self.mode == Mode::Dragging
            || self.slots.iter().any(|s| s.role == Role::Candidate)
            || self.group.is_some();
        !busy && std::mem::take(&mut self.reload)
    }

    /// Takes over the settings. The mirror devices of the monitors in them are created
    /// right away, so Hyprland already knows them when the first touch comes; others when
    /// the overlay first shows their monitor (a workspace moved there).
    pub(crate) fn set_config(&mut self, mut cfg: Config) {
        cfg.gesture.fingers = cfg.gesture.fingers.min(self.slots.len());
        self.cfg = cfg;
        self.mirrors.failed.clear();
        for output in self.cfg.mirror_outputs() {
            self.mirrors.get(&output, true);
        }
    }

    /// The connection to the overlay, for the next touchscreen.
    pub(crate) fn into_link(self) -> Link {
        Link {
            client: self.client,
            rbuf: self.rbuf,
            gestures: self.gestures,
        }
    }

    // ---------- Output ----------

    fn push(&mut self, slot: usize, ev: InputEvent) {
        if self.out_slot != slot as i32 {
            self.out
                .push(InputEvent::new(EventType::ABSOLUTE.0, SLOT, slot as i32));
            self.out_slot = slot as i32;
        }
        self.out.push(ev);
    }

    fn release_ev() -> InputEvent {
        InputEvent::new(EventType::ABSOLUTE.0, TRACKING_ID, -1)
    }

    fn flush_buf(&mut self, i: usize) {
        let buf = std::mem::take(&mut self.slots[i].buf);
        for e in buf {
            self.push(i, e);
        }
    }

    pub(crate) fn emit(&mut self) -> io::Result<()> {
        // BTN_TOUCH follows the fingers resting on the virtual device.
        let touching = self.slots.iter().any(|s| s.role == Role::Forward);
        if touching != self.touching {
            self.out.push(InputEvent::new(
                EventType::KEY.0,
                BTN_TOUCH,
                touching as i32,
            ));
            self.touching = touching;
        }
        if !self.out.is_empty() {
            self.vdev.emit(&self.out)?;
            self.out.clear();
        }
        self.emit_mirror();
        Ok(())
    }

    // ---------- Mirror device ----------

    fn mpush(&mut self, slot: usize, ev: InputEvent) {
        if self.mout_slot != slot as i32 {
            self.mout
                .push(InputEvent::new(EventType::ABSOLUTE.0, SLOT, slot as i32));
            self.mout_slot = slot as i32;
        }
        self.mout.push(ev);
    }

    /// Sends what is pending on the mirror device. Errors only cost the mirror's touches,
    /// so they are logged, not fatal.
    fn emit_mirror(&mut self) {
        let touching = !self.mpointer && self.slots.iter().any(|s| s.role == Role::Mirror);
        if touching != self.mtouching {
            self.mout.push(InputEvent::new(
                EventType::KEY.0,
                BTN_TOUCH,
                touching as i32,
            ));
            self.mtouching = touching;
        }
        if self.mout.is_empty() {
            return;
        }
        let output = self.map.as_ref().map(|m| m.output.as_str());
        if let Some(m) = output.and_then(|o| self.mirrors.get(o, false)) {
            if let Err(e) = m.emit(&self.mout) {
                eprintln!("Mirror device: {e}");
            }
        }
        self.mout.clear();
    }

    /// Position of a finger on the mirrored monitor (normalized).
    fn mirror_target(&self, i: usize) -> Option<(f32, f32)> {
        let (x, y) = self.pos(i)?;
        Some(self.map.as_ref()?.to_target(x, y))
    }

    /// Position of a finger on the mirror device.
    fn mirror_pos(&self, i: usize) -> Option<(i32, i32)> {
        let (tx, ty) = self.mirror_target(i)?;
        let scale = |v: f32| (v * MIRROR_MAX as f32).round() as i32;
        Some((scale(tx), scale(ty)))
    }

    /// The finger goes down on the mirrored monitor.
    fn mirror_down(&mut self, i: usize) {
        let (Some((tx, ty)), Some((x, y))) = (self.mirror_target(i), self.mirror_pos(i)) else {
            self.slots[i].role = Role::Dead;
            return;
        };
        self.slots[i].role = Role::Mirror;
        self.slots[i].buf.clear();
        self.slots[i].dirty = false;
        self.mpointer = self.map.as_ref().is_some_and(|m| m.pointer);
        if self.mpointer {
            self.send(ToOverlay::PointerDown { x: tx, y: ty });
            return;
        }
        let id = self.next_id;
        self.next_id = (self.next_id + 1) & 0xffff;
        self.mpush(i, InputEvent::new(EventType::ABSOLUTE.0, TRACKING_ID, id));
        self.mpush(i, InputEvent::new(EventType::ABSOLUTE.0, POS_X, x));
        self.mpush(i, InputEvent::new(EventType::ABSOLUTE.0, POS_Y, y));
    }

    fn mirror_move(&mut self, i: usize) {
        if self.mpointer {
            if let Some((x, y)) = self.mirror_target(i) {
                self.send(ToOverlay::PointerMove { x, y });
            }
        } else if let Some((x, y)) = self.mirror_pos(i) {
            self.mpush(i, InputEvent::new(EventType::ABSOLUTE.0, POS_X, x));
            self.mpush(i, InputEvent::new(EventType::ABSOLUTE.0, POS_Y, y));
        }
        self.slots[i].dirty = false;
    }

    /// Ends the mirror's fingers (lifted on the mirrored monitor, swallowed from now on).
    fn release_mirror_fingers(&mut self) {
        for i in 0..self.slots.len() {
            match self.slots[i].role {
                Role::Mirror => {
                    self.mirror_up(i);
                    self.slots[i].role = Role::Dead;
                }
                Role::MirrorWait => {
                    self.slots[i].role = Role::Dead;
                    self.slots[i].buf.clear();
                }
                _ => {}
            }
        }
        self.emit_mirror();
    }

    /// The finger on the mirrored monitor lifts.
    fn mirror_up(&mut self, i: usize) {
        if self.mpointer {
            self.send(ToOverlay::PointerUp);
        } else {
            self.mpush(i, Self::release_ev());
        }
    }

    /// The overlay shows the mirror at a new place or zoom, or no longer shows it.
    /// Fingers on the mirrored monitor are lifted when the mirror closes or shows another
    /// monitor (the lift has to reach the old monitor's device).
    fn set_map(&mut self, map: Option<MirrorMap>) {
        let old = self.map.as_ref().map(|m| &m.output);
        let changed = old != map.as_ref().map(|m| &m.output);
        if old.is_some() && changed {
            self.release_mirror_fingers();
        }
        if let Some(m) = map.as_ref().filter(|m| !m.pointer) {
            if self.mirrors.get(&m.output, true).is_none() && changed {
                self.send(ToOverlay::MirrorNoTouch);
            }
        }
        self.map = map;
    }

    /// The shown monitor has a mirror device.
    /// Single touches on the shown monitor can be passed on: as the virtual pointer or
    /// through its mirror device.
    fn has_mirror_device(&mut self) -> bool {
        match &self.map {
            Some(m) if m.pointer => true,
            Some(m) => self.mirrors.get(&m.output.clone(), false).is_some(),
            None => false,
        }
    }

    fn hand_to_overlay(&mut self, i: usize) {
        self.slots[i].role = Role::Overlay;
        self.slots[i].buf.clear();
        self.send_touch(true, i);
    }

    /// A new finger while the overlay is open. Alone on the mirror's picture it waits
    /// whether a second one follows: then both pinch in the overlay, otherwise it goes to
    /// the mirrored monitor. Everything else belongs to the overlay.
    fn classify_open(&mut self, i: usize, pos: (f32, f32), now: Instant) {
        let others = |r: Role| (0..self.slots.len()).any(|j| j != i && self.slots[j].role == r);
        if others(Role::Mirror) {
            // One finger at a time on the mirrored monitor.
            self.slots[i].role = Role::Dead;
            self.slots[i].buf.clear();
            return;
        }
        if others(Role::MirrorWait) {
            for j in 0..self.slots.len() {
                if self.slots[j].role == Role::MirrorWait {
                    self.hand_to_overlay(j);
                }
            }
            self.hand_to_overlay(i);
            return;
        }
        let takes = self.map.as_ref().is_some_and(|m| m.takes(pos.0, pos.1));
        let on_picture = takes && !others(Role::Overlay) && self.has_mirror_device();
        if on_picture {
            let s = &mut self.slots[i];
            s.role = Role::MirrorWait;
            s.since = Some(now);
            s.buf.clear();
        } else {
            self.hand_to_overlay(i);
        }
    }

    fn send(&mut self, msg: ToOverlay) {
        let Some(c) = self.client.as_mut() else {
            return;
        };
        // Blocking with timeout: a line arrives completely or the client is disconnected.
        // (Non-blocking, half a line could get stuck.)
        if let Err(e) = c.write_all(format!("{msg}\n").as_bytes()) {
            eprintln!("Overlay not responding ({e}), connection closed.");
            self.drop_client();
        }
    }

    fn send_touch(&mut self, down: bool, i: usize) {
        let Some((x, y)) = self.pos(i) else { return };
        let slot = i as u32;
        self.send(if down {
            ToOverlay::Down { slot, x, y }
        } else {
            ToOverlay::Move { slot, x, y }
        });
        self.slots[i].dirty = false;
    }

    /// Normalized position of a finger once X and Y are known.
    fn pos(&self, i: usize) -> Option<(f32, f32)> {
        let (x, y) = (self.slots[i].x?, self.slots[i].y?);
        Some(self.geo.norm(x, y))
    }

    fn drop_client(&mut self) {
        self.client = None;
        self.rbuf.clear();
        self.hint = None;
        self.close_overlay();
    }

    /// A new client replaces the old one. An open overlay is closed first, otherwise
    /// all touches end up at an overlay that is not even visible.
    pub(crate) fn set_client(&mut self, s: UnixStream) {
        let Some(s) = prepare_client(s) else { return };
        if self.client.is_some() {
            self.drop_client();
        } else {
            self.close_overlay();
        }
        self.client = Some(s);
    }

    fn fire(cmd: &[String]) {
        if let Some((prog, rest)) = cmd.split_first() {
            // Non-blocking; a thread waits for the exit, otherwise zombies are left behind.
            match Command::new(prog).args(rest).spawn() {
                Ok(mut child) => {
                    std::thread::spawn(move || child.wait());
                }
                Err(e) => eprintln!("{prog}: {e}"),
            }
        }
    }

    /// Edge and fingers of a gesture; `None` if the mirror gesture is off.
    fn gesture_of(&self, t: Target) -> Option<(Edge, usize)> {
        match t {
            Target::Panel => Some((self.cfg.gesture.edge, self.cfg.gesture.fingers)),
            Target::Mirror => self.cfg.mirror_gesture(),
            Target::Pad => self.cfg.pad_gesture(),
            Target::Switcher => self.cfg.switcher_gesture(),
            Target::Custom(k) => self
                .gestures
                .shapes
                .get(k)
                .filter(|g| g.kind == GestureKind::Edge)
                .map(|g| (g.edge, usize::from(g.fingers))),
        }
    }

    /// All edge gestures: the overlay's own, then the custom ones. The switcher comes last:
    /// a custom gesture at its edge wins, so the switcher's default takes none away.
    fn edge_targets(&self) -> Vec<Target> {
        let mut t = vec![Target::Panel, Target::Mirror, Target::Pad];
        t.extend(
            (0..self.gestures.shapes.len())
                .filter(|&k| self.gestures.shapes[k].kind == GestureKind::Edge)
                .map(Target::Custom),
        );
        t.push(Target::Switcher);
        t
    }

    /// The gesture whose start zone contains `pos`. Where a corner overlaps an edge of the
    /// other gesture, the corner wins; otherwise the panel comes first, then the mirror.
    fn zone_at(&self, pos: (f32, f32), strip: f32) -> Option<Target> {
        let mut order = self.edge_targets();
        // Stable: corners first, otherwise the order above.
        order.sort_by_key(|&t| !self.gesture_of(t).is_some_and(|(e, _)| e.is_corner()));
        order.into_iter().find(|&t| {
            self.gesture_of(t)
                .is_some_and(|(e, _)| e.in_zone(pos.0, pos.1, strip))
        })
    }

    /// Progress of the running edge gesture for the overlay; custom ones have none.
    fn progress_msg(&self, p: f32) -> Option<ToOverlay> {
        match self.drag {
            Target::Panel => Some(ToOverlay::Progress(p)),
            Target::Mirror => Some(ToOverlay::MirrorProgress(p)),
            Target::Pad => Some(ToOverlay::PadProgress(p)),
            Target::Switcher => Some(ToOverlay::SwitcherProgress(p)),
            Target::Custom(_) => None,
        }
    }

    fn send_progress(&mut self, p: f32) {
        if let Some(m) = self.progress_msg(p) {
            self.send(m);
        }
    }

    // ---------- Mode changes ----------

    fn open_overlay(&mut self, target: Target) {
        // Cleanly release fingers still resting on the virtual device, otherwise they get stuck.
        // Discard waiting edge fingers, otherwise they would reach the applications after their
        // time window expires even though the overlay is open (opening from the tray).
        for i in 0..self.slots.len() {
            match self.slots[i].role {
                Role::Forward => {
                    self.push(i, Self::release_ev());
                    self.slots[i].role = Role::Dead;
                }
                Role::Candidate | Role::Gather | Role::Taken => {
                    self.slots[i].role = Role::Dead;
                    self.slots[i].buf.clear();
                }
                _ => {}
            }
        }
        self.group = None;
        self.mode = Mode::Active;
        self.progress = 1.0;
        self.update_hint();
        self.send(match target {
            Target::Panel | Target::Custom(_) => ToOverlay::Open,
            Target::Mirror => ToOverlay::OpenMirror,
            Target::Pad => ToOverlay::OpenPad,
            Target::Switcher => ToOverlay::OpenSwitcher,
        });
        Self::fire(&self.cfg.actions.on_open);
    }

    pub(crate) fn close_overlay(&mut self) {
        if self.mode != Mode::Active {
            return;
        }
        self.release_mirror_fingers();
        self.map = None;
        for s in &mut self.slots {
            if s.role == Role::Overlay {
                s.role = Role::Dead;
            }
        }
        self.mode = Mode::Normal;
        self.progress = 0.0;
        self.send(ToOverlay::Close);
        Self::fire(&self.cfg.actions.on_close);
    }

    /// The first lifted gesture finger ends the drag.
    fn gesture_finger_up(&mut self) {
        if self.mode != Mode::Dragging {
            return;
        }
        if let Target::Custom(_) = self.drag {
            // It already fired while moving; the other fingers are swallowed.
            self.cancel_drag();
            return;
        }
        let g = &self.cfg.gesture;
        let speed = if g.fling { self.speed() } else { 0.0 };
        let flung = self.progress >= FLING_MIN && speed >= FLING_SPEED;
        let pulled = self.progress >= g.open_threshold && speed > -FLING_SPEED;
        let open = (flung || pulled) && self.client.is_some();
        if open {
            self.swallow_gesture_fingers();
            self.open_overlay(self.drag);
        } else {
            self.cancel_drag();
        }
    }

    /// The gesture's fingers do nothing more until they are lifted.
    fn swallow_gesture_fingers(&mut self) {
        for s in &mut self.slots {
            if s.role == Role::Gesture {
                s.role = Role::Dead;
            }
        }
    }

    /// Ends a running gesture without opening anything: what was being pulled in goes back.
    fn cancel_drag(&mut self) {
        if self.mode != Mode::Dragging {
            return;
        }
        self.swallow_gesture_fingers();
        self.mode = Mode::Normal;
        self.progress = 0.0;
        self.send_progress(0.0);
    }

    /// Drag speed in progress per second (positive: into the screen).
    fn speed(&self) -> f32 {
        let (Some(&(t0, p0)), Some(&(t1, p1))) = (self.samples.front(), self.samples.back()) else {
            return 0.0;
        };
        let dt = t1.duration_since(t0).as_secs_f32();
        if dt < 0.01 {
            return 0.0; // too short for a reliable speed
        }
        (p1 - p0) / dt
    }

    /// After SYN_DROPPED or when the touchscreen is gone: discard state, release virtual
    /// fingers.
    pub(crate) fn reset(&mut self) {
        self.cancel_drag();
        for i in 0..self.slots.len() {
            match self.slots[i].role {
                Role::Forward => self.push(i, Self::release_ev()),
                Role::Mirror => self.mirror_up(i),
                _ => {}
            }
            self.slots[i] = Slot::default();
        }
        self.group = None;
        if self.mode == Mode::Active {
            self.close_overlay();
        }
        self.mode = Mode::Normal;
        self.progress = 0.0;
        self.update_hint();
    }

    /// Edge hint in the overlay: as long as a finger that touched down in the start zone
    /// still rests there (with some slack), even if it is already forwarded normally,
    /// and during the gesture (the overlay hides it when the panel comes in).
    /// This shows where the gesture starts and that the edge was recognized.
    fn update_hint(&mut self) {
        let g = &self.cfg.gesture;
        let slots = 0..self.slots.len();
        let want = match self.mode {
            Mode::Normal => slots
                .filter(|&i| {
                    let s = &self.slots[i];
                    s.edge
                        && s.target == Target::Panel
                        && matches!(s.role, Role::Candidate | Role::Forward)
                })
                .filter_map(|i| self.pos(i))
                .find(|&(x, y)| g.edge.in_zone(x, y, g.strip_width * 2.0)),
            Mode::Dragging if self.drag == Target::Panel => slots
                .filter(|&i| self.slots[i].role == Role::Gesture)
                .find_map(|i| self.pos(i)),
            Mode::Dragging => None,
            Mode::Active => None,
        };
        let changed = match (self.hint, want) {
            (Some(a), Some(b)) => (a.0 - b.0).abs() + (a.1 - b.1).abs() >= 0.005,
            (a, b) => a.is_some() != b.is_some(),
        };
        if changed {
            self.hint = want;
            self.send(match want {
                Some((x, y)) => ToOverlay::Hint { x, y },
                None => ToOverlay::HintOff,
            });
        }
    }

    // ---------- Custom gestures ----------

    /// New gestures from the overlay. A gesture running with the old ones ends.
    fn set_gestures(&mut self, g: Gestures) {
        if let Target::Custom(_) = self.drag {
            if self.mode == Mode::Dragging {
                self.gesture_finger_up();
            }
        }
        self.group_reject();
        self.gestures = g;
    }

    /// Tells the overlay that gesture `index` fired (`step` 0 the first time).
    fn fire_gesture(&mut self, index: usize, step: u32) {
        self.send(ToOverlay::Gesture {
            index: index as u32,
            step,
        });
    }

    /// The fingers of a custom edge gesture moved: fire for every step reached.
    fn custom_edge_moved(&mut self, k: usize) {
        let Some(&shape) = self.gestures.shapes.get(k) else {
            return;
        };
        let (starts, cur): (Vec<_>, Vec<_>) = (0..self.slots.len())
            .filter(|&i| self.slots[i].role == Role::Gesture)
            .filter_map(|i| Some((self.slots[i].start, self.pos(i)?)))
            .unzip();
        if starts.is_empty() {
            return;
        }
        let (along, _) = gestures::along(shape.dir, &starts, &cur);
        let reached = gestures::steps(&shape, along);
        while self.edge_steps < reached {
            self.fire_gesture(k, self.edge_steps);
            self.edge_steps += 1;
        }
    }

    /// A new finger away from the edges while custom gestures are set: it waits with
    /// the others that landed together.
    fn group_join(&mut self, i: usize, pos: (f32, f32), now: Instant) {
        let s = &mut self.slots[i];
        match &mut self.group {
            // The gesture already fired: more fingers are swallowed too.
            Some(g) if g.fired.is_some() => {
                s.role = Role::Dead;
                s.buf.clear();
            }
            Some(g) => {
                s.role = Role::Gather;
                g.members.push((i, pos));
            }
            None => {
                s.role = Role::Gather;
                self.group = Some(Group {
                    since: now,
                    members: vec![(i, pos)],
                    fired: None,
                });
            }
        }
    }

    /// Looks at the gathered fingers again (after a frame or a timeout).
    fn group_step(&mut self, now: Instant) {
        let Some(g) = &self.group else {
            return;
        };
        let starts: Vec<(f32, f32)> = g.members.iter().map(|m| m.1).collect();
        let cur: Vec<(f32, f32)> = g
            .members
            .iter()
            .map(|&(i, start)| self.pos(i).unwrap_or(start))
            .collect();
        if let Some((k, done)) = g.fired {
            // Repeats of a swipe while the fingers go on.
            let Some(shape) = self.gestures.shapes.get(k).copied() else {
                return;
            };
            if shape.kind != GestureKind::Swipe || shape.repeat <= 0.0 {
                return;
            }
            let reached = gestures::steps(&shape, gestures::along(shape.dir, &starts, &cur).0);
            for step in done..reached {
                self.fire_gesture(k, step);
            }
            if let Some(g) = &mut self.group {
                g.fired = Some((k, done.max(reached)));
            }
            return;
        }
        let gather = Duration::from_millis(self.gestures.gather_ms.into());
        let elapsed = now.saturating_duration_since(g.since);
        match gestures::decide(&self.gestures.shapes, &starts, &cur, elapsed, gather, false) {
            Outcome::Wait => {}
            Outcome::Fire(k) => self.group_fired(k),
            Outcome::Reject => self.group_reject(),
        }
    }

    /// Gesture `k` fired: its fingers are swallowed (their held back events dropped).
    fn group_fired(&mut self, k: usize) {
        let Some(g) = &mut self.group else {
            return;
        };
        g.fired = Some((k, 1));
        let members: Vec<usize> = g.members.iter().map(|m| m.0).collect();
        for i in members {
            let s = &mut self.slots[i];
            s.role = Role::Taken;
            s.buf.clear();
        }
        self.fire_gesture(k, 0);
    }

    /// No gesture: the gathered fingers go to the applications with everything they did.
    fn group_reject(&mut self) {
        let Some(g) = self.group.take() else {
            return;
        };
        for (i, _) in g.members {
            match self.slots[i].role {
                Role::Gather => {
                    self.slots[i].role = Role::Forward;
                    self.flush_buf(i);
                }
                Role::Taken => self.slots[i].role = Role::Dead,
                _ => {}
            }
        }
    }

    /// The first gathered finger is lifted: a tap, or nothing.
    fn group_lift(&mut self, i: usize, ev: InputEvent) {
        let Some(g) = &self.group else {
            return;
        };
        let starts: Vec<(f32, f32)> = g.members.iter().map(|m| m.1).collect();
        let cur: Vec<(f32, f32)> = g
            .members
            .iter()
            .map(|&(j, start)| self.pos(j).unwrap_or(start))
            .collect();
        let gather = Duration::from_millis(self.gestures.gather_ms.into());
        let elapsed = g.since.elapsed();
        match gestures::decide(&self.gestures.shapes, &starts, &cur, elapsed, gather, true) {
            Outcome::Fire(k) => {
                self.group_fired(k);
                self.group_leave(i);
            }
            Outcome::Wait | Outcome::Reject => {
                self.group_reject();
                // Its touch went on with the others; now it ends.
                self.push(i, ev);
            }
        }
    }

    /// A finger of a fired gesture is lifted.
    fn group_leave(&mut self, i: usize) {
        if let Some(g) = &mut self.group {
            g.members.retain(|m| m.0 != i);
            if g.members.is_empty() {
                self.group = None;
            }
        }
    }

    // ---------- Input ----------

    pub(crate) fn handle(&mut self, ev: InputEvent) -> io::Result<()> {
        match ev.event_type() {
            EventType::ABSOLUTE => self.on_abs(ev),
            EventType::SYNCHRONIZATION => match ev.code() {
                0 => self.on_syn()?,
                3 => {
                    self.reset();
                    self.emit()?;
                }
                _ => {}
            },
            _ => {}
        }
        Ok(())
    }

    fn on_abs(&mut self, ev: InputEvent) {
        let code = ev.code();
        if code == SLOT {
            self.cur = ev.value().clamp(0, self.slots.len() as i32 - 1) as usize;
            return;
        }
        let i = self.cur;
        if code == TRACKING_ID {
            if ev.value() >= 0 {
                // New ID without a preceding -1: the old contact has ended.
                if self.slots[i].role != Role::Idle {
                    self.on_release(i, Self::release_ev());
                }
                self.slots[i] = Slot {
                    role: Role::Pending,
                    ..Slot::default()
                };
                self.slots[i].buf.push(ev);
            } else {
                self.on_release(i, ev);
            }
            return;
        }
        if !is_mt(code) {
            return; // ABS_X/ABS_Y, BTN_TOUCH etc. are not forwarded
        }
        let v = ev.value();
        if code == POS_X {
            self.slots[i].x = Some(v);
            self.slots[i].dirty = true;
        }
        if code == POS_Y {
            self.slots[i].y = Some(v);
            self.slots[i].dirty = true;
        }
        match self.slots[i].role {
            Role::Pending | Role::Candidate | Role::Gather => self.slots[i].buf.push(ev),
            Role::Forward => self.push(i, ev),
            _ => {} // the others: not to the virtual device (mirror moves follow at SYN)
        }
    }

    fn on_release(&mut self, i: usize, ev: InputEvent) {
        match self.slots[i].role {
            // Short tap in the edge strip or similar: pass through completely as a normal touch.
            Role::Pending | Role::Candidate => {
                self.flush_buf(i);
                self.push(i, ev);
            }
            Role::Forward => self.push(i, ev),
            Role::Overlay => self.send(ToOverlay::Up { slot: i as u32 }),
            Role::Gather => self.group_lift(i, ev),
            Role::Taken => self.group_leave(i),
            Role::Gesture => self.gesture_finger_up(),
            // A tap on the mirror: down and up as separate frames.
            Role::MirrorWait => {
                self.mirror_down(i);
                if self.slots[i].role == Role::Mirror {
                    self.emit_mirror();
                    self.mirror_up(i);
                }
            }
            Role::Mirror => self.mirror_up(i),
            _ => {}
        }
        self.slots[i] = Slot::default();
    }

    fn on_syn(&mut self) -> io::Result<()> {
        let now = Instant::now();
        let n = self.slots.len();

        // 1. Classify new fingers as soon as their position is known.
        for i in 0..n {
            if self.slots[i].role != Role::Pending {
                continue;
            }
            let Some(pos) = self.pos(i) else { continue };
            match self.mode {
                Mode::Active => self.classify_open(i, pos, now),
                Mode::Dragging => {
                    self.slots[i].role = Role::Dead;
                    self.slots[i].buf.clear();
                }
                Mode::Normal => {
                    // Without an overlay there is nothing to open: forward immediately, without
                    // swallowing the edge gesture or waiting for more fingers.
                    let zone = self.zone_at(pos, self.cfg.gesture.strip_width);
                    if let (Some(target), true) = (zone, self.client.is_some()) {
                        let s = &mut self.slots[i];
                        s.role = Role::Candidate;
                        s.since = Some(now);
                        s.start = pos;
                        s.edge = true;
                        s.target = target;
                    } else if self.client.is_some() && gestures::anywhere(&self.gestures.shapes) {
                        self.group_join(i, pos, now);
                    } else {
                        self.slots[i].role = Role::Forward;
                        self.flush_buf(i);
                    }
                }
            }
        }

        // 1b. Edge fingers that leave the strip (with some slack) are normal touches;
        //     the buffer follows in full, no movement is lost.
        if self.mode == Mode::Normal {
            let zone = self.cfg.gesture.strip_width * 2.0;
            for i in 0..n {
                if self.slots[i].role != Role::Candidate {
                    continue;
                }
                let Some((edge, _)) = self.gesture_of(self.slots[i].target) else {
                    continue;
                };
                let left = self.pos(i).is_some_and(|(x, y)| !edge.in_zone(x, y, zone));
                if left {
                    self.slots[i].role = Role::Forward;
                    self.flush_buf(i);
                }
            }
        }

        // 2. Start the gesture when enough fingers are in the edge strip.
        for target in self.edge_targets() {
            if self.mode != Mode::Normal {
                break;
            }
            let Some((_, fingers)) = self.gesture_of(target) else {
                continue;
            };
            let cands: Vec<usize> = (0..n)
                .filter(|&i| {
                    self.slots[i].role == Role::Candidate && self.slots[i].target == target
                })
                .collect();
            if cands.len() >= fingers.min(n) {
                for i in cands {
                    let s = &mut self.slots[i];
                    s.role = Role::Gesture;
                    s.buf.clear();
                }
                self.mode = Mode::Dragging;
                self.drag = target;
                self.progress = 0.0;
                self.edge_steps = 0;
                self.samples.clear();
                self.send_progress(0.0);
            }
        }

        // 2b. Custom gestures: an edge one fires as it moves, gathered fingers are
        //     looked at again.
        if let (Mode::Dragging, Target::Custom(k)) = (self.mode, self.drag) {
            self.custom_edge_moved(k);
        }
        self.group_step(now);

        // 3. Update the drag progress (not for custom edge gestures, see 2b).
        let own = !matches!(self.drag, Target::Custom(_));
        if let (Mode::Dragging, Some((edge, _)), true) =
            (self.mode, self.gesture_of(self.drag), own)
        {
            let moved: Vec<f32> = (0..n)
                .filter(|&i| self.slots[i].role == Role::Gesture)
                .filter_map(|i| Some(edge.inward(self.slots[i].start, self.pos(i)?)))
                .collect();
            if !moved.is_empty() {
                let avg = moved.iter().sum::<f32>() / moved.len() as f32;
                let p = (avg / self.cfg.gesture.travel).clamp(0.0, 1.0);
                self.samples.push_back((now, p));
                while self.samples.len() > 2 && self.samples[0].0 + FLING_WINDOW < now {
                    self.samples.pop_front();
                }
                if (p - self.progress).abs() >= 0.005 {
                    self.progress = p;
                    self.send_progress(p);
                }
            }
        }

        self.update_hint();

        // 4. Touch movements to the overlay and the mirrored monitor.
        if self.mode == Mode::Active {
            for i in 0..n {
                if !self.slots[i].dirty {
                    continue;
                }
                match self.slots[i].role {
                    Role::Overlay => self.send_touch(false, i),
                    Role::Mirror => self.mirror_move(i),
                    _ => {}
                }
            }
        }

        self.emit()
    }

    /// When a waiting finger's time is up: edge fingers (`arm_window_ms`, 0 = never) and
    /// single fingers on the mirror.
    fn deadline(&self, s: &Slot) -> Option<Instant> {
        let window = match s.role {
            Role::Candidate if self.cfg.gesture.arm_window_ms > 0 => {
                Duration::from_millis(self.cfg.gesture.arm_window_ms)
            }
            Role::MirrorWait => MIRROR_WAIT,
            _ => return None,
        };
        Some(s.since? + window)
    }

    /// Waiting fingers whose time is up: edge fingers become normal touches, a single
    /// finger on the mirror goes to the mirrored monitor.
    pub(crate) fn check_timeouts(&mut self, now: Instant) -> io::Result<()> {
        for i in 0..self.slots.len() {
            if !self.deadline(&self.slots[i]).is_some_and(|t| now >= t) {
                continue;
            }
            match self.slots[i].role {
                Role::Candidate => {
                    self.slots[i].role = Role::Forward;
                    self.flush_buf(i);
                }
                Role::MirrorWait => self.mirror_down(i),
                _ => {}
            }
        }
        self.group_step(now);
        self.emit()
    }

    pub(crate) fn next_deadline(&self) -> Option<Duration> {
        let now = Instant::now();
        let group = self
            .group
            .as_ref()
            .filter(|g| g.fired.is_none())
            .map(|_| GROUP_TICK);
        self.slots
            .iter()
            .filter_map(|s| self.deadline(s))
            .map(|t| t.saturating_duration_since(now))
            .chain(group)
            .min()
    }

    pub(crate) fn read_client(&mut self) {
        let mut buf = [0u8; 256];
        let Some(c) = self.client.as_mut() else {
            return;
        };
        match c.read(&mut buf) {
            Ok(0) => self.drop_client(),
            Ok(n) => {
                for line in take_lines(&mut self.rbuf, &buf[..n]) {
                    self.on_client_line(&line);
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(_) => self.drop_client(),
        }
    }
}

impl<S: Sink> Router<S> {
    fn on_client_line(&mut self, line: &str) {
        match line.parse() {
            Ok(ToDaemon::Close) => self.close_overlay(),
            // Only from idle; a running gesture decides for itself.
            Ok(ToDaemon::Open) if self.mode == Mode::Normal => self.open_overlay(Target::Panel),
            Ok(ToDaemon::OpenMirror) if self.mode == Mode::Normal => {
                self.open_overlay(Target::Mirror)
            }
            Ok(ToDaemon::OpenPad) if self.mode == Mode::Normal => self.open_overlay(Target::Pad),
            Ok(ToDaemon::Open | ToDaemon::OpenMirror | ToDaemon::OpenPad) => {}
            Ok(ToDaemon::MirrorMap(map)) => self.set_map(map),
            Ok(ToDaemon::Reload) => self.reload = true,
            Ok(ToDaemon::Gestures(g)) => self.set_gestures(g),
            Err(e) => eprintln!("Overlay: {e}"),
        }
    }
}

/// Adds what was read to `rbuf` and takes the complete lines out. Lines can arrive in
/// pieces; the unfinished end stays for the next read.
pub(crate) fn take_lines(rbuf: &mut Vec<u8>, read: &[u8]) -> Vec<String> {
    rbuf.extend_from_slice(read);
    let mut lines = Vec::new();
    while let Some(end) = rbuf.iter().position(|&b| b == b'\n') {
        let line: Vec<u8> = rbuf.drain(..=end).collect();
        lines.push(String::from_utf8_lossy(&line).trim_end().to_string());
    }
    if rbuf.len() > MAX_LINE {
        eprintln!("Overlay: line too long, dropped.");
        rbuf.clear();
    }
    lines
}

/// Prepare the connection to the overlay. Reading only happens after POLLIN, so only
/// writing blocks, and that with a timeout.
pub(crate) fn prepare_client(s: UnixStream) -> Option<UnixStream> {
    match s
        .set_nonblocking(false)
        .and_then(|()| s.set_write_timeout(Some(CLIENT_WRITE_TIMEOUT)))
    {
        Ok(()) => Some(s),
        Err(e) => {
            eprintln!("Overlay connection: {e}");
            None
        }
    }
}

#[cfg(test)]
mod tests;
