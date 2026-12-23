//! Volume: every app's playback volume (and the output devices) through PipeWire.
//!
//! A thread with its own PipeWire connection, only while the event loop wants it (the
//! volume panel or a `volume` widget in `master` mode is shown). It lists the audio
//! nodes: apps that play (`Stream/Output/Audio`), output devices (`Audio/Sink`) and,
//! for `[volume] inputs`, apps that record and microphones. Their volume and mute come
//! from each node's `Props` param, the default output from the `default` metadata.
//!
//! Setting a volume: an app's stream gets new `Props` right away (as pavucontrol does
//! through pipewire-pulse). A device goes through `wpctl`, so WirePlumber sets the
//! volume of the device's route (the hardware mixer) and keeps it, instead of a software
//! volume on top.
//!
//! Volumes here are on the cubic scale that wpctl and pavucontrol show (1.0 = 100 %);
//! PipeWire's `channelVolumes` are linear (the cube).

#[cfg(feature = "streams")]
mod pw;

use crate::app::Msg;
use layer_shika::calloop::channel::Sender;
use std::path::PathBuf;
use std::sync::{Arc, Condvar, Mutex};

#[cfg(feature = "streams")]
use pw::run;

/// Built without PipeWire: say so whenever the volume is wanted.
#[cfg(not(feature = "streams"))]
fn run(shared: &Arc<Shared>, tx: &Sender<Msg>) {
    loop {
        let mut w = shared.state.lock().unwrap();
        while !w.on {
            w = shared.wake.wait(w).unwrap();
        }
        let msg = "Touchveil was built without PipeWire (cargo feature \"streams\").";
        if tx.send(Msg::Volume(Err(msg.into()))).is_err() {
            return;
        }
        while w.on {
            w = shared.wake.wait(w).unwrap();
        }
    }
}

/// What kind of audio node a channel is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Class {
    /// An app that plays sound.
    App,
    /// An output device (speakers, headphones, HDMI).
    Output,
    /// An app that records.
    Recorder,
    /// A microphone or other input device.
    Input,
}

/// One volume the panel shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Channel {
    /// PipeWire's id of the node.
    pub id: u32,
    pub class: Class,
    /// The app (`application.name`) or the device (`node.description`).
    pub name: String,
    /// What an app plays (`media.name`), e.g. the title of a song or tab; may be empty.
    pub title: String,
    /// `node.name`, used for the default output and for `exclude`.
    pub node: String,
    /// Icon name or app id to look up (`application.icon-name`, the program's binary, …).
    pub icon_name: String,
    /// The icon's file, if one was found.
    pub icon: Option<PathBuf>,
    /// Cubic volume, 1.0 = 100 %; `None` until PipeWire has said.
    pub volume: Option<f32>,
    pub mute: bool,
    /// The default output (or input).
    pub default: bool,
    /// A device node (`device.id`): set through wpctl, see the module docs.
    pub device: bool,
}

impl Channel {
    /// From a node's properties; `None` if it is not an audio node the panel shows.
    #[cfg_attr(not(feature = "streams"), allow(dead_code))]
    pub(crate) fn from_props<'a>(id: u32, get: impl Fn(&str) -> Option<&'a str>) -> Option<Self> {
        let class = match get("media.class")? {
            "Stream/Output/Audio" => Class::App,
            "Audio/Sink" => Class::Output,
            "Stream/Input/Audio" => Class::Recorder,
            "Audio/Source" => Class::Input,
            _ => return None,
        };
        // Level meters (pavucontrol's "Peak detect") and our own nodes are not apps.
        if get("stream.monitor") == Some("true")
            || get("application.name") == Some("Touchveil")
            || get("node.name").is_some_and(|n| n.starts_with("touchveil"))
        {
            return None;
        }
        let node = get("node.name").unwrap_or_default().to_string();
        let nonempty = |k: &str| get(k).filter(|s| !s.trim().is_empty());
        let device_name = nonempty("node.description")
            .or_else(|| nonempty("node.nick"))
            .unwrap_or(&node);
        let (name, title) = match class {
            Class::App | Class::Recorder => {
                let name = nonempty("application.name")
                    .or_else(|| nonempty("application.process.binary"))
                    .or_else(|| nonempty("node.description"))
                    .unwrap_or(&node);
                let title = nonempty("media.name").filter(|t| *t != name).unwrap_or("");
                (name, title)
            }
            Class::Output | Class::Input => (device_name, ""),
        };
        let icon_name = match class {
            Class::App | Class::Recorder => nonempty("application.icon-name")
                .or_else(|| nonempty("application.id"))
                .or_else(|| nonempty("application.process.binary"))
                .or_else(|| nonempty("application.name"))
                .unwrap_or("")
                .to_string(),
            Class::Output | Class::Input => nonempty("device.icon-name").unwrap_or("").to_string(),
        };
        Some(Channel {
            id,
            class,
            name: name.to_string(),
            title: title.to_string(),
            node,
            icon_name,
            icon: None,
            volume: None,
            mute: false,
            default: false,
            device: get("device.id").is_some(),
        })
    }

    /// Name, title or node name matches a glob pattern (`*` and `?`).
    pub fn matches(&self, pattern: &str) -> bool {
        use crate::streams::glob;
        glob(pattern, &self.name) || glob(pattern, &self.title) || glob(pattern, &self.node)
    }
}

/// Cubic volume (as shown) from PipeWire's linear channel volumes: the loudest channel.
#[cfg_attr(not(feature = "streams"), allow(dead_code))]
pub(crate) fn cubic_of(linear: &[f32]) -> Option<f32> {
    let max = linear
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold(None, |m: Option<f32>, v| Some(m.map_or(v, |m| m.max(v))))?;
    Some(max.max(0.0).cbrt())
}

/// New linear channel volumes for cubic volume `v`: the balance between the channels
/// stays (all scale by the same factor); silent or unknown channels all get `v`.
#[cfg_attr(not(feature = "streams"), allow(dead_code))]
pub(crate) fn linear_for(old: &[f32], v: f32) -> Vec<f32> {
    let target = v.max(0.0).powi(3);
    let max = old.iter().copied().fold(0.0f32, f32::max);
    if old.is_empty() {
        return vec![target, target];
    }
    if max <= 1e-6 {
        return vec![target; old.len()];
    }
    old.iter().map(|&c| c / max * target).collect()
}

/// A change the event loop asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cmd {
    /// Cubic volume, 1.0 = 100 %.
    Volume(u32, f32),
    Mute(u32, bool),
}

#[derive(Default)]
pub(crate) struct State {
    /// Stay connected.
    pub(crate) on: bool,
    /// Changes not yet applied, oldest first.
    pub(crate) cmds: Vec<Cmd>,
}

#[derive(Default)]
pub(crate) struct Shared {
    pub(crate) state: Mutex<State>,
    /// Wakes the thread while it sleeps (nothing wanted).
    pub(crate) wake: Condvar,
    /// Wakes the PipeWire loop while it runs.
    #[cfg(feature = "streams")]
    pub(crate) poke: Mutex<Option<pipewire::channel::Sender<()>>>,
}

impl Shared {
    pub(crate) fn poke(&self) {
        self.wake.notify_all();
        #[cfg(feature = "streams")]
        if let Some(p) = &*self.poke.lock().unwrap() {
            let _ = p.send(());
        }
    }
}

/// Handle of the event loop on the thread.
pub struct Volume {
    shared: Arc<Shared>,
}

impl Volume {
    pub fn spawn(tx: Sender<Msg>) -> Self {
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        std::thread::Builder::new()
            .name("volume".into())
            .spawn(move || run(&s, &tx))
            .expect("thread for the volume");
        Self { shared }
    }

    /// Connects (`true`) or disconnects. Only changes wake the thread.
    pub fn set_on(&self, on: bool) {
        let mut s = self.shared.state.lock().unwrap();
        if s.on != on {
            s.on = on;
            if !on {
                s.cmds.clear();
            }
            drop(s);
            self.shared.poke();
        }
    }

    /// Asks for a change; a newer volume of the same node replaces one not yet applied.
    pub fn send(&self, cmd: Cmd) {
        let mut s = self.shared.state.lock().unwrap();
        if !s.on {
            return;
        }
        if let Cmd::Volume(id, _) = cmd {
            s.cmds
                .retain(|c| !matches!(c, Cmd::Volume(i, _) if *i == id));
        }
        s.cmds.push(cmd);
        drop(s);
        self.shared.poke();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn props(kv: &'static [(&'static str, &'static str)]) -> impl Fn(&str) -> Option<&'static str> {
        move |k: &str| kv.iter().find(|(key, _)| *key == k).map(|(_, v)| *v)
    }

    #[test]
    fn channels_from_node_properties() {
        let ff = Channel::from_props(
            40,
            props(&[
                ("media.class", "Stream/Output/Audio"),
                ("application.name", "Firefox"),
                ("application.process.binary", "firefox"),
                ("media.name", "Some video - YouTube"),
                ("node.name", "Firefox"),
            ]),
        )
        .unwrap();
        assert_eq!(ff.class, Class::App);
        assert_eq!(
            (ff.name.as_str(), ff.title.as_str()),
            ("Firefox", "Some video - YouTube")
        );
        assert_eq!(ff.icon_name, "firefox");
        assert!(!ff.device);
        assert!(ff.matches("fire*") && ff.matches("*youtube") && !ff.matches("spotify"));

        let sink = Channel::from_props(
            50,
            props(&[
                ("media.class", "Audio/Sink"),
                ("node.name", "alsa_output.pci-0000_00_1f.3.analog-stereo"),
                ("node.description", "Built-in Audio Analog Stereo"),
                ("device.id", "42"),
            ]),
        )
        .unwrap();
        assert_eq!(sink.class, Class::Output);
        assert_eq!(sink.name, "Built-in Audio Analog Stereo");
        assert!(sink.device);

        // Same title as the name: no second line.
        let same = Channel::from_props(
            41,
            props(&[
                ("media.class", "Stream/Output/Audio"),
                ("application.name", "mpv"),
                ("media.name", "mpv"),
            ]),
        )
        .unwrap();
        assert_eq!(same.title, "");

        for skip in [
            &[
                ("media.class", "Stream/Output/Audio"),
                ("stream.monitor", "true"),
            ][..],
            &[
                ("media.class", "Stream/Output/Audio"),
                ("application.name", "Touchveil"),
            ][..],
            &[("media.class", "Video/Source")][..],
            &[("node.name", "x")][..],
        ] {
            let get = |k: &str| skip.iter().find(|(key, _)| *key == k).map(|(_, v)| *v);
            assert!(Channel::from_props(1, get).is_none(), "{skip:?}");
        }
    }

    #[test]
    fn cubic_and_linear_volumes() {
        assert_eq!(cubic_of(&[]), None);
        assert!((cubic_of(&[0.125, 0.064]).unwrap() - 0.5).abs() < 1e-6);
        assert_eq!(cubic_of(&[0.0, 0.0]), Some(0.0));
        // Balance stays: the louder channel gets the volume, the other keeps its share.
        let l = linear_for(&[1.0, 0.5], 0.5);
        assert!((l[0] - 0.125).abs() < 1e-6 && (l[1] - 0.0625).abs() < 1e-6);
        assert_eq!(linear_for(&[0.0, 0.0], 1.0), vec![1.0, 1.0]);
        assert_eq!(linear_for(&[], 1.0), vec![1.0, 1.0]);
        assert!((cubic_of(&linear_for(&[0.3, 0.3], 0.73)).unwrap() - 0.73).abs() < 1e-5);
    }

    #[test]
    fn newer_volumes_replace_older_ones() {
        // Without the thread, so nothing takes the changes.
        let v = Volume {
            shared: Arc::default(),
        };
        v.send(Cmd::Volume(1, 0.5)); // not connected: dropped
        assert!(v.shared.state.lock().unwrap().cmds.is_empty());
        v.shared.state.lock().unwrap().on = true;
        v.send(Cmd::Volume(1, 0.5));
        v.send(Cmd::Mute(1, true));
        v.send(Cmd::Volume(2, 0.1));
        v.send(Cmd::Volume(1, 0.7));
        let cmds = v.shared.state.lock().unwrap().cmds.clone();
        assert_eq!(
            cmds,
            vec![Cmd::Mute(1, true), Cmd::Volume(2, 0.1), Cmd::Volume(1, 0.7)]
        );
    }
}
