//! Pointer mode of the mirror (`[mirror] input = "pointer"`): a single finger on the
//! picture moves a virtual pointer on the mirrored monitor and holds its left button,
//! instead of touching through a mirror device. For apps that ignore touch.
//!
//! Uses wlr-virtual-pointer (version 2: a pointer bound to one output, so absolute
//! positions cover exactly that monitor) on its own Wayland connection. The requests are
//! sent from the event loop; no events are needed after the setup.

use std::time::Instant;
use wayland_client::protocol::{wl_output, wl_pointer, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1 as manager_v1, zwlr_virtual_pointer_v1 as pointer_v1,
};

/// Linux input code of the left mouse button.
const BTN_LEFT: u32 = 0x110;
/// Range of absolute positions (the position is normalized times this).
const EXTENT: u32 = 65_535;

struct State {
    outputs: Vec<(wl_output::WlOutput, Option<String>)>,
    seat: Option<wl_seat::WlSeat>,
    manager: Option<(manager_v1::ZwlrVirtualPointerManagerV1, u32)>,
}

pub struct VirtualPointer {
    conn: Connection,
    _queue: EventQueue<State>,
    state: State,
    /// The pointer of the monitor used last.
    current: Option<(String, pointer_v1::ZwlrVirtualPointerV1)>,
    pressed: bool,
    start: Instant,
}

impl VirtualPointer {
    pub fn connect() -> Result<Self, String> {
        let err = |e: &dyn std::fmt::Display| format!("Virtual pointer: {e}");
        let conn = Connection::connect_to_env().map_err(|e| err(&e))?;
        let mut queue = conn.new_event_queue();
        conn.display().get_registry(&queue.handle(), ());
        let mut state = State {
            outputs: Vec::new(),
            seat: None,
            manager: None,
        };
        // Globals and binds, then the names of the outputs.
        for _ in 0..2 {
            queue.roundtrip(&mut state).map_err(|e| err(&e))?;
        }
        match &state.manager {
            None => return Err("The compositor does not support wlr-virtual-pointer.".into()),
            Some((_, v)) if *v < 2 => {
                return Err(
                    "The compositor's wlr-virtual-pointer is too old (needs version 2).".into(),
                )
            }
            _ => {}
        }
        if state.seat.is_none() {
            return Err("Virtual pointer: no seat.".into());
        }
        Ok(Self {
            conn,
            _queue: queue,
            state,
            current: None,
            pressed: false,
            start: Instant::now(),
        })
    }

    fn time(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    /// The pointer bound to `output`; a new one when the monitor changed.
    fn pointer_for(&mut self, output: &str) -> Result<&pointer_v1::ZwlrVirtualPointerV1, String> {
        if self.current.as_ref().is_none_or(|(o, _)| o != output) {
            if let Some((_, old)) = self.current.take() {
                old.destroy();
            }
            let out = self
                .state
                .outputs
                .iter()
                .find(|(_, n)| n.as_deref() == Some(output))
                .map(|(o, _)| o.clone())
                .ok_or_else(|| format!("Virtual pointer: monitor \"{output}\" not found."))?;
            let (manager, _) = self.state.manager.as_ref().unwrap();
            let seat = self.state.seat.as_ref();
            let p = manager.create_virtual_pointer_with_output(
                seat,
                Some(&out),
                &self._queue.handle(),
                (),
            );
            self.current = Some((output.to_string(), p));
        }
        Ok(&self.current.as_ref().unwrap().1)
    }

    fn motion(&mut self, output: &str, x: f32, y: f32) -> Result<(), String> {
        let time = self.time();
        let p = self.pointer_for(output)?;
        let pos = |v: f32| (v.clamp(0.0, 1.0) * EXTENT as f32).round() as u32;
        p.motion_absolute(time, pos(x), pos(y), EXTENT, EXTENT);
        p.frame();
        Ok(())
    }

    fn button(&mut self, output: &str, pressed: bool) -> Result<(), String> {
        let time = self.time();
        let state = if pressed {
            wl_pointer::ButtonState::Pressed
        } else {
            wl_pointer::ButtonState::Released
        };
        let p = self.pointer_for(output)?;
        p.button(time, BTN_LEFT, state);
        p.frame();
        self.pressed = pressed;
        Ok(())
    }

    fn flush(&self) -> Result<(), String> {
        self.conn
            .flush()
            .map_err(|e| format!("Virtual pointer: {e}"))
    }

    /// Moves to (x, y) on `output` (normalized) and presses the left button.
    pub fn down(&mut self, output: &str, x: f32, y: f32) -> Result<(), String> {
        self.motion(output, x, y)?;
        self.button(output, true)?;
        self.flush()
    }

    pub fn moved(&mut self, output: &str, x: f32, y: f32) -> Result<(), String> {
        self.motion(output, x, y)?;
        self.flush()
    }

    /// Releases the button (on the monitor it was pressed on).
    pub fn up(&mut self) -> Result<(), String> {
        let Some(output) = self.current.as_ref().map(|(o, _)| o.clone()) else {
            return Ok(());
        };
        if self.pressed {
            self.button(&output, false)?;
        }
        self.flush()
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
            }
            "wl_seat" if state.seat.is_none() => {
                state.seat = Some(registry.bind(name, 1, qh, ()));
            }
            "zwlr_virtual_pointer_manager_v1" => {
                let v = version.min(2);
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
        if let wl_output::Event::Name { name } = event {
            state.outputs[*idx].1 = Some(name);
        }
    }
}

wayland_client::delegate_noop!(State: ignore wl_seat::WlSeat);
wayland_client::delegate_noop!(State: ignore manager_v1::ZwlrVirtualPointerManagerV1);
wayland_client::delegate_noop!(State: ignore pointer_v1::ZwlrVirtualPointerV1);
