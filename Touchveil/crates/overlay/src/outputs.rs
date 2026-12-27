//! Connector names of the monitors (e.g. "DP-3"), to pick one when none is given (the
//! only one, else the one that looks like the touchscreen) and to list the available ones when the name is wrong. Also waits for the
//! monitor when it is not there yet, and notices when it goes away (hotplug).

use evdev::{AbsoluteAxisCode, PropType};
use std::time::Duration;
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};

/// Width and height in millimeters.
type Size = (f64, f64);

#[derive(Clone, Debug, Default, PartialEq)]
struct Output {
    /// Registry name (global id).
    id: u32,
    name: Option<String>,
    /// Physical size, if the monitor reports one.
    size: Option<Size>,
}

/// The monitor the overlay goes to.
#[derive(Clone, Debug, PartialEq)]
pub struct Choice {
    pub name: String,
    /// Nothing tells whether this is the touchscreen.
    pub guessed: bool,
}

/// Outputs in the compositor's order.
#[derive(Default)]
struct State {
    outputs: Vec<Output>,
    /// Registry names of outputs that went away since the last look.
    removed: Vec<u32>,
}

impl State {
    /// Registry name of the output called `name`, if it is (still) there.
    fn id_of(&self, name: &str) -> Option<u32> {
        self.outputs
            .iter()
            .find(|o| o.name.as_deref() == Some(name))
            .map(|o| o.id)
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
        match event {
            // Names only exist from wl_output version 4 on.
            wl_registry::Event::Global {
                name,
                interface,
                version,
            } if interface == "wl_output" && version >= 4 => {
                registry.bind::<wl_output::WlOutput, _, _>(name, 4, qh, name);
                state.outputs.push(Output {
                    id: name,
                    ..Default::default()
                });
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(i) = state.outputs.iter().position(|o| o.id == name) {
                    state.outputs.remove(i);
                    state.removed.push(name);
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for State {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        id: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let Some(o) = state.outputs.iter_mut().find(|o| o.id == *id) else {
            return;
        };
        match event {
            wl_output::Event::Name { name } => o.name = Some(name),
            wl_output::Event::Geometry {
                physical_width: w,
                physical_height: h,
                ..
            } => o.size = (w > 0 && h > 0).then_some((w.into(), h.into())),
            _ => {}
        }
    }
}

/// Own connection to the compositor that follows the monitors.
pub struct Watch {
    queue: EventQueue<State>,
    state: State,
}

impl Watch {
    fn connect() -> Result<Self, String> {
        let conn = Connection::connect_to_env().map_err(|e| format!("Wayland: {e}"))?;
        let queue = conn.new_event_queue();
        conn.display().get_registry(&queue.handle(), ());
        let mut w = Watch {
            queue,
            state: State::default(),
        };
        w.settle()?;
        Ok(w)
    }

    /// Two roundtrips: new globals and their binds, then the name events of the outputs.
    fn settle(&mut self) -> Result<(), String> {
        for _ in 0..2 {
            self.queue
                .roundtrip(&mut self.state)
                .map_err(|e| format!("Wayland: {e}"))?;
        }
        Ok(())
    }

    /// Wait for the next change from the compositor.
    fn next(&mut self) -> Result<(), String> {
        self.queue
            .blocking_dispatch(&mut self.state)
            .map_err(|e| format!("Wayland: {e}"))?;
        self.settle()
    }
}

/// Names of all monitors, in the compositor's order.
pub fn names() -> Result<Vec<String>, String> {
    let w = Watch::connect()?;
    Ok(w.state.outputs.into_iter().filter_map(|o| o.name).collect())
}

/// Picks the monitor like `choose`, but when it is not there (yet), waits until it is
/// plugged in instead of failing and tells `waiting` why. Also returns the
/// connection it waited on, for [`on_removal`].
pub fn wait_for(wanted: Option<&str>, waiting: impl Fn(&str)) -> Result<(Choice, Watch), String> {
    let mut w = Watch::connect()?;
    let mut said = false;
    loop {
        match choose(wanted, &w.state.outputs, touch_size) {
            Ok(m) => return Ok((m, w)),
            Err(e) => {
                if !said {
                    eprintln!("{e}. Waiting until it is plugged in.");
                    waiting(&e);
                    said = true;
                }
                w.next()?;
            }
        }
    }
}

/// Calls `gone` once when the monitor `name` goes away (unplugged or turned off).
/// Runs on its own thread and keeps using the connection of [`wait_for`], so a monitor
/// that disappears right after the start is still noticed: its removal is either already
/// in the state or still queued on that connection.
pub fn on_removal(mut w: Watch, name: String, gone: impl FnOnce() + Send + 'static) {
    std::thread::spawn(move || {
        let Some(id) = w.state.id_of(&name) else {
            // Gone between the choice and now.
            gone();
            return;
        };
        loop {
            w.state.removed.clear();
            if w.next().is_err() {
                // The compositor is gone; the overlay ends with it anyway.
                return;
            }
            if w.state.removed.contains(&id) {
                gone();
                return;
            }
        }
    });
}

/// How long the overlay waits after its monitor went away before starting over, so a
/// monitor that is only switched off and on again briefly is not raced.
pub const RESTART_DELAY: Duration = Duration::from_millis(500);

/// How far the sizes of touchscreen and monitor may differ (the touch layer often reaches
/// a little over the picture).
const SIZE_TOLERANCE: f64 = 0.06;

/// Picks the monitor: the one given explicitly, otherwise the only one. With several, the
/// one as large as the touchscreen (`touch_size`), else the only built-in one, else the
/// first as a guess. An error means that it is not there (yet).
fn choose(
    wanted: Option<&str>,
    outputs: &[Output],
    touch_size: impl FnOnce() -> Option<Size>,
) -> Result<Choice, String> {
    let named: Vec<(&str, Option<Size>)> = outputs
        .iter()
        .filter_map(|o| Some((o.name.as_deref()?, o.size)))
        .collect();
    let names: Vec<&str> = named.iter().map(|(n, _)| *n).collect();
    let list = names.join(", ");
    let sure = |name: &str| {
        Ok(Choice {
            name: name.into(),
            guessed: false,
        })
    };
    if let Some(w) = wanted {
        if names.contains(&w) {
            return sure(w);
        }
        return Err(format!("Monitor \"{w}\" does not exist. Available: {list}"));
    }
    match names[..] {
        [] => return Err("No monitor found".into()),
        [only] => return sure(only),
        _ => {}
    }
    if let Some(touch) = touch_size() {
        let mut same = named
            .iter()
            .filter(|(_, size)| size.is_some_and(|s| same_size(s, touch)));
        if let (Some((name, _)), None) = (same.next(), same.next()) {
            eprintln!("Monitors: {list}. {name} is as large as the touchscreen.");
            return sure(name);
        }
    }
    let mut built_in = names.iter().filter(|n| is_built_in(n));
    if let (Some(name), None) = (built_in.next(), built_in.next()) {
        eprintln!("Monitors: {list}. {name} is the built-in one.");
        return sure(name);
    }
    eprintln!(
        "Monitors: {list}. Cannot tell which one is the touchscreen, using the first. \
         Choose with [overlay] monitor = \"...\" in config.toml or with --monitor."
    );
    Ok(Choice {
        name: names[0].into(),
        guessed: true,
    })
}

/// The panel of a laptop or tablet.
fn is_built_in(name: &str) -> bool {
    ["eDP-", "LVDS-", "DSI-"]
        .iter()
        .any(|p| name.starts_with(p))
}

/// Same size, turned by 90 degrees or not.
fn same_size(a: Size, b: Size) -> bool {
    let close = |x: f64, y: f64| (x - y).abs() <= SIZE_TOLERANCE * x.max(y);
    close(a.0.max(a.1), b.0.max(b.1)) && close(a.0.min(a.1), b.0.min(b.1))
}

/// Physical size of the touchscreen, if it reports one: of the daemon's virtual device,
/// which copies the touchscreen in use, else (daemon not running yet) of the only one.
fn touch_size() -> Option<Size> {
    let mut sizes = Vec::new();
    for (_, dev) in evdev::enumerate() {
        let is_touch = dev.properties().contains(PropType::DIRECT)
            && dev
                .supported_absolute_axes()
                .is_some_and(|a| a.contains(AbsoluteAxisCode::ABS_MT_POSITION_X));
        let name = dev.name().unwrap_or("");
        if !is_touch || name.starts_with(touchveil_common::MIRROR_DEVICE_PREFIX) {
            continue;
        }
        let size = dev.get_abs_state().ok().and_then(|abs| {
            let length = |axis: AbsoluteAxisCode| {
                let a = abs[axis.0 as usize];
                axis_mm(a.minimum, a.maximum, a.resolution)
            };
            Some((
                length(AbsoluteAxisCode::ABS_MT_POSITION_X)?,
                length(AbsoluteAxisCode::ABS_MT_POSITION_Y)?,
            ))
        });
        if name == touchveil_common::TOUCHSCREEN_DEVICE_NAME {
            return size;
        }
        sizes.push(size);
    }
    match sizes[..] {
        [size] => size,
        _ => None,
    }
}

/// Length of a touch axis from its range and resolution (units per mm, 0: unknown).
fn axis_mm(min: i32, max: i32, resolution: i32) -> Option<f64> {
    (resolution > 0 && max > min).then(|| (f64::from(max) - f64::from(min)) / f64::from(resolution))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn out(id: u32, name: &str, size: Option<Size>) -> Output {
        Output {
            id,
            name: Some(name.into()),
            size,
        }
    }

    /// The name, and whether it is a guess.
    fn pick(wanted: Option<&str>, outputs: &[Output], touch: Option<Size>) -> (String, bool) {
        let c = choose(wanted, outputs, || touch).unwrap();
        (c.name, c.guessed)
    }

    #[test]
    fn choosing_a_monitor() {
        let one = [out(1, "DP-1", None)];
        let two = [out(1, "DP-1", None), out(2, "DP-3", None)];
        assert_eq!(pick(None, &one, None), ("DP-1".into(), false));
        assert_eq!(pick(Some("DP-3"), &two, None), ("DP-3".into(), false));
        assert!(choose(Some("HDMI-A-1"), &two, || None)
            .unwrap_err()
            .contains("Available: DP-1, DP-3"));
        assert!(choose(None, &[], || None).is_err());
    }

    #[test]
    fn default_with_several_monitors() {
        let big = Some((597.0, 336.0));
        let bar = Some((338.0, 95.0));
        let outputs = [
            out(1, "DP-1", big),
            out(2, "eDP-1", big),
            out(3, "DP-3", bar),
        ];
        // As large as the touchscreen, also turned; this beats the built-in one.
        assert_eq!(
            pick(None, &outputs, Some((340.0, 96.0))),
            ("DP-3".into(), false)
        );
        assert_eq!(
            pick(None, &outputs, Some((96.0, 340.0))),
            ("DP-3".into(), false)
        );
        // Two of that size, none, or an unknown size: the built-in one.
        for touch in [big, Some((100.0, 100.0)), None] {
            assert_eq!(pick(None, &outputs, touch), ("eDP-1".into(), false));
        }
        // Nothing to go by: the first, as a guess.
        let rest = [outputs[0].clone(), outputs[2].clone()];
        assert_eq!(pick(None, &rest, None), ("DP-1".into(), true));
    }

    #[test]
    fn touch_axis_length() {
        assert_eq!(axis_mm(0, 4000, 10), Some(400.0));
        assert_eq!(axis_mm(0, 4000, 0), None);
        assert_eq!(axis_mm(5, 5, 10), None);
    }

    #[test]
    fn outputs_are_found_by_name() {
        let state = State {
            outputs: vec![
                out(7, "eDP-1", None),
                Output {
                    id: 9,
                    ..Default::default()
                },
                out(12, "DP-3", None),
            ],
            removed: Vec::new(),
        };
        assert_eq!(state.id_of("DP-3"), Some(12));
        assert_eq!(state.id_of("HDMI-A-1"), None);
    }
}
