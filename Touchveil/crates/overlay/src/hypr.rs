//! Binds Touchveil's virtual touchscreens to their monitors in Hyprland: the normal one
//! to the touchscreen's monitor (`[overlay] bind_touchscreen`), so passed-on touches do
//! not land on another monitor, and the mirror devices to the mirrored monitors, so that
//! a single touch on the mirror lands there. No entry in Hyprland's config is needed.
//!
//! The daemon creates one virtual touchscreen per mirrored monitor ("Touchveil mirror
//! DP-1", in Hyprland "touchveil-mirror-dp-1"). This module sets that device's `output`
//! through Hyprland's socket: `eval hl.device({ name = …, output = … })` (Lua config,
//! Hyprland 0.57 and later), falling back to `keyword device[…]:output …` for older
//! versions. It also sets the device's `transform` to 0, so that a global
//! `input:touchdevice:transform` does not turn the mirror's touches. A config reload in
//! Hyprland drops such runtime settings, so a second thread listens for `configreloaded`
//! and binds again.
//!
//! It also sets the layer rule of the veil (`[overlay] veil_blur`): Hyprland blurs what lies
//! behind the overlay's surface wherever it is not almost transparent, so the open panel
//! sits in front of a frosted desktop.

use crate::app::Msg;
use layer_shika::calloop::channel::Sender;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use touchveil_common::{hypr_device_name, mirror_device_hypr_name, TOUCHSCREEN_DEVICE_NAME};

/// How long to wait before listening for reloads again after the connection dropped.
const RETRY: Duration = Duration::from_secs(5);

#[derive(Default)]
struct Wanted {
    /// Monitors whose mirror device should be bound.
    outputs: Vec<String>,
    /// Monitor of the touchscreen, for the normal virtual touchscreen.
    touchscreen: Option<String>,
    /// `bind_touchscreen` was turned off: undo the earlier binding once.
    unbind_touchscreen: bool,
    /// Blur behind the overlay (`None`: not decided yet, leave Hyprland alone).
    veil: Option<bool>,
    /// The bindings have to be (re)applied.
    dirty: bool,
}

pub struct Binder {
    wanted: Arc<Mutex<Wanted>>,
    worker: std::thread::Thread,
}

impl Binder {
    /// `None` outside of Hyprland. Tells `tx` for each mirror device whether it is bound.
    pub fn spawn(tx: Sender<Msg>) -> Option<Self> {
        let dir = socket_dir()?;
        let wanted = Arc::new(Mutex::new(Wanted::default()));
        let w = wanted.clone();
        let sock = dir.join(".socket.sock");
        let worker = std::thread::spawn(move || loop {
            std::thread::park();
            let (outputs, touchscreen, unbind, veil) = {
                let mut w = w.lock().unwrap();
                if !w.dirty {
                    continue;
                }
                w.dirty = false;
                let unbind = std::mem::take(&mut w.unbind_touchscreen);
                (w.outputs.clone(), w.touchscreen.clone(), unbind, w.veil)
            };
            let name = hypr_device_name(TOUCHSCREEN_DEVICE_NAME);
            match &touchscreen {
                Some(output) => {
                    bind(&sock, &name, output);
                }
                // An empty output means "not bound" to Hyprland.
                None if unbind => {
                    bind(&sock, &name, "");
                }
                None => {}
            }
            for output in &outputs {
                let name = mirror_device_hypr_name(output);
                let bound = bind(&sock, &name, output);
                let _ = tx.send(Msg::MirrorBound(output.clone(), bound));
                untransform(&sock, &name);
            }
            if let Some(on) = veil {
                set_veil(&sock, on);
            }
        })
        .thread()
        .clone();
        let (w, t) = (wanted.clone(), worker.clone());
        let events = dir.join(".socket2.sock");
        std::thread::spawn(move || listen_reloads(&events, &w, &t));
        Some(Self { wanted, worker })
    }

    /// The monitors whose mirror devices should be bound; binds when the list changed.
    pub fn set(&self, outputs: Vec<String>) {
        let mut w = self.wanted.lock().unwrap();
        if w.outputs != outputs {
            w.outputs = outputs;
            w.dirty = true;
            self.worker.unpark();
        }
    }

    /// Bind the normal virtual touchscreen to this monitor (`None`: not bound; a binding
    /// made before is undone).
    pub fn set_touchscreen(&self, output: Option<String>) {
        let mut w = self.wanted.lock().unwrap();
        if w.touchscreen != output {
            w.unbind_touchscreen = w.touchscreen.is_some() && output.is_none();
            w.touchscreen = output;
            w.dirty = true;
            self.worker.unpark();
        }
    }

    /// Blur behind the overlay on or off; applies when it changed.
    pub fn set_veil(&self, on: bool) {
        let mut w = self.wanted.lock().unwrap();
        if w.veil != Some(on) {
            w.veil = Some(on);
            w.dirty = true;
            self.worker.unpark();
        }
    }
}

/// `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE`
pub(crate) fn socket_dir() -> Option<PathBuf> {
    let sig = std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE")?;
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")?;
    Some(PathBuf::from(runtime).join("hypr").join(sig))
}

/// Binds again after every config reload of Hyprland.
fn listen_reloads(path: &PathBuf, wanted: &Mutex<Wanted>, worker: &std::thread::Thread) {
    loop {
        if let Ok(stream) = UnixStream::connect(path) {
            for line in BufReader::new(stream).lines() {
                let Ok(line) = line else { break };
                if line.starts_with("configreloaded>>") {
                    wanted.lock().unwrap().dirty = true;
                    worker.unpark();
                }
            }
        }
        std::thread::sleep(RETRY);
    }
}

/// Binds the device `name` (Hyprland's spelling) to the monitor `output`; returns whether
/// Hyprland took it.
fn bind(sock: &PathBuf, name: &str, output: &str) -> bool {
    let lua = format!(
        "eval hl.device({{ name = {}, output = {} }})",
        lua_string(name),
        lua_string(output)
    );
    let reply = match request(sock, &lua) {
        Ok(r) if r.trim() == "ok" => return true,
        Ok(r) => r,
        Err(e) => {
            eprintln!("Binding {name} to {output}: {e}");
            return false;
        }
    };
    // Hyprland before the Lua config.
    match request(sock, &format!("keyword device[{name}]:output {output}")) {
        Ok(r) if r.trim() == "ok" => return true,
        Ok(old) => eprintln!(
            "Binding {name} to {output} failed: {} / {}",
            reply.trim(),
            old.trim()
        ),
        Err(e) => eprintln!("Binding {name} to {output}: {e}"),
    }
    false
}

/// Sets the device's own `transform` to 0. Touches on the mirror already arrive in the
/// mirrored monitor's orientation; a global `input:touchdevice:transform` (meant for a
/// real touchscreen mounted turned) would otherwise turn them a second time.
fn untransform(sock: &PathBuf, name: &str) {
    let lua = format!(
        "eval hl.device({{ name = {}, transform = 0 }})",
        lua_string(name)
    );
    let reply = match request(sock, &lua) {
        Ok(r) if r.trim() == "ok" => return,
        Ok(r) => r,
        Err(e) => {
            eprintln!("Resetting the transform of {name}: {e}");
            return;
        }
    };
    match request(sock, &format!("keyword device[{name}]:transform 0")) {
        Ok(r) if r.trim() == "ok" => {}
        Ok(old) => eprintln!(
            "Resetting the transform of {name} failed: {} / {}",
            reply.trim(),
            old.trim()
        ),
        Err(e) => eprintln!("Resetting the transform of {name}: {e}"),
    }
}

/// Name of the layer rule; Hyprland reuses a named rule, so setting it again only updates it.
const VEIL_RULE: &str = "touchveil-veil";

/// The Lua call that turns the veil's blur on or off.
fn veil_lua(on: bool) -> String {
    format!(
        "eval hl.layer_rule({{ name = {}, enabled = {on}, match = {{ namespace = \"^touchveil$\" }}, \
         blur = true, ignore_alpha = 0.05 }})",
        lua_string(VEIL_RULE)
    )
}

fn set_veil(sock: &PathBuf, on: bool) {
    match request(sock, &veil_lua(on)) {
        Ok(r) if r.trim() == "ok" => {}
        // Hyprland before the Lua config (0.57): add the rule to the config yourself.
        Ok(r) => eprintln!("Veil blur (layer rule {VEIL_RULE}) failed: {}", r.trim()),
        Err(e) => eprintln!("Veil blur (layer rule {VEIL_RULE}): {e}"),
    }
}

/// One request on Hyprland's command socket; returns the reply.
pub(crate) fn request(sock: &PathBuf, cmd: &str) -> std::io::Result<String> {
    let mut s = UnixStream::connect(sock)?;
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    s.write_all(cmd.as_bytes())?;
    s.shutdown(Shutdown::Write)?;
    let mut reply = String::new();
    s.read_to_string(&mut reply)?;
    Ok(reply)
}

/// A Lua string literal.
pub(crate) fn lua_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("\\n"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lua_strings_are_quoted() {
        assert_eq!(lua_string("DP-1"), "\"DP-1\"");
        assert_eq!(lua_string("a\"b\\c"), "\"a\\\"b\\\\c\"");
    }

    #[test]
    fn veil_rule_matches_the_overlay() {
        let on = veil_lua(true);
        assert!(on.starts_with("eval hl.layer_rule({ name = \"touchveil-veil\", enabled = true,"));
        assert!(on.contains("namespace = \"^touchveil$\""));
        assert!(on.contains("blur = true"));
        assert!(veil_lua(false).contains("enabled = false"));
    }
}
