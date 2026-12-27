//! Mirror view: shows another monitor fullscreen instead of the panel.

use super::{Overlay, Target};
use crate::config::Switch;
use crate::link::send_to_daemon;
use crate::mirror::{Picture, Request};
use crate::motion::{self, Ease, Fling};
use layer_shika::slint::{ComponentHandle, Image};
use layer_shika::slint_interpreter::Value;
use std::collections::{BTreeSet, VecDeque};
use std::time::{Duration, Instant};
use touchveil_common::{MirrorMap, ToDaemon, ToOverlay};

/// What keeps touches on the mirror from arriving at the shown monitor.
#[derive(Default)]
pub(super) struct Trouble {
    /// The daemon has no mirror device for the monitor shown now.
    no_device: bool,
    /// Monitors whose mirror device Hyprland did not bind.
    unbound: BTreeSet<String>,
    /// The virtual pointer cannot be used (pointer mode).
    no_pointer: bool,
}

impl Overlay {
    /// `direct`: opened by the mirror gesture or the tray instead of from the panel.
    /// `output`: this monitor (mirror widget with its own); otherwise the one shown last,
    /// or the first.
    pub(super) fn open_mirror(&mut self, direct: bool, output: Option<String>) {
        let m = &self.cfg.mirror;
        let last = self.mirror_output.clone().filter(|o| m.outputs.contains(o));
        let Some(output) = output.or(last).or_else(|| m.output.clone()) else {
            return; // config validation requires it for mirror widgets
        };
        self.close_overview();
        self.close_streams();
        self.close_volume();
        self.release_all();
        self.disarm_all();
        self.viewport.set_max_zoom(self.cfg.mirror.max_zoom);
        self.mirror_on = true;
        self.mirror_direct = direct;
        self.set("mirror-on", Value::Bool(true));
        self.show_output(output);
    }

    /// Starts capturing `output` and shows its name on the switch button.
    fn show_output(&mut self, output: String) {
        let m = &self.cfg.mirror;
        // The region belongs to [mirror] output; other monitors are shown whole.
        let region = m.region.filter(|_| m.output.as_ref() == Some(&output));
        let request = Request {
            output: output.clone(),
            region,
            cursor: m.cursor,
            fps: m.fps,
            dmabuf: m.dmabuf && self.gpu.is_some() && !self.gpu_failed,
            transform: m.transform,
        };
        self.set(
            "mirror-status",
            Value::String(format!("Waiting for {output} …").into()),
        );
        self.set("mirror-has-frame", Value::Bool(false));
        self.set("mirror-name", Value::String(output.clone().into()));
        self.mirror_trouble.no_device = false; // the daemon says so again
        self.mirror_output = Some(output);
        self.mirror_bar();
        self.mirror.start(request);
    }

    /// The daemon cannot pass touches on to the monitor shown now.
    pub(super) fn mirror_no_touch(&mut self) {
        self.mirror_trouble.no_device = true;
        self.touch_note_changed();
    }

    /// Hyprland bound the mirror device of `output`, or did not.
    pub(super) fn mirror_bound(&mut self, output: String, ok: bool) {
        let unbound = &mut self.mirror_trouble.unbound;
        let changed = if ok {
            unbound.remove(&output)
        } else {
            unbound.insert(output)
        };
        if changed {
            self.touch_note_changed();
        }
    }

    fn touch_note_changed(&self) {
        if self.mirror_on {
            self.mirror_bar();
        }
    }

    /// The note at the bottom of the mirror when touches do not arrive as they should.
    pub(super) fn touch_note(&self) -> String {
        let t = &self.mirror_trouble;
        let m = &self.cfg.mirror;
        let name = self.mirror_output.as_deref().unwrap_or_default();
        if m.input == crate::config::Input::Pointer {
            return if t.no_pointer {
                "View only: the virtual pointer does not work here.".into()
            } else {
                String::new()
            };
        }
        if t.no_device {
            format!("View only: no virtual touchscreen for {name} (see Troubleshooting).")
        } else if m.bind && t.unbound.contains(name) {
            format!(
                "Touches may land on another monitor: Hyprland did not bind them to {name} \
                 (see Troubleshooting)."
            )
        } else {
            String::new()
        }
    }

    /// Whether the virtual pointer works, as the last try showed.
    fn pointer_works(&mut self, ok: bool) {
        if self.mirror_trouble.no_pointer == ok {
            self.mirror_trouble.no_pointer = !ok;
            self.touch_note_changed();
        }
    }

    /// Shows the next (`step` 1) or previous (-1) monitor of `[mirror] outputs`.
    pub(super) fn switch_mirror(&mut self, step: i32) {
        if self.st.live.is_some() {
            self.st_switch(step);
            return;
        }
        let outputs = &self.cfg.mirror.outputs;
        if !self.mirror_on || outputs.len() < 2 || self.ws.live.is_some() {
            return;
        }
        let cur = self
            .mirror_output
            .as_ref()
            .and_then(|o| outputs.iter().position(|x| x == o))
            .unwrap_or(0);
        let next = (cur as i32 + step).rem_euclid(outputs.len() as i32) as usize;
        let output = outputs[next].clone();
        // Fingers on the old monitor are lifted there (the map names the new one).
        self.stop_motion();
        self.mirror_area = None;
        self.send_map();
        self.viewport.reset();
        self.apply_view();
        self.show_output(output);
    }

    /// Back to the panel. Does nothing if the mirror is not shown.
    pub(super) fn close_mirror(&mut self) {
        if !self.mirror_on {
            return;
        }
        self.stop_motion();
        self.sw_close();
        self.app_panel_gone();
        self.mirror_on = false;
        self.mirror.stop();
        if self.ws.live.take().is_some() {
            self.ws.menu = false;
            self.ws_want();
        }
        if self.st.live.is_some() {
            self.st_input_end();
            self.st.live = None;
            self.st.paused = false;
            self.st_want();
        }
        self.st_input_sync_shown();
        self.set("mirror-note", Value::String("".into()));
        self.mirror_area = None;
        self.send_map();
        if let Some(g) = &self.gpu {
            g.reset();
        }
        self.set("mirror-on", Value::Bool(false));
        self.set("mirror-has-frame", Value::Bool(false));
        // Drop the last frame so that it does not flash up on the next open.
        self.set("mirror-image", Value::Image(Image::default()));
    }

    pub(super) fn show_mirror_frame(&mut self) {
        let Some((frame, area)) = self.mirror.take() else {
            return;
        };
        if !self.mirror_on || self.ws.live.is_some() || self.st.live.is_some() {
            return;
        }
        self.show_picture(frame, area);
    }

    /// Shows a picture in the mirror view (`area`: what it shows of the monitor; `None`
    /// for the live view of a workspace, whose touches reach no monitor).
    pub(super) fn show_picture(&mut self, frame: Picture, area: crate::mirror::Area) {
        let (w, h) = frame.size();
        let size = (w as f32, h as f32);
        if size != self.viewport.source() {
            self.viewport.set_source(size);
            self.apply_view();
        }
        match frame {
            Picture::Pixels(f) => {
                self.set("mirror-image", Value::Image(Image::from_rgba8(f)));
                self.set("mirror-has-frame", Value::Bool(true));
            }
            // Shown by the rendering notifier at the next render.
            Picture::Gpu(d) => match &self.gpu {
                Some(g) => {
                    g.show(d);
                    self.ui.window().request_redraw();
                }
                None => self.gpu_failed("no rendering notifier".into()),
            },
        }
        self.mirror_area = area;
        self.send_map();
    }

    /// The GPU path does not work here: capture into shared memory again.
    pub(super) fn gpu_failed(&mut self, e: String) {
        if self.gpu_failed {
            return;
        }
        eprintln!("Mirror: DMA-BUF failed ({e}), using shared memory.");
        self.gpu_failed = true;
        if let (true, Some(o)) = (self.mirror_on, self.mirror_output.clone()) {
            self.show_output(o);
        }
    }

    pub(super) fn mirror_error(&mut self, e: String) {
        eprintln!("Mirror: {e}");
        if self.mirror_on {
            self.set("mirror-status", Value::String(e.into()));
            self.set("mirror-has-frame", Value::Bool(false));
        }
    }

    /// Shows the part of the picture that the viewport selects. The picture is clipped
    /// to whole source pixels and shifted by the rest, so panning at high zoom is smooth.
    pub(super) fn apply_view(&mut self) {
        let Some(p) = self.viewport.placement() else {
            return;
        };
        let (sw, sh) = self.viewport.source();
        let s = p.screen[2] / p.src[2];
        let (x0, y0) = (p.src[0].floor(), p.src[1].floor());
        let x1 = (p.src[0] + p.src[2]).ceil().min(sw);
        let y1 = (p.src[1] + p.src[3]).ceil().min(sh);
        let num = |v: f32| Value::Number(v.into());
        for (name, v) in [
            ("mirror-view-x", p.screen[0]),
            ("mirror-view-y", p.screen[1]),
            ("mirror-view-w", p.screen[2]),
            ("mirror-view-h", p.screen[3]),
            ("mirror-clip-x", x0),
            ("mirror-clip-y", y0),
            ("mirror-clip-w", x1 - x0),
            ("mirror-clip-h", y1 - y0),
            ("mirror-img-x", (x0 - p.src[0]) * s),
            ("mirror-img-y", (y0 - p.src[1]) * s),
            ("mirror-img-w", (x1 - x0) * s),
            ("mirror-img-h", (y1 - y0) * s),
        ] {
            self.set(name, num(v));
        }
        self.send_map();
    }

    /// Tells the daemon where the picture is and what it shows, so that single touches
    /// on it reach the mirrored monitor. Only sends changes.
    pub(super) fn send_map(&mut self) {
        let map = self.mirror_map();
        if map != self.sent_map {
            self.sent_map.clone_from(&map);
            send_to_daemon(&self.writer, ToDaemon::MirrorMap(map));
        }
    }

    fn mirror_map(&self) -> Option<MirrorMap> {
        // While the picture moves on its own, touches on it stop it (they go to the
        // overlay) instead of reaching the mirrored monitor at a moving place.
        let area = self
            .mirror_area
            .filter(|_| self.mirror_on && self.motion.is_none())?;
        let p = self.viewport.placement()?;
        let (w, h) = self.size;
        let (sw, sh) = self.viewport.source();
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let [ax, ay, aw, ah] = area;
        let b = self.mirror_buttons();
        Some(MirrorMap {
            output: self.mirror_output.clone()?,
            pointer: self.cfg.mirror.input == crate::config::Input::Pointer,
            screen: [
                p.screen[0] / w,
                p.screen[1] / h,
                p.screen[2] / w,
                p.screen[3] / h,
            ],
            target: [
                ax + p.src[0] / sw * aw,
                ay + p.src[1] / sh * ah,
                p.src[2] / sw * aw,
                p.src[3] / sh * ah,
            ],
            button: [b.x / w, b.y / h, b.w / w, b.h / h],
        })
    }

    /// Starts a pinch when two fingers are on the picture. The source point between
    /// them stays under their midpoint from now on.
    /// Pointer mode: the daemon passes a single finger on the picture on as a pointer.
    pub(super) fn pointer_event(&mut self, ev: ToOverlay) {
        if self.vpointer.is_none() {
            match crate::pointer::VirtualPointer::connect() {
                Ok(p) => self.vpointer = Some(p),
                Err(e) => {
                    eprintln!("{e}");
                    self.pointer_works(false);
                    return;
                }
            }
        }
        let (Some(p), Some(output)) = (self.vpointer.as_mut(), self.mirror_output.as_deref())
        else {
            return;
        };
        let r = match ev {
            ToOverlay::PointerDown { x, y } => p.down(output, x, y),
            ToOverlay::PointerMove { x, y } => p.moved(output, x, y),
            ToOverlay::PointerUp => p.up(),
            _ => Ok(()),
        };
        if let Err(e) = r {
            eprintln!("{e}");
            self.vpointer = None; // reconnect next time
            self.pointer_works(false);
        } else {
            self.pointer_works(true);
        }
    }

    /// Area of the mirror's buttons (✕ and, if shown, the switch and left buttons).
    fn mirror_buttons(&self) -> crate::layout::Rect {
        let c = self.layout.mirror_close;
        let s = if self.left_button_shown() {
            self.left_button()
        } else if self.switch_button_shown() {
            self.layout.mirror_switch
        } else {
            return c;
        };
        let (x0, y0) = (c.x.min(s.x), c.y.min(s.y));
        let (x1, y1) = ((c.x + c.w).max(s.x + s.w), (c.y + c.h).max(s.y + s.h));
        crate::layout::Rect {
            x: x0,
            y: y0,
            w: x1 - x0,
            h: y1 - y0,
        }
    }

    pub(super) fn switch_button_shown(&self) -> bool {
        let m = &self.cfg.mirror;
        if self.st_app_shown() {
            return false;
        }
        if let Some(p) = self.ws.live {
            return self.live_can_switch(p);
        }
        self.st.live.is_some() || (m.outputs.len() > 1 && m.switch.contains(&Switch::Button))
    }

    /// Fingers on the picture (slot, position).
    fn on_picture(&self) -> Vec<(u32, (f32, f32))> {
        self.touches
            .iter()
            .filter(|(_, t)| t.target == Target::Mirror)
            .map(|(&slot, t)| (slot, (t.x, t.y)))
            .collect()
    }

    /// A finger came down on the picture: with enough fingers a switch swipe starts,
    /// with two a pinch.
    pub(super) fn pinch_start(&mut self) {
        let fingers = self.on_picture();
        let m = &self.cfg.mirror;
        let can_swipe = (m.outputs.len() > 1
            && m.switch.contains(&Switch::Swipe)
            && self.ws.live.is_none()
            && self.st.live.is_none())
            || self.st_can_swipe();
        if can_swipe && fingers.len() >= m.switch_fingers as usize && self.swipe.is_none() {
            self.pinch = None;
            self.swipe = Some(Swipe {
                start: centroid_x(&fingers),
                done: false,
            });
            return;
        }
        if self.pinch.is_some() || self.swipe.is_some() {
            return;
        }
        let mut on_picture = fingers.into_iter();
        let (Some((a, pa)), Some((b, pb))) = (on_picture.next(), on_picture.next()) else {
            return;
        };
        let (mid, dist) = span(pa, pb);
        let Some(anchor) = self.viewport.to_source(mid.0, mid.1) else {
            return;
        };
        self.pinch = Some(Pinch {
            a,
            b,
            dist,
            mid,
            zoom: self.viewport.zoom(),
            anchor,
            live: false,
            started: Instant::now(),
            samples: VecDeque::new(),
        });
        // Two fingers catch the picture if it is still moving.
        self.stop_motion();
    }

    /// One of the two fingers moved: zoom by the change of their distance, and keep the
    /// anchor under their midpoint (that also moves the picture).
    pub(super) fn pinch_move(&mut self) {
        if let Some(sw) = &self.swipe {
            if sw.done {
                return;
            }
            let dx = centroid_x(&self.on_picture()) - sw.start;
            if dx.abs() >= SWIPE_SWITCH * self.size.0 {
                self.swipe.as_mut().unwrap().done = true;
                // Content follows the fingers: swiping left brings the next monitor.
                self.switch_mirror(if dx < 0.0 { 1 } else { -1 });
            }
            return;
        }
        let Some(p) = &self.pinch else {
            return;
        };
        let (Some(ta), Some(tb)) = (self.touches.get(&p.a), self.touches.get(&p.b)) else {
            return;
        };
        let (mid, dist) = span((ta.x, ta.y), (tb.x, tb.y));
        if !p.live {
            // Fingers that just landed wobble: wait until they really move, then start
            // from where they are now, so the picture does not jump.
            let moved = (mid.0 - p.mid.0).hypot(mid.1 - p.mid.1);
            if moved < PINCH_SLOP && (dist - p.dist).abs() < PINCH_SLOP {
                return;
            }
            let rubber = self.cfg.mirror.rubber_band;
            let free = if rubber {
                self.viewport.free_anchor(mid)
            } else {
                self.viewport
                    .to_source(mid.0, mid.1)
                    .map(|a| (self.viewport.zoom(), a))
            };
            let p = self.pinch.as_mut().unwrap();
            p.live = true;
            (p.dist, p.mid) = (dist, mid);
            if let Some((zoom, anchor)) = free {
                (p.zoom, p.anchor) = (zoom, anchor);
            }
            p.samples.push_back((Instant::now(), mid));
            return;
        }
        let now = Instant::now();
        let p = self.pinch.as_mut().unwrap();
        p.samples.push_back((now, mid));
        while p
            .samples
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > Duration::from_millis(200))
        {
            p.samples.pop_front();
        }
        let p = &*p;
        let zoom = p.zoom * dist.max(PINCH_MIN_DIST) / p.dist.max(PINCH_MIN_DIST);
        if self.cfg.mirror.rubber_band {
            // The free state has no limits, so it needs no starting over: the anchor
            // stays under the fingers, past the limits with resistance.
            let max = self.cfg.mirror.max_zoom;
            let zoom = zoom.clamp(0.25, max * 4.0);
            self.viewport.stretch_at(p.anchor, mid, zoom);
            self.apply_view();
            return;
        }
        self.viewport.zoom_at(p.anchor, mid, zoom);
        // Start over from here after every step. Without limits this changes nothing;
        // at a limit (smallest or largest zoom, edge of the window) it drops what the
        // fingers went too far, so turning back takes effect at once instead of after
        // a dead stretch, and nothing jumps.
        let anchor = self.viewport.to_source(mid.0, mid.1);
        let zoom = self.viewport.zoom();
        let p = self.pinch.as_mut().unwrap();
        (p.dist, p.mid, p.zoom) = (dist, mid, zoom);
        if let Some(a) = anchor {
            p.anchor = a;
        }
        self.apply_view();
    }

    /// A finger lifted. If it was part of the pinch, two other fingers may go on.
    pub(super) fn pinch_end(&mut self, slot: u32) {
        if self.swipe.is_some() {
            // The swipe ends when all its fingers are up; no pinch in between.
            if self.on_picture().is_empty() {
                self.swipe = None;
            }
            return;
        }
        if self
            .pinch
            .as_ref()
            .is_some_and(|p| p.a == slot || p.b == slot)
        {
            let p = self.pinch.take().unwrap();
            self.pinch_start();
            if self.pinch.is_none() {
                self.pinch_released(p);
            }
            return;
        }
        // A single finger that caught the picture lifted.
        if self.pinch.is_none() && self.motion.is_none() && self.on_picture().is_empty() {
            self.settle(None);
        }
    }

    /// The pinch ended (one of its fingers lifted): a tap, a fling, or the picture
    /// springs back into its limits.
    fn pinch_released(&mut self, p: Pinch) {
        let now = Instant::now();
        let m = &self.cfg.mirror;
        if !p.live && now.duration_since(p.started).as_secs_f32() <= motion::TAP_TIME {
            if m.double_tap_zoom > 0.0 && self.taps.tap(now, p.mid) {
                self.double_tap(p.mid);
            }
            return;
        }
        self.taps.clear();
        let z = self.viewport.zoom();
        let zoom_ok = z >= 1.0 - 1e-3 && z <= m.max_zoom + 1e-3;
        if m.fling && p.live && zoom_ok {
            let samples: Vec<_> = p
                .samples
                .iter()
                .map(|(t, at)| (t.duration_since(p.started).as_secs_f32(), *at))
                .collect();
            let v = motion::velocity(&samples, now.duration_since(p.started).as_secs_f32());
            if let (true, Some(corner)) = (
                v.0.hypot(v.1) >= motion::FLING_SPEED,
                self.viewport.free_corner(),
            ) {
                self.start_motion(Motion::Fling {
                    fling: Fling {
                        corner,
                        velocity: v,
                    },
                    last: now,
                });
                return;
            }
        }
        self.settle(Some(p.mid));
    }

    /// Zooms in at `at`, or back out to the whole picture if it is zoomed already.
    fn double_tap(&mut self, at: (f32, f32)) {
        let Some(from) = self.viewport.state() else {
            return;
        };
        let target = self
            .cfg
            .mirror
            .double_tap_zoom
            .min(self.cfg.mirror.max_zoom);
        let (to, home) = if from.0 > 1.01 || target <= 1.0 {
            (self.viewport.home(), true)
        } else {
            let mut v = self.viewport.clone();
            if let Some(anchor) = v.to_source(at.0, at.1) {
                v.zoom_at(anchor, at, target);
            }
            (v.state(), false)
        };
        if let Some(to) = to {
            self.start_motion(Motion::Ease {
                ease: Ease {
                    from,
                    to,
                    duration: DOUBLE_TAP_ZOOM,
                    home,
                },
                start: Instant::now(),
            });
        }
    }

    /// Springs back into the limits if the picture lies past them. `focus`: the window
    /// point that stays put while the zoom springs back (default: the middle).
    fn settle(&mut self, focus: Option<(f32, f32)>) {
        if !self.viewport.stretched() {
            return;
        }
        let focus = focus.unwrap_or_else(|| self.viewport.center());
        if let (Some(from), Some(to)) = (self.viewport.state(), self.viewport.rest(focus)) {
            self.start_motion(Motion::Ease {
                ease: Ease {
                    from,
                    to,
                    duration: SPRING_BACK,
                    home: false,
                },
                start: Instant::now(),
            });
        }
    }

    fn start_motion(&mut self, m: Motion) {
        self.motion = Some(m);
        self.motion_clock.start();
        self.send_map();
    }

    /// Stops the picture where it is (a finger caught it, or the view changes).
    pub(super) fn stop_motion(&mut self) {
        if self.motion.take().is_some() {
            self.motion_clock.stop();
            self.send_map();
        }
    }

    /// The next frame of the picture's own movement.
    pub(super) fn motion_frame(&mut self) {
        self.motion_clock.done();
        let Some(m) = self.motion.as_mut() else {
            self.motion_clock.stop();
            return;
        };
        let now = Instant::now();
        let over = match m {
            Motion::Ease { ease, start } => {
                let (state, done) = ease.at(now.duration_since(*start));
                self.viewport.set_state(state.0, state.1);
                if done && ease.home {
                    self.viewport.reset();
                }
                done
            }
            Motion::Fling { fling, last } => {
                let dt = now.duration_since(*last).as_secs_f32().min(0.05);
                *last = now;
                let outside = self.viewport.outside(fling.corner);
                let bounds = (!self.cfg.mirror.rubber_band)
                    .then(|| self.viewport.bounds(self.viewport.zoom()));
                let moving = fling.step(dt, outside, bounds);
                self.viewport.set_free_corner(fling.corner);
                !moving
            }
        };
        if over {
            self.motion = None;
            self.settle(None);
        }
        if self.motion.is_none() {
            self.motion_clock.stop();
        }
        self.apply_view();
    }
}

/// The picture moving on its own.
pub(super) enum Motion {
    /// Springing back, or the zoom of a double tap.
    Ease { ease: Ease, start: Instant },
    /// Gliding on after the fingers lifted.
    Fling { fling: Fling, last: Instant },
}

/// Duration of the zoom of a double tap.
const DOUBLE_TAP_ZOOM: Duration = Duration::from_millis(250);

/// Duration of springing back into the limits.
const SPRING_BACK: Duration = Duration::from_millis(300);

/// Several fingers swipe sideways to switch the monitor (once per swipe).
pub(super) struct Swipe {
    /// Average x of the fingers when the swipe started.
    start: f32,
    done: bool,
}

/// Swiped this part of the window width: switch.
const SWIPE_SWITCH: f32 = 0.15;

fn centroid_x(fingers: &[(u32, (f32, f32))]) -> f32 {
    fingers.iter().map(|(_, (x, _))| x).sum::<f32>() / fingers.len().max(1) as f32
}

/// Two fingers on the mirror's picture.
pub(super) struct Pinch {
    a: u32,
    b: u32,
    /// Distance of the fingers at the last step.
    dist: f32,
    /// Midpoint of the fingers at the last step.
    mid: (f32, f32),
    /// Zoom at the last step.
    zoom: f32,
    /// Source point that stays under the fingers' midpoint.
    anchor: (f32, f32),
    /// The fingers have moved beyond `PINCH_SLOP` since they came down.
    live: bool,
    /// When the fingers came down (a short pinch without movement is a tap).
    started: Instant,
    /// Recent midpoints, for the speed of a fling.
    samples: VecDeque<(Instant, (f32, f32))>,
}

/// Window pixels the fingers must move before a pinch zooms or pans.
const PINCH_SLOP: f32 = 8.0;

/// Finger distances below this count as this much, so that fingers landing close
/// together do not zoom wildly on tiny moves.
const PINCH_MIN_DIST: f32 = 48.0;

/// Midpoint and distance of two points (the distance at least 1 pixel).
fn span(a: (f32, f32), b: (f32, f32)) -> ((f32, f32), f32) {
    let mid = ((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0);
    let dist = (a.0 - b.0).hypot(a.1 - b.1).max(1.0);
    (mid, dist)
}
