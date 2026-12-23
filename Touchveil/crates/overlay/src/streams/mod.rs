//! Streams: live pictures that other programs send through PipeWire.
//!
//! Any PipeWire node that offers video (`media.class` `Video/Source` or
//! `Stream/Output/Video`) is a stream: a GStreamer pipeline ending in `pipewiresink`,
//! OBS's virtual camera, a v4l2loopback device fed by ffmpeg, a program using libfunnel or
//! pipewire-rs, a webcam. A thread with its own PipeWire connection lists them and
//! connects to the ones the event loop wants (`Want`): small previews of some, at most
//! `tile_fps` a second, and one in full size (the live view). Frames are converted to RGBA
//! on that thread (see `convert`) and handed over through one slot per stream: while the
//! event loop has not taken a frame, newer ones of that stream are dropped unconverted.
//!
//! While nothing is wanted, the connection is closed and the thread sleeps.

#[cfg(feature = "streams")]
pub mod convert;
#[cfg(feature = "streams")]
mod gpu;
#[cfg(feature = "streams")]
mod pw;

use crate::app::Msg;
use crate::mirror::Frame;
use layer_shika::calloop::channel::Sender;
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

#[cfg(feature = "streams")]
use pw::run;

/// Built without PipeWire: say so whenever the streams are wanted.
#[cfg(not(feature = "streams"))]
fn run(shared: &Arc<Shared>, tx: &Sender<Msg>) {
    loop {
        let mut w = shared.want.lock().unwrap();
        while !w.on {
            w = shared.wake.wait(w).unwrap();
        }
        let msg = "Touchveil was built without streams (cargo feature \"streams\").";
        if tx.send(Msg::Streams(Err(msg.into()))).is_err() {
            return;
        }
        while w.on {
            w = shared.wake.wait(w).unwrap();
        }
    }
}

/// A stream as the overlay lists it.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    /// PipeWire's id of the node; stays the same while the stream exists.
    pub id: u32,
    /// `node.name`.
    pub name: String,
    /// `node.description`, otherwise `media.name`, otherwise the name.
    pub title: String,
    /// The sending program (`application.name`), if it says.
    pub app: String,
    /// A real camera (not a v4l2loopback device).
    pub camera: bool,
    /// Where touches on the stream go (`touchveil.input`): the path of a Unix socket the
    /// sending program listens on, see `app/stream_input.rs`.
    pub input: Option<String>,
    /// Version of the touch protocol the program speaks (`touchveil.input.version`):
    /// 1 (default) or 2 (`hello`, `cancel`, `shown`, `hidden`).
    pub input_version: u8,
    /// A touch app (`touchveil.mode = app`): listed under "Touch apps", and shown
    /// fullscreen every finger goes straight to the program (no zoom, no waiting).
    pub touch_app: bool,
    /// The program asks to be shown (`touchveil.show = ask`): a dialog box asks whether to.
    pub ask: bool,
}

impl Source {
    /// Name or title matches a glob pattern (`*` and `?`).
    pub fn matches(&self, pattern: &str) -> bool {
        glob(pattern, &self.title) || glob(pattern, &self.name)
    }

    /// From a node's properties; `None` if the node offers no video.
    #[cfg_attr(not(feature = "streams"), allow(dead_code))]
    pub(crate) fn from_props<'a>(id: u32, get: impl Fn(&str) -> Option<&'a str>) -> Option<Self> {
        let class = get("media.class")?;
        if class != "Video/Source" && class != "Stream/Output/Video" {
            return None;
        }
        let name = get("node.name").unwrap_or_default().to_string();
        let title = get("node.description")
            .or_else(|| get("media.name"))
            .filter(|s| !s.is_empty())
            .unwrap_or(&name)
            .to_string();
        let app = get("application.name").unwrap_or_default().to_string();
        let v4l2 = get("api.v4l2.path").is_some() || get("device.api") == Some("v4l2");
        let loopback = get("api.v4l2.cap.driver").is_some_and(|d| d.contains("loopback"));
        let camera = (v4l2 && !loopback)
            || get("device.api") == Some("libcamera")
            || get("api.libcamera.location").is_some();
        let input = get("touchveil.input")
            .map(|s| s.strip_prefix("unix:").unwrap_or(s).to_string())
            .filter(|s| s.starts_with('/'));
        // Newer versions than this Touchveil knows get the newest it speaks.
        let input_version = get("touchveil.input.version")
            .and_then(|v| v.trim().parse::<u8>().ok())
            .map_or(1, |v| v.clamp(1, 3));
        let touch_app = get("touchveil.mode").is_some_and(|m| m.trim() == "app");
        let ask = get("touchveil.show").is_some_and(|m| m.trim() == "ask");
        Some(Source {
            id,
            name,
            title,
            app,
            camera,
            input,
            input_version,
            touch_app,
            ask,
        })
    }
}

/// `*` matches any run of characters, `?` one; case is ignored.
pub fn glob(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// What the event loop wants from the thread.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Want {
    /// Stay connected (list streams). Everything below needs it.
    pub on: bool,
    /// Streams to show as previews.
    pub thumbs: Vec<u32>,
    /// Largest preview (pixels).
    pub thumb_size: (u32, u32),
    /// Time between two previews of a stream.
    pub thumb_every: Duration,
    /// Stream shown in full size.
    pub live: Option<u32>,
    /// Time between two frames of the live view.
    pub live_every: Duration,
    /// Also take GPU buffers (DMA-BUF), imported on the GPU ([streams] dmabuf).
    pub dmabuf: bool,
}

#[derive(Default)]
pub(crate) struct Shared {
    pub(crate) want: Mutex<Want>,
    /// Wakes the thread while it sleeps (nothing wanted).
    pub(crate) wake: Condvar,
    /// Wakes the PipeWire loop while it runs.
    #[cfg(feature = "streams")]
    pub(crate) poke: Mutex<Option<pipewire::channel::Sender<()>>>,
    pub(crate) thumbs: Mutex<HashMap<u32, Frame>>,
    pub(crate) live: Mutex<Option<(u32, Frame)>>,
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
pub struct Streams {
    shared: Arc<Shared>,
}

impl Streams {
    pub fn spawn(tx: Sender<Msg>) -> Self {
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        std::thread::Builder::new()
            .name("streams".into())
            .spawn(move || run(&s, &tx))
            .expect("thread for streams");
        Self { shared }
    }

    /// Says what is wanted now. Only changes wake the thread.
    pub fn set(&self, want: Want) {
        let mut w = self.shared.want.lock().unwrap();
        if *w != want {
            if want.live != w.live {
                self.shared.live.lock().unwrap().take();
            }
            *w = want;
            drop(w);
            self.shared.poke();
        }
    }

    pub fn take_thumbs(&self) -> Vec<(u32, Frame)> {
        self.shared.thumbs.lock().unwrap().drain().collect()
    }

    pub fn take_live(&self) -> Option<(u32, Frame)> {
        self.shared.live.lock().unwrap().take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob("*", "anything"));
        assert!(glob("obs*", "OBS Virtual Camera"));
        assert!(glob("*cam?ra", "Integrated Camera"));
        assert!(!glob("obs", "OBS Virtual Camera"));
        assert!(glob("", ""));
        assert!(!glob("", "x"));
    }

    #[test]
    fn sources_from_node_properties() {
        let props = |kv: &'static [(&'static str, &'static str)]| {
            move |k: &str| kv.iter().find(|(key, _)| *key == k).map(|(_, v)| *v)
        };
        let gst = Source::from_props(
            7,
            props(&[
                ("media.class", "Video/Source"),
                ("node.name", "gst-launch-1.0"),
                ("node.description", "Test"),
            ]),
        )
        .unwrap();
        assert_eq!((gst.title.as_str(), gst.camera), ("Test", false));
        assert_eq!(gst.input, None);
        let touch = Source::from_props(
            11,
            props(&[
                ("media.class", "Video/Source"),
                ("touchveil.input", "unix:/run/user/1000/app.sock"),
            ]),
        )
        .unwrap();
        assert_eq!(touch.input.as_deref(), Some("/run/user/1000/app.sock"));
        let relative = Source::from_props(
            12,
            props(&[
                ("media.class", "Video/Source"),
                ("touchveil.input", "app.sock"),
            ]),
        )
        .unwrap();
        assert_eq!(relative.input, None);
        assert_eq!(
            (touch.input_version, touch.touch_app, touch.ask),
            (1, false, false)
        );
        let app = Source::from_props(
            13,
            props(&[
                ("media.class", "Video/Source"),
                ("touchveil.input", "unix:/run/user/1000/game.sock"),
                ("touchveil.input.version", "2"),
                ("touchveil.mode", "app"),
                ("touchveil.show", "ask"),
            ]),
        )
        .unwrap();
        assert_eq!((app.input_version, app.touch_app, app.ask), (2, true, true));
        assert!(gst.matches("te*") && gst.matches("gst-*") && !gst.matches("cam"));
        let cam = Source::from_props(
            8,
            props(&[
                ("media.class", "Video/Source"),
                ("node.name", "v4l2_input.pci"),
                ("api.v4l2.path", "/dev/video0"),
                ("api.v4l2.cap.driver", "uvcvideo"),
            ]),
        )
        .unwrap();
        assert!(cam.camera);
        assert_eq!(cam.title, "v4l2_input.pci");
        let loopback = Source::from_props(
            9,
            props(&[
                ("media.class", "Video/Source"),
                ("api.v4l2.path", "/dev/video10"),
                ("api.v4l2.cap.driver", "v4l2 loopback"),
            ]),
        )
        .unwrap();
        assert!(!loopback.camera);
        assert!(Source::from_props(10, props(&[("media.class", "Audio/Sink")])).is_none());
    }
}
