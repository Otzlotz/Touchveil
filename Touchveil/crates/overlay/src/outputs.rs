//! Connector names of the monitors (e.g. "DP-3"), to pick the only monitor when none is
//! given and to list the available ones when the name is wrong. Also waits for the
//! monitor when it is not there yet, and notices when it goes away (hotplug).

use std::time::Duration;
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle};

/// Outputs by their registry name (global id), in the compositor's order.
#[derive(Default)]
struct State {
    outputs: Vec<(u32, Option<String>)>,
    /// Registry names of outputs that went away since the last look.
    removed: Vec<u32>,
}

impl State {
    fn names(&self) -> Vec<String> {
        self.outputs.iter().filter_map(|(_, n)| n.clone()).collect()
    }

    /// Registry name of the output called `name`, if it is (still) there.
    fn id_of(&self, name: &str) -> Option<u32> {
        self.outputs
            .iter()
            .find(|(_, n)| n.as_deref() == Some(name))
            .map(|(id, _)| *id)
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
                state.outputs.push((name, None));
            }
            wl_registry::Event::GlobalRemove { name } => {
                if let Some(i) = state.outputs.iter().position(|(id, _)| *id == name) {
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
        if let wl_output::Event::Name { name } = event {
            if let Some(o) = state.outputs.iter_mut().find(|(i, _)| i == id) {
                o.1 = Some(name);
            }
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

/// Picks the monitor like `choose`, but when it is not there (yet), waits until it is
/// plugged in instead of failing. Only an ambiguous choice is an error. Also returns the
/// connection it waited on, for [`on_removal`].
pub fn wait_for(wanted: Option<&str>) -> Result<(String, Watch), String> {
    let mut w = Watch::connect()?;
    let mut said = false;
    loop {
        let available = w.state.names();
        match choose(wanted, &available) {
            Ok(m) => return Ok((m, w)),
            Err(e) if missing(wanted, &available) => {
                if !said {
                    eprintln!("{e}. Waiting until it is plugged in.");
                    said = true;
                }
                w.next()?;
            }
            Err(e) => return Err(e),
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

/// The wanted monitor is simply not there (as opposed to an ambiguous choice).
fn missing(wanted: Option<&str>, available: &[String]) -> bool {
    match wanted {
        Some(w) => !available.iter().any(|a| a == w),
        None => available.is_empty(),
    }
}

/// How long the overlay waits after its monitor went away before starting over, so a
/// monitor that is only switched off and on again briefly is not raced.
pub const RESTART_DELAY: Duration = Duration::from_millis(500);

/// Picks the monitor: the one given explicitly, otherwise the only one available.
pub fn choose(wanted: Option<&str>, available: &[String]) -> Result<String, String> {
    let list = available.join(", ");
    match wanted {
        Some(w) if available.iter().any(|a| a == w) => Ok(w.to_string()),
        Some(w) => Err(format!("Monitor \"{w}\" does not exist. Available: {list}")),
        None => match available {
            [only] => Ok(only.clone()),
            [] => Err("No monitor found.".into()),
            _ => Err(format!(
                "Multiple monitors ({list}): choose with [overlay] monitor = \"...\" in config.toml \
                 or with --monitor which one the overlay appears on."
            )),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn choosing_a_monitor() {
        let one = vec!["eDP-1".to_string()];
        let two = vec!["eDP-1".to_string(), "DP-3".to_string()];
        assert_eq!(choose(None, &one), Ok("eDP-1".into()));
        assert_eq!(choose(Some("DP-3"), &two), Ok("DP-3".into()));
        assert!(choose(None, &two).unwrap_err().contains("eDP-1, DP-3"));
        assert!(choose(Some("HDMI-A-1"), &two)
            .unwrap_err()
            .contains("Available: eDP-1, DP-3"));
    }

    #[test]
    fn outputs_are_found_by_name() {
        let state = State {
            outputs: vec![
                (7, Some("eDP-1".into())),
                (9, None),
                (12, Some("DP-3".into())),
            ],
            removed: Vec::new(),
        };
        assert_eq!(state.names(), ["eDP-1", "DP-3"]);
        assert_eq!(state.id_of("DP-3"), Some(12));
        assert_eq!(state.id_of("HDMI-A-1"), None);
    }

    #[test]
    fn missing_or_ambiguous() {
        let two = vec!["eDP-1".to_string(), "DP-3".to_string()];
        assert!(missing(Some("HDMI-A-1"), &two));
        assert!(!missing(Some("DP-3"), &two));
        assert!(missing(None, &[]));
        assert!(
            !missing(None, &two),
            "several monitors without a choice is an error"
        );
    }
}
