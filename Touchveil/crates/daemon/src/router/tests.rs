//! Tests of the state machine with a recording stand-in for the virtual device
//! and a socket pair as the overlay.

use super::*;

#[derive(Default)]
struct Recorder(Vec<Vec<InputEvent>>);

impl Sink for Recorder {
    fn emit(&mut self, events: &[InputEvent]) -> io::Result<()> {
        self.0.push(events.to_vec());
        Ok(())
    }
}

impl Recorder {
    fn has(&self, ty: EventType, code: u16, value: i32) -> bool {
        self.0
            .iter()
            .flatten()
            .any(|e| e.event_type() == ty && e.code() == code && e.value() == value)
    }
}

fn daemon() -> (Router<Recorder>, UnixStream) {
    daemon_with(crate::config::Edge::Right, 0)
}

fn daemon_with(edge: crate::config::Edge, rotate: u16) -> (Router<Recorder>, UnixStream) {
    let mut cfg = Config::default();
    cfg.gesture.edge = edge;
    daemon_cfg(cfg, rotate)
}

/// Panel on the right, mirror of "DP-1" with its gesture at `mirror_edge`
/// (`None`: the default, across from the panel).
fn daemon_mirror(mirror_edge: Option<crate::config::Edge>) -> (Router<Recorder>, UnixStream) {
    let mut cfg = Config::default();
    cfg.mirror.output = Some("DP-1".into());
    cfg.mirror.edge = mirror_edge;
    daemon_cfg(cfg, 0)
}

fn daemon_cfg(cfg: Config, rotate: u16) -> (Router<Recorder>, UnixStream) {
    let geo = Geo {
        x: (0, 1000),
        y: (0, 1000),
        rotate,
    };
    let (a, b) = UnixStream::pair().unwrap();
    a.set_nonblocking(true).unwrap();
    b.set_nonblocking(true).unwrap();
    // "BAD-1" stands for a monitor whose device cannot be created.
    let make: MakeMirror<Recorder> = Box::new(|output| match output {
        "BAD-1" => Err(io::Error::other("no uinput")),
        _ => Ok(Recorder::default()),
    });
    let mut d = Router::new(
        cfg,
        geo,
        Recorder::default(),
        MirrorDevices::new(make),
        10,
        0,
        Link::default(),
    );
    d.set_client(a);
    (d, b)
}

fn abs(d: &mut Router<Recorder>, code: u16, v: i32) {
    d.handle(InputEvent::new(EventType::ABSOLUTE.0, code, v))
        .unwrap();
}
fn syn(d: &mut Router<Recorder>) {
    d.handle(InputEvent::new(EventType::SYNCHRONIZATION.0, 0, 0))
        .unwrap();
}
fn down(d: &mut Router<Recorder>, slot: i32, id: i32, x: i32, y: i32) {
    abs(d, SLOT, slot);
    abs(d, TRACKING_ID, id);
    abs(d, POS_X, x);
    abs(d, POS_Y, y);
}
fn up(d: &mut Router<Recorder>, slot: i32) {
    abs(d, SLOT, slot);
    abs(d, TRACKING_ID, -1);
}
fn received(c: &mut UnixStream) -> String {
    let mut s = String::new();
    let mut buf = [0u8; 4096];
    while let Ok(n) = c.read(&mut buf) {
        if n == 0 {
            break;
        }
        s.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
    s
}

#[test]
fn normal_touch_is_forwarded() {
    let (mut d, _c) = daemon();
    down(&mut d, 0, 7, 500, 500);
    syn(&mut d);
    assert!(d.vdev.has(EventType::ABSOLUTE, TRACKING_ID, 7));
    assert!(d.vdev.has(EventType::ABSOLUTE, POS_X, 500));
    assert!(d.vdev.has(EventType::KEY, BTN_TOUCH, 1));
    up(&mut d, 0);
    syn(&mut d);
    assert!(d.vdev.has(EventType::ABSOLUTE, TRACKING_ID, -1));
    assert!(d.vdev.has(EventType::KEY, BTN_TOUCH, 0));
}

#[test]
fn edge_finger_is_forwarded_after_arm_window() {
    let (mut d, _c) = daemon();
    d.cfg.gesture.arm_window_ms = 90; // time window only when configured
    down(&mut d, 0, 1, 990, 500);
    syn(&mut d);
    assert!(d.vdev.0.is_empty(), "edge finger must be buffered first");
    d.check_timeouts(Instant::now() + Duration::from_secs(1))
        .unwrap();
    assert!(d.vdev.has(EventType::ABSOLUTE, TRACKING_ID, 1));
    assert!(d.vdev.has(EventType::KEY, BTN_TOUCH, 1));
}

#[test]
fn edge_swipe_opens_overlay_and_captures_touches() {
    let (mut d, mut c) = daemon();
    down(&mut d, 0, 1, 990, 400);
    down(&mut d, 1, 2, 985, 600);
    syn(&mut d);
    assert_eq!(d.mode, Mode::Dragging);
    abs(&mut d, SLOT, 0);
    abs(&mut d, POS_X, 600);
    abs(&mut d, SLOT, 1);
    abs(&mut d, POS_X, 600);
    syn(&mut d);
    up(&mut d, 0);
    up(&mut d, 1);
    syn(&mut d);
    assert_eq!(d.mode, Mode::Active);
    let msgs = received(&mut c);
    assert!(
        msgs.contains("progress 1.000") && msgs.contains("open"),
        "{msgs}"
    );

    down(&mut d, 0, 3, 500, 500);
    syn(&mut d);
    up(&mut d, 0);
    syn(&mut d);
    let msgs = received(&mut c);
    assert!(
        msgs.contains("down 0 0.5000 0.5000") && msgs.contains("up 0"),
        "{msgs}"
    );
    assert!(d.vdev.0.is_empty(), "nothing may go to the virtual device");

    c.write_all(b"close\n").unwrap();
    d.read_client();
    assert_eq!(d.mode, Mode::Normal);
    assert!(received(&mut c).contains("close"));
}

#[test]
fn short_edge_swipe_does_not_open() {
    let (mut d, mut c) = daemon();
    down(&mut d, 0, 1, 990, 400);
    down(&mut d, 1, 2, 985, 600);
    syn(&mut d);
    abs(&mut d, SLOT, 0);
    abs(&mut d, POS_X, 950);
    syn(&mut d);
    up(&mut d, 0);
    up(&mut d, 1);
    syn(&mut d);
    assert_eq!(d.mode, Mode::Normal);
    assert!(!received(&mut c).contains("open"));
    assert!(d.vdev.0.is_empty());
}

#[test]
fn forwarded_finger_is_released_when_overlay_opens() {
    let (mut d, _c) = daemon();
    down(&mut d, 2, 9, 300, 300);
    syn(&mut d);
    d.open_overlay(Target::Panel);
    d.emit().unwrap();
    assert!(d.vdev.has(EventType::ABSOLUTE, TRACKING_ID, -1));
    assert!(d.vdev.has(EventType::KEY, BTN_TOUCH, 0));
}

#[test]
fn new_client_closes_open_overlay() {
    let (mut d, _c) = daemon();
    d.open_overlay(Target::Panel);
    let (a, _b) = UnixStream::pair().unwrap();
    d.set_client(a);
    assert_eq!(d.mode, Mode::Normal);
}

#[test]
fn reused_slot_without_release_releases_old_contact() {
    let (mut d, _c) = daemon();
    down(&mut d, 0, 1, 500, 500);
    syn(&mut d);
    down(&mut d, 0, 2, 400, 400);
    syn(&mut d);
    assert!(d.vdev.has(EventType::ABSOLUTE, TRACKING_ID, -1));
    assert!(d.vdev.has(EventType::ABSOLUTE, TRACKING_ID, 2));
}

/// Touch down two fingers at `from`, drag to `to`, lift.
fn swipe(d: &mut Router<Recorder>, from: (i32, i32), to: (i32, i32)) {
    down(d, 0, 1, from.0, from.1);
    down(d, 1, 2, from.0, from.1 + 10);
    syn(d);
    for slot in 0..2 {
        abs(d, SLOT, slot);
        abs(d, POS_X, to.0);
        abs(d, POS_Y, to.1 + slot * 10);
    }
    syn(d);
    up(d, 0);
    up(d, 1);
    syn(d);
}

#[test]
fn corner_swipe_opens_in_both_directions() {
    // Top left, dragged vertically downwards
    let (mut d, _c) = daemon_with(crate::config::Edge::TopLeft, 0);
    swipe(&mut d, (20, 20), (20, 500));
    assert_eq!(d.mode, Mode::Active);
    // Top left, dragged horizontally to the right
    let (mut d, _c) = daemon_with(crate::config::Edge::TopLeft, 0);
    swipe(&mut d, (20, 20), (500, 20));
    assert_eq!(d.mode, Mode::Active);
    // Middle of the left edge is not a corner: forwarded normally
    let (mut d, _c) = daemon_with(crate::config::Edge::TopLeft, 0);
    swipe(&mut d, (20, 500), (500, 500));
    assert_eq!(d.mode, Mode::Normal);
    assert!(d.vdev.has(EventType::ABSOLUTE, TRACKING_ID, 1));
}

#[test]
fn bottom_edge_respects_rotation() {
    // Device rotated by 90 degrees: screen y is raw x, the bottom edge is at raw x = max.
    let (mut d, mut c) = daemon_with(crate::config::Edge::Bottom, 90);
    swipe(&mut d, (990, 500), (500, 500));
    assert_eq!(d.mode, Mode::Active);
    assert!(received(&mut c).contains("open"));
    // Without rotation the same flick would be at the right edge, so no match for "bottom".
    let (mut d, _c) = daemon_with(crate::config::Edge::Bottom, 0);
    swipe(&mut d, (990, 500), (500, 500));
    assert_eq!(d.mode, Mode::Normal);
}

#[test]
fn closing_frees_touchscreen_again() {
    let (mut d, mut c) = daemon();
    swipe(&mut d, (990, 400), (500, 400));
    assert_eq!(d.mode, Mode::Active);
    c.write_all(b"close\n").unwrap();
    d.read_client();
    assert_eq!(d.mode, Mode::Normal);
    d.vdev.0.clear();
    down(&mut d, 0, 7, 300, 300);
    syn(&mut d);
    assert!(
        d.vdev.has(EventType::ABSOLUTE, TRACKING_ID, 7),
        "touch must reach the applications again"
    );
    assert!(!received(&mut c).contains("down"));
}

#[test]
fn without_overlay_edge_swipes_reach_apps() {
    let (mut d, _c) = daemon();
    d.client = None;
    down(&mut d, 0, 1, 990, 400);
    down(&mut d, 1, 2, 985, 600);
    syn(&mut d);
    // Without an overlay: forwarded immediately, no gesture, no waiting
    assert_eq!(d.mode, Mode::Normal);
    assert!(d.vdev.has(EventType::ABSOLUTE, TRACKING_ID, 1));
    assert!(d.vdev.has(EventType::ABSOLUTE, TRACKING_ID, 2));
    assert_eq!(d.next_deadline(), None);
}

#[test]
fn unresponsive_overlay_is_dropped_and_touch_freed() {
    let (mut d, c) = daemon();
    d.open_overlay(Target::Panel);
    // Overlay no longer reads: let the send buffer fill up
    for i in 0..200_000 {
        d.send(ToOverlay::Move {
            slot: 0,
            x: 0.5,
            y: i as f32,
        });
        if d.client.is_none() {
            break;
        }
    }
    assert!(d.client.is_none(), "hanging overlay must be disconnected");
    assert_eq!(d.mode, Mode::Normal);
    drop(c);
}

#[test]
fn overlay_can_be_opened_from_tray() {
    let (mut d, mut c) = daemon();
    // An edge finger is currently waiting for more fingers
    down(&mut d, 0, 1, 990, 400);
    syn(&mut d);
    c.write_all(b"open\n").unwrap();
    d.read_client();
    assert_eq!(d.mode, Mode::Active);
    assert!(received(&mut c).contains("open"));
    // The waiting edge finger must not reach the applications later
    d.check_timeouts(Instant::now() + Duration::from_secs(1))
        .unwrap();
    assert!(!d.vdev.has(EventType::ABSOLUTE, TRACKING_ID, 1));
}

#[test]
fn open_request_during_gesture_is_ignored() {
    let (mut d, mut c) = daemon();
    down(&mut d, 0, 1, 990, 400);
    down(&mut d, 1, 2, 985, 600);
    syn(&mut d);
    assert_eq!(d.mode, Mode::Dragging);
    c.write_all(b"open\n").unwrap();
    d.read_client();
    assert_eq!(d.mode, Mode::Dragging);
}

#[test]
fn edge_finger_shows_hint_until_released() {
    let (mut d, mut c) = daemon();
    down(&mut d, 0, 1, 990, 500);
    syn(&mut d);
    assert!(received(&mut c).contains("hint 0.9900 0.5000"));

    // Even after the time window expires (normal touch) the hint stays as long as
    // the finger rests at the edge, and follows it.
    d.check_timeouts(Instant::now() + Duration::from_secs(1))
        .unwrap();
    abs(&mut d, POS_Y, 700);
    syn(&mut d);
    assert!(received(&mut c).contains("hint 0.9900 0.7000"));

    up(&mut d, 0);
    syn(&mut d);
    assert!(received(&mut c).contains("hint off"));
}

#[test]
fn hint_ends_when_finger_leaves_edge() {
    let (mut d, mut c) = daemon();
    down(&mut d, 0, 1, 990, 500);
    syn(&mut d);
    abs(&mut d, POS_X, 500);
    syn(&mut d);
    let msgs = received(&mut c);
    assert!(
        msgs.contains("hint 0.9900") && msgs.contains("hint off"),
        "{msgs}"
    );
}

#[test]
fn hint_stays_while_dragging_and_ends_when_overlay_opens() {
    let (mut d, mut c) = daemon();
    down(&mut d, 0, 1, 990, 400);
    syn(&mut d);
    down(&mut d, 1, 2, 985, 600);
    syn(&mut d);
    assert_eq!(d.mode, Mode::Dragging);
    for s in 0..2 {
        abs(&mut d, SLOT, s);
        abs(&mut d, POS_X, 900);
    }
    syn(&mut d);
    let msgs = received(&mut c);
    assert!(
        !msgs.contains("hint off"),
        "hint stays while dragging: {msgs}"
    );
    assert!(
        msgs.contains("hint 0.9000 0.4000"),
        "follows the finger: {msgs}"
    );

    for s in 0..2 {
        abs(&mut d, SLOT, s);
        abs(&mut d, POS_X, 600);
    }
    syn(&mut d);
    up(&mut d, 0);
    up(&mut d, 1);
    syn(&mut d);
    assert_eq!(d.mode, Mode::Active);
    let msgs = received(&mut c);
    let off = msgs.find("hint off").expect(&msgs);
    assert!(off < msgs.find("open").expect(&msgs), "{msgs}");
}

#[test]
fn one_finger_gesture_shows_hint() {
    let (mut d, mut c) = daemon();
    d.cfg.gesture.fingers = 1;
    down(&mut d, 0, 1, 990, 500);
    syn(&mut d);
    assert_eq!(d.mode, Mode::Dragging);
    assert!(received(&mut c).contains("hint 0.9900 0.5000"));
}

#[test]
fn edge_finger_waits_without_time_limit_until_it_leaves_the_edge() {
    let (mut d, _c) = daemon();
    down(&mut d, 0, 1, 990, 500);
    syn(&mut d);
    assert_eq!(d.next_deadline(), None);
    d.check_timeouts(Instant::now() + Duration::from_secs(60))
        .unwrap();
    assert!(
        d.vdev.0.is_empty(),
        "waits for more fingers without a timeout"
    );

    // Along the edge it stays a candidate ...
    abs(&mut d, POS_Y, 600);
    syn(&mut d);
    assert!(d.vdev.0.is_empty());
    // ... once it leaves the edge, it goes to the applications with its whole movement.
    abs(&mut d, POS_X, 800);
    syn(&mut d);
    assert!(d.vdev.has(EventType::ABSOLUTE, TRACKING_ID, 1));
    assert!(d.vdev.has(EventType::ABSOLUTE, POS_Y, 600));
    assert!(d.vdev.has(EventType::ABSOLUTE, POS_X, 800));

    // A second finger at the edge no longer starts a gesture with the first one.
    down(&mut d, 1, 2, 990, 300);
    syn(&mut d);
    assert_eq!(d.mode, Mode::Normal);
}

#[test]
fn second_finger_may_come_late() {
    let (mut d, _c) = daemon();
    down(&mut d, 0, 1, 990, 400);
    syn(&mut d);
    std::thread::sleep(Duration::from_millis(300));
    d.check_timeouts(Instant::now()).unwrap();
    down(&mut d, 1, 2, 985, 600);
    syn(&mut d);
    assert_eq!(d.mode, Mode::Dragging);
    assert!(d.vdev.0.is_empty(), "nothing may go to the applications");
}

#[test]
fn touch_away_from_edge_shows_no_hint() {
    let (mut d, mut c) = daemon();
    down(&mut d, 0, 1, 500, 500);
    syn(&mut d);
    up(&mut d, 0);
    syn(&mut d);
    assert!(!received(&mut c).contains("hint"));
}

/// Two fingers at the right edge, then `steps` moves of `dx` each with `pause` in between,
/// then lift. Returns whether the overlay is open.
fn flick(fling: bool, steps: i32, dx: i32, pause: Duration) -> bool {
    let (mut d, _c) = daemon();
    d.cfg.gesture.fling = fling;
    down(&mut d, 0, 1, 995, 400);
    down(&mut d, 1, 2, 995, 600);
    syn(&mut d);
    for k in 1..=steps {
        std::thread::sleep(pause);
        for s in 0..2 {
            abs(&mut d, SLOT, s);
            abs(&mut d, POS_X, 995 - k * dx);
        }
        syn(&mut d);
    }
    up(&mut d, 0);
    up(&mut d, 1);
    syn(&mut d);
    d.mode == Mode::Active
}

#[test]
fn quick_flick_opens_below_threshold() {
    // 3 x 40 = 120 units = 0.12 screen -> progress ~0.34 (< 0.5), in ~45 ms.
    // Stays above the flick threshold even with 4x longer pauses (busy CI).
    assert!(flick(true, 3, 40, Duration::from_millis(15)));
    // Without fling it stays closed.
    assert!(!flick(false, 3, 40, Duration::from_millis(15)));
}

#[test]
fn slow_drag_below_threshold_stays_closed() {
    // Same distance, but slow: below the flick speed
    assert!(!flick(true, 3, 30, Duration::from_millis(150)));
}

#[test]
fn flick_back_to_edge_cancels() {
    let (mut d, _c) = daemon();
    down(&mut d, 0, 1, 995, 400);
    down(&mut d, 1, 2, 995, 600);
    syn(&mut d);
    // drag far into the screen (above the threshold), this takes a while ...
    std::thread::sleep(Duration::from_millis(150));
    for s in 0..2 {
        abs(&mut d, SLOT, s);
        abs(&mut d, POS_X, 700);
    }
    syn(&mut d);
    // ... then flick quickly back to the edge, lift while still above the threshold
    for x in [740, 780, 810] {
        std::thread::sleep(Duration::from_millis(15));
        for s in 0..2 {
            abs(&mut d, SLOT, s);
            abs(&mut d, POS_X, x);
        }
        syn(&mut d);
    }
    assert!(
        d.progress >= 0.5,
        "still above the threshold: {}",
        d.progress
    );
    up(&mut d, 0);
    up(&mut d, 1);
    syn(&mut d);
    assert_eq!(d.mode, Mode::Normal);
}

#[test]
fn mirror_gesture_opens_the_mirror() {
    // Default: across from the panel, i.e. the left edge.
    let (mut d, mut c) = daemon_mirror(None);
    swipe(&mut d, (10, 400), (500, 400));
    assert_eq!(d.mode, Mode::Active);
    let msgs = received(&mut c);
    assert!(
        msgs.contains("mirror-progress 1.000") && msgs.contains("open mirror"),
        "{msgs}"
    );
    assert!(!msgs.contains("\nprogress"), "{msgs}");
    assert!(
        d.vdev.0.is_empty(),
        "the gesture must not reach the applications"
    );

    // The panel gesture still opens the panel.
    let (mut d, mut c) = daemon_mirror(None);
    swipe(&mut d, (990, 400), (500, 400));
    assert_eq!(d.mode, Mode::Active);
    let msgs = received(&mut c);
    assert!(
        msgs.contains("\nopen\n") || msgs.starts_with("open\n"),
        "{msgs}"
    );
    assert!(!msgs.contains("mirror"), "{msgs}");
}

#[test]
fn short_mirror_swipe_cancels() {
    let (mut d, mut c) = daemon_mirror(None);
    swipe(&mut d, (10, 400), (60, 400));
    assert_eq!(d.mode, Mode::Normal);
    let msgs = received(&mut c);
    assert!(msgs.ends_with("mirror-progress 0.000\n"), "{msgs}");
    assert!(!msgs.contains("open"), "{msgs}");
}

#[test]
fn without_mirror_output_the_other_edge_is_normal() {
    let (mut d, mut c) = daemon();
    swipe(&mut d, (10, 400), (500, 400));
    assert_eq!(d.mode, Mode::Normal);
    assert!(d.vdev.has(EventType::ABSOLUTE, TRACKING_ID, 1));
    assert!(!received(&mut c).contains("mirror"));
}

#[test]
fn button_trigger_turns_the_mirror_gesture_off() {
    let mut cfg = Config::default();
    cfg.mirror.output = Some("DP-1".into());
    cfg.mirror.trigger = crate::config::Trigger::Button;
    let (mut d, mut c) = daemon_cfg(cfg, 0);
    swipe(&mut d, (10, 400), (500, 400));
    assert_eq!(d.mode, Mode::Normal);
    assert!(!received(&mut c).contains("mirror"));

    // The tray can still open it.
    c.write_all(b"open mirror\n").unwrap();
    d.read_client();
    assert_eq!(d.mode, Mode::Active);
    assert!(received(&mut c).contains("open mirror"));
}

#[test]
fn mirror_corner_wins_over_the_panel_edge() {
    let (mut d, mut c) = daemon_mirror(Some(crate::config::Edge::TopRight));
    // In the top right corner: mirror.
    swipe(&mut d, (990, 20), (990, 500));
    assert_eq!(d.mode, Mode::Active);
    assert!(received(&mut c).contains("open mirror"));
    // Further down the right edge: panel.
    let (mut d, mut c) = daemon_mirror(Some(crate::config::Edge::TopRight));
    swipe(&mut d, (990, 500), (500, 500));
    assert_eq!(d.mode, Mode::Active);
    assert!(!received(&mut c).contains("mirror"));
}

// ---------- Touches on the mirror ----------

/// Picture in the middle half of the screen, showing the bottom right quarter of the
/// mirrored monitor; ✕ in the top right corner.
const MAP: &str = "mirror-map DP-1 touch 0.25 0 0.5 1 0.5 0.5 0.5 0.5 0.9 0 0.1 0.2\n";

/// Mirror open, with the picture placed as in [`MAP`].
fn mirror_open() -> (Router<Recorder>, UnixStream) {
    let (mut d, mut c) = daemon_mirror(None);
    d.open_overlay(Target::Mirror);
    c.write_all(MAP.as_bytes()).unwrap();
    d.read_client();
    assert!(d.map.is_some());
    received(&mut c);
    (d, c)
}

/// Mirror device of DP-1.
fn mdev(d: &Router<Recorder>) -> &Recorder {
    mdev_of(d, "DP-1")
}

fn mdev_of<'a>(d: &'a Router<Recorder>, output: &str) -> &'a Recorder {
    &d.mirrors.devs.iter().find(|(o, _)| o == output).unwrap().1
}

#[test]
fn single_finger_on_the_mirror_reaches_the_mirrored_monitor() {
    let (mut d, mut c) = mirror_open();
    down(&mut d, 0, 5, 500, 500);
    syn(&mut d);
    assert!(mdev(&d).0.is_empty(), "waits for a second finger first");
    d.check_timeouts(Instant::now() + Duration::from_secs(1))
        .unwrap();
    // Middle of the picture = middle of the shown quarter: 0.75 of the monitor.
    assert!(mdev(&d).has(EventType::ABSOLUTE, POS_X, 24575));
    assert!(mdev(&d).has(EventType::ABSOLUTE, POS_Y, 24575));
    assert!(mdev(&d).has(EventType::KEY, BTN_TOUCH, 1));
    // Right border of the picture = right border of the monitor.
    abs(&mut d, POS_X, 750);
    syn(&mut d);
    assert!(mdev(&d).has(EventType::ABSOLUTE, POS_X, MIRROR_MAX));
    up(&mut d, 0);
    syn(&mut d);
    assert!(mdev(&d).has(EventType::ABSOLUTE, TRACKING_ID, -1));
    assert!(mdev(&d).has(EventType::KEY, BTN_TOUCH, 0));
    assert!(
        d.vdev.0.is_empty(),
        "nothing reaches the touchscreen's own apps"
    );
    assert!(!received(&mut c).contains("down"));
}

#[test]
fn a_tap_on_the_mirror_is_a_tap_there() {
    let (mut d, _c) = mirror_open();
    down(&mut d, 0, 5, 500, 500);
    syn(&mut d);
    up(&mut d, 0);
    syn(&mut d);
    let frames = &mdev(&d).0;
    assert!(
        frames.len() >= 2,
        "down and up in separate frames: {frames:?}"
    );
    let has = |f: &Vec<InputEvent>, code: u16, v: i32| {
        f.iter().any(|e| e.code() == code && e.value() == v)
    };
    assert!(has(&frames[0], TRACKING_ID, 0) && has(&frames[0], BTN_TOUCH, 1));
    let last = frames.last().unwrap();
    assert!(has(last, TRACKING_ID, -1) && has(last, BTN_TOUCH, 0));
}

#[test]
fn two_fingers_on_the_mirror_pinch_in_the_overlay() {
    let (mut d, mut c) = mirror_open();
    down(&mut d, 0, 5, 450, 500);
    syn(&mut d);
    down(&mut d, 1, 6, 550, 500);
    syn(&mut d);
    d.check_timeouts(Instant::now() + Duration::from_secs(1))
        .unwrap();
    let msgs = received(&mut c);
    assert!(
        msgs.contains("down 0 ") && msgs.contains("down 1 "),
        "{msgs}"
    );
    assert!(mdev(&d).0.is_empty());
}

#[test]
fn touches_beside_the_picture_or_on_the_button_stay_in_the_overlay() {
    let (mut d, mut c) = mirror_open();
    down(&mut d, 0, 5, 100, 500); // in the bar beside the picture
    syn(&mut d);
    up(&mut d, 0);
    syn(&mut d);
    // The ✕ button overlaps the picture once zoomed in.
    c.write_all(b"mirror-map DP-1 touch 0 0 1 1 0 0 1 1 0.9 0 0.1 0.2\n")
        .unwrap();
    d.read_client();
    down(&mut d, 0, 6, 950, 50);
    syn(&mut d);
    let msgs = received(&mut c);
    assert!(
        msgs.contains("down 0 0.1000") && msgs.contains("down 0 0.9500"),
        "{msgs}"
    );
    assert!(mdev(&d).0.is_empty());
}

#[test]
fn leaving_the_mirror_lifts_its_finger() {
    let (mut d, mut c) = mirror_open();
    down(&mut d, 0, 5, 500, 500);
    syn(&mut d);
    d.check_timeouts(Instant::now() + Duration::from_secs(1))
        .unwrap();
    c.write_all(b"mirror-map off\n").unwrap();
    d.read_client();
    assert!(mdev(&d).has(EventType::ABSOLUTE, TRACKING_ID, -1));
    assert!(mdev(&d).has(EventType::KEY, BTN_TOUCH, 0));
    assert_eq!(d.slots[0].role, Role::Dead);
    // Closing the overlay forgets the map.
    let (mut d, _c) = mirror_open();
    d.close_overlay();
    assert!(d.map.is_none());
}

#[test]
fn lines_from_the_overlay_may_arrive_in_pieces() {
    let (mut d, mut c) = daemon_mirror(None);
    let (a, b) = MAP.split_at(20);
    c.write_all(a.as_bytes()).unwrap();
    d.read_client();
    assert!(d.map.is_none());
    c.write_all(b.as_bytes()).unwrap();
    d.read_client();
    assert!(d.map.is_some());
}

#[test]
fn each_monitor_has_its_own_mirror_device() {
    let (mut d, mut c) = mirror_open();
    down(&mut d, 0, 5, 500, 500);
    syn(&mut d);
    d.check_timeouts(Instant::now() + Duration::from_secs(1))
        .unwrap();
    assert!(mdev(&d).has(EventType::KEY, BTN_TOUCH, 1));
    // The mirror switches to another monitor: the finger is lifted on the first one, and
    // the new monitor gets its own device.
    c.write_all(b"mirror-map HDMI-A-1 touch 0 0 1 1 0 0 1 1 0.9 0 0.1 0.2\n")
        .unwrap();
    d.read_client();
    assert!(mdev(&d).has(EventType::ABSOLUTE, TRACKING_ID, -1));
    assert!(mdev(&d).has(EventType::KEY, BTN_TOUCH, 0));
    up(&mut d, 0);
    syn(&mut d);
    down(&mut d, 1, 6, 500, 500);
    syn(&mut d);
    d.check_timeouts(Instant::now() + Duration::from_secs(1))
        .unwrap();
    assert!(mdev_of(&d, "HDMI-A-1").has(EventType::ABSOLUTE, POS_X, 16384));
    assert_eq!(d.mirrors.devs.len(), 2);
}

#[test]
fn without_a_configured_mirror_the_shown_monitor_gets_a_device() {
    let (mut d, mut c) = daemon();
    assert!(d.mirrors.devs.is_empty());
    // E.g. a workspace that was moved to a monitor in the overview.
    d.open_overlay(Target::Panel);
    c.write_all(MAP.as_bytes()).unwrap();
    d.read_client();
    down(&mut d, 0, 5, 500, 500);
    syn(&mut d);
    d.check_timeouts(Instant::now() + Duration::from_secs(1))
        .unwrap();
    assert!(mdev(&d).has(EventType::KEY, BTN_TOUCH, 1));
    let sent = received(&mut c);
    assert!(!sent.contains("down 0 ") && !sent.contains("mirror-touch"));
}

#[test]
fn overlay_hears_when_touches_cannot_reach_the_monitor() {
    let (mut d, mut c) = daemon();
    d.open_overlay(Target::Panel);
    let map = MAP.replace("DP-1", "BAD-1");
    // Said once, not with every move of the picture.
    for _ in 0..3 {
        c.write_all(map.as_bytes()).unwrap();
        d.read_client();
    }
    down(&mut d, 0, 5, 500, 500);
    syn(&mut d);
    let sent = received(&mut c);
    assert_eq!(sent.matches("mirror-touch off").count(), 1, "{sent}");
    assert!(sent.contains("down 0 "), "the finger stays in the overlay");
}

#[test]
fn reload_turns_the_mirror_gesture_on() {
    let (mut d, mut c) = daemon();
    assert!(!d.wants_config());
    let mut cfg = Config::default();
    cfg.mirror.output = Some("DP-1".into());

    // Not while a finger may be starting a gesture.
    down(&mut d, 0, 1, 990, 400);
    syn(&mut d);
    c.write_all(b"reload\n").unwrap();
    d.read_client();
    assert!(!d.wants_config());
    up(&mut d, 0);
    syn(&mut d);
    assert!(d.wants_config());
    assert!(!d.wants_config(), "only once");

    d.set_config(cfg);
    assert_eq!(d.mirrors.devs.len(), 1);
    swipe(&mut d, (10, 400), (500, 400));
    assert!(received(&mut c).contains("mirror-progress"));
}

#[test]
fn pointer_mode_moves_the_overlays_virtual_pointer() {
    let (mut d, mut c) = daemon_mirror(None);
    d.open_overlay(Target::Mirror);
    c.write_all(MAP.replace(" touch ", " pointer ").as_bytes())
        .unwrap();
    d.read_client();
    received(&mut c);
    down(&mut d, 0, 5, 500, 500);
    syn(&mut d);
    d.check_timeouts(Instant::now() + Duration::from_secs(1))
        .unwrap();
    abs(&mut d, POS_X, 750);
    syn(&mut d);
    up(&mut d, 0);
    syn(&mut d);
    let msgs = received(&mut c);
    assert!(
        msgs.contains("pointer down 0.75000 0.75000")
            && msgs.contains("pointer move 1.00000 0.75000")
            && msgs.ends_with("pointer up\n"),
        "{msgs}"
    );
    // No mirror device is needed for that.
    assert!(d.mirrors.devs.iter().all(|(_, r)| r.0.is_empty()));
}

#[test]
fn pad_gesture_opens_the_scratchpad() {
    // Default: the first free edge, with the panel on the right that is the top.
    let (mut d, mut c) = daemon();
    swipe(&mut d, (500, 10), (500, 500));
    assert_eq!(d.mode, Mode::Active);
    let msgs = received(&mut c);
    assert!(
        msgs.contains("scratchpad-progress 1.000") && msgs.contains("open scratchpad"),
        "{msgs}"
    );
    assert!(
        d.vdev.0.is_empty(),
        "the gesture must not reach the applications"
    );

    // Turned off: the top edge is a normal edge again.
    let mut cfg = Config::default();
    cfg.scratchpad.gesture = false;
    let (mut d, mut c) = daemon_cfg(cfg, 0);
    swipe(&mut d, (500, 10), (500, 500));
    assert_eq!(d.mode, Mode::Normal);
    assert!(!received(&mut c).contains("scratchpad"));
}

#[test]
fn switcher_gesture_opens_the_switcher() {
    let (mut d, mut c) = daemon();
    swipe(&mut d, (500, 990), (500, 500));
    assert_eq!(d.mode, Mode::Active);
    let msgs = received(&mut c);
    assert!(
        msgs.contains("switcher-progress 1.000") && msgs.contains("open switcher"),
        "{msgs}"
    );
    assert!(
        d.vdev.0.is_empty(),
        "the gesture must not reach the applications"
    );

    // A custom gesture at the same edge wins.
    let (mut d, mut c) = daemon();
    set_gestures(&mut d, &mut c, &["edge,2,up,bottom,0.1,0,0"]);
    swipe(&mut d, (500, 990), (500, 500));
    let msgs = received(&mut c);
    assert!(
        msgs.contains("gesture 0 0") && !msgs.contains("switcher"),
        "{msgs}"
    );
}

#[test]
fn scratchpad_can_be_opened_from_tray() {
    let (mut d, mut c) = daemon();
    c.write_all(b"open scratchpad\n").unwrap();
    d.read_client();
    assert_eq!(d.mode, Mode::Active);
    assert!(received(&mut c).contains("open scratchpad"));
}

// ---------- Custom gestures ----------

/// Sends the overlay's gestures over the socket.
fn set_gestures(d: &mut Router<Recorder>, c: &mut UnixStream, shapes: &[&str]) {
    c.write_all(format!("gestures 60 {}\n", shapes.join(" ")).as_bytes())
        .unwrap();
    d.read_client();
}

/// Moves the fingers in `slots` by `dx`/`dy` from `base` (one finger 50 apart from the next).
fn move_all(d: &mut Router<Recorder>, slots: i32, base: (i32, i32), dx: i32, dy: i32) {
    for slot in 0..slots {
        abs(d, SLOT, slot);
        abs(d, POS_X, base.0 + slot * 50 + dx);
        abs(d, POS_Y, base.1 + dy);
    }
    syn(d);
}

fn fingers_down(d: &mut Router<Recorder>, n: i32, base: (i32, i32)) {
    for slot in 0..n {
        down(d, slot, slot + 1, base.0 + slot * 50, base.1);
    }
    syn(d);
}

fn fingers_up(d: &mut Router<Recorder>, n: i32) {
    for slot in 0..n {
        up(d, slot);
    }
    syn(d);
}

#[test]
fn gestures_arrive_from_the_overlay() {
    let (mut d, mut c) = daemon();
    set_gestures(
        &mut d,
        &mut c,
        &[
            "swipe,3,left,right,0.1500,500,0.0000",
            "edge,2,right,left,0.1500,500,0.1000",
        ],
    );
    assert_eq!(d.gestures.gather_ms, 60);
    assert_eq!(d.gestures.shapes.len(), 2);
    assert_eq!(d.gestures.shapes[1].kind, GestureKind::Edge);
}

#[test]
fn three_finger_swipe_fires_and_never_reaches_apps() {
    let (mut d, mut c) = daemon();
    set_gestures(&mut d, &mut c, &["swipe,3,left,right,0.1500,500,0.0000"]);
    fingers_down(&mut d, 3, (500, 500));
    assert!(d.vdev.0.is_empty(), "gathered fingers wait");
    move_all(&mut d, 3, (500, 500), -60, 0);
    assert!(!received(&mut c).contains("gesture "));
    move_all(&mut d, 3, (500, 500), -200, 0);
    assert!(received(&mut c).contains("gesture 0 0"));
    move_all(&mut d, 3, (500, 500), -400, 0);
    fingers_up(&mut d, 3);
    assert!(d.vdev.0.is_empty(), "{:?}", d.vdev.0);
    assert!(d.group.is_none());
    // The next touch is an ordinary one again.
    down(&mut d, 0, 9, 500, 500);
    syn(&mut d);
    d.check_timeouts(Instant::now() + Duration::from_millis(100))
        .unwrap();
    assert!(d.vdev.has(EventType::ABSOLUTE, TRACKING_ID, 9));
}

#[test]
fn a_finger_that_is_no_gesture_reaches_apps_with_everything_it_did() {
    let (mut d, mut c) = daemon();
    set_gestures(&mut d, &mut c, &["swipe,3,left,right,0.1500,500,0.0000"]);
    down(&mut d, 0, 5, 400, 400);
    syn(&mut d);
    abs(&mut d, POS_X, 420);
    syn(&mut d);
    assert!(d.vdev.0.is_empty());
    d.check_timeouts(Instant::now() + Duration::from_millis(100))
        .unwrap();
    assert!(d.vdev.has(EventType::ABSOLUTE, TRACKING_ID, 5));
    assert!(d.vdev.has(EventType::ABSOLUTE, POS_X, 400));
    assert!(d.vdev.has(EventType::ABSOLUTE, POS_X, 420));
    assert!(d.vdev.has(EventType::KEY, BTN_TOUCH, 1));
    up(&mut d, 0);
    syn(&mut d);
    assert!(d.vdev.has(EventType::ABSOLUTE, TRACKING_ID, -1));
    assert!(!received(&mut c).contains("gesture "));
}

#[test]
fn without_anywhere_gestures_touches_are_not_held_back() {
    let (mut d, mut c) = daemon();
    set_gestures(&mut d, &mut c, &["edge,2,right,left,0.1500,500,0.0000"]);
    down(&mut d, 0, 3, 500, 500);
    syn(&mut d);
    assert!(d.vdev.has(EventType::ABSOLUTE, TRACKING_ID, 3));
}

#[test]
fn a_quick_three_finger_tap_fires() {
    let (mut d, mut c) = daemon();
    set_gestures(&mut d, &mut c, &["tap,3,left,right,0.1500,500,0.0000"]);
    fingers_down(&mut d, 3, (500, 500));
    fingers_up(&mut d, 3);
    assert!(received(&mut c).contains("gesture 0 0"));
    assert!(d.vdev.0.is_empty(), "{:?}", d.vdev.0);
    assert!(d.group.is_none());
}

#[test]
fn a_four_finger_hold_fires_after_its_time() {
    let (mut d, mut c) = daemon();
    set_gestures(&mut d, &mut c, &["hold,4,left,right,0.1500,400,0.0000"]);
    fingers_down(&mut d, 4, (300, 500));
    let t = Instant::now();
    d.check_timeouts(t + Duration::from_millis(200)).unwrap();
    assert!(!received(&mut c).contains("gesture "));
    d.check_timeouts(t + Duration::from_millis(450)).unwrap();
    assert!(received(&mut c).contains("gesture 0 0"));
    fingers_up(&mut d, 4);
    assert!(d.vdev.0.is_empty());
}

#[test]
fn custom_edge_gesture_fires_and_repeats() {
    // Panel right, scratchpad top: the left edge is free.
    let (mut d, mut c) = daemon();
    set_gestures(&mut d, &mut c, &["edge,2,right,left,0.1500,500,0.1000"]);
    swipe(&mut d, (10, 500), (500, 500));
    let msgs = received(&mut c);
    for step in 0..4 {
        assert!(msgs.contains(&format!("gesture 0 {step}\n")), "{msgs}");
    }
    assert!(!msgs.contains("gesture 0 4"), "{msgs}");
    assert!(!msgs.contains("open"), "{msgs}");
    assert_eq!(d.mode, Mode::Normal);
    assert!(d.vdev.0.is_empty());
}

#[test]
fn a_dropped_touchscreen_puts_the_half_open_panel_back() {
    let (mut d, mut c) = daemon();
    down(&mut d, 0, 1, 990, 400);
    down(&mut d, 1, 2, 985, 600);
    syn(&mut d);
    for slot in 0..2 {
        abs(&mut d, SLOT, slot);
        abs(&mut d, POS_X, 800);
    }
    syn(&mut d);
    assert_eq!(d.mode, Mode::Dragging);
    received(&mut c);
    d.reset(); // unplugged, or SYN_DROPPED
    let got = received(&mut c);
    assert!(got.contains("progress 0.000\n"), "{got}");
    assert!(got.contains("hint off\n"), "{got}");
    assert_eq!(d.mode, Mode::Normal);
}

#[test]
fn gestures_outlive_the_touchscreen() {
    let (mut d, mut c) = daemon();
    set_gestures(&mut d, &mut c, &["swipe,3,left,right,0.1500,500,0.0000"]);
    let shapes = d.gestures.shapes.len();
    assert!(shapes > 0);
    d.reset();
    let link = d.into_link();
    assert!(link.client.is_some());
    assert_eq!(link.gestures.shapes.len(), shapes);
}
