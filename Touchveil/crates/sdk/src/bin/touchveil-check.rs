//! Connection test for touch apps: checks step by step that a program on this machine
//! can show a picture on Touchveil's touchscreen and get its touches, and says what to
//! do where it fails.
//!
//!   touchveil-check [--quick] [--no-ask] [--timeout SECONDS] [--title NAME]
//!
//! 1. Touchveil runs (its overlay and daemon processes).
//! 2. PipeWire runs, and Touchveil watches it for streams.
//! 3. A test picture goes to Touchveil as a touch app (a PipeWire stream).
//!
//! `--quick` stops here (nothing to do on the touchscreen, the picture does not ask to
//! be shown). Otherwise:
//!
//! 4. Touchveil shows the picture (tap Show in its box) and connects: protocol version
//!    and the picture's size on the touchscreen.
//! 5. Touches arrive where they should: touch the four rings in the corners.
//! 6. Buttons work (protocol 3): tap the button Touchveil draws over the picture.
//!
//! Exit code 0 when every check passed, 1 when one failed, 2 for wrong arguments.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::{Duration, Instant};
use touchveil::{Button, Event, Options, Surface};

/// Size of the test picture.
const W: u32 = 640;
const H: u32 = 360;

/// The rings to touch (x, y from 0 to 1 on the picture) and their names.
const RINGS: [(f32, f32, &str); 4] = [
    (0.1, 0.15, "top left"),
    (0.9, 0.15, "top right"),
    (0.9, 0.85, "bottom right"),
    (0.1, 0.85, "bottom left"),
];

/// Radius of a ring on the picture in pixels.
const RING_R: f32 = 26.0;

/// A touch counts for a ring this close to it, as a share of the picture's height.
const HIT: f32 = 0.12;

/// The test button's id and rectangle.
const BUTTON: u32 = 1;
const BUTTON_RECT: [f32; 4] = [0.35, 0.38, 0.3, 0.24];

/// Process names (as in /proc/<pid>/comm, at most 15 characters).
const OVERLAY_COMM: &str = "touchveil-overl";
const DAEMON_COMM: &str = "touchveil-daemo";

/// How long Touchveil may take to say hello after it connected.
const HELLO_WAIT: Duration = Duration::from_secs(3);

struct Args {
    quick: bool,
    ask: bool,
    timeout: Duration,
    title: String,
}

fn usage() -> ! {
    eprintln!("usage: touchveil-check [--quick] [--no-ask] [--timeout SECONDS] [--title NAME]");
    std::process::exit(2);
}

fn parse_args() -> Args {
    let mut a = Args {
        quick: false,
        ask: true,
        timeout: Duration::from_secs(60),
        title: "Touchveil check".into(),
    };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--quick" => a.quick = true,
            "--no-ask" => a.ask = false,
            "--timeout" => {
                let s = args.next().and_then(|s| s.parse::<f32>().ok());
                match s {
                    Some(s) if s > 0.0 && s.is_finite() => a.timeout = Duration::from_secs_f32(s),
                    _ => usage(),
                }
            }
            "--title" => a.title = args.next().unwrap_or_else(|| usage()),
            "-h" | "--help" => {
                println!("usage: touchveil-check [--quick] [--no-ask] [--timeout SECONDS] [--title NAME]");
                println!(
                    "Checks that a touch app can show a picture on Touchveil and get its touches."
                );
                std::process::exit(0);
            }
            _ => usage(),
        }
    }
    a
}

/// Prints the results and counts the failures.
#[derive(Default)]
struct Report {
    failed: u32,
}

impl Report {
    fn ok(&self, what: &str) {
        println!("[ ok ] {what}");
    }

    fn fail(&mut self, what: &str, hint: &str) {
        self.failed += 1;
        println!("[FAIL] {what}");
        for line in hint.lines() {
            println!("       {line}");
        }
    }

    fn warn(&self, what: &str, hint: &str) {
        println!("[warn] {what}");
        for line in hint.lines() {
            println!("       {line}");
        }
    }

    fn skip(&self, what: &str) {
        println!("[skip] {what}");
    }

    fn todo(&self, what: &str) {
        println!("[ .. ] {what}");
    }

    /// Prints the summary and ends the program.
    fn finish(&self) -> ! {
        if self.failed == 0 {
            println!("All checks passed.");
            std::process::exit(0);
        }
        let s = if self.failed == 1 { "" } else { "s" };
        println!("{} check{s} failed.", self.failed);
        std::process::exit(1);
    }
}

/// Process ids whose name (`/proc/<pid>/comm`) is `comm`.
fn processes(comm: &str) -> Vec<u32> {
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    dir.filter_map(|e| e.ok()?.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| process_name(*pid).as_deref() == Some(comm))
        .collect()
}

fn process_name(pid: u32) -> Option<String> {
    let s = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    Some(s.trim_end().to_string())
}

/// What PipeWire knows about Touchveil.
enum PwState {
    /// PipeWire could not be reached.
    Down(String),
    /// Reached; whether a client of it is Touchveil's overlay.
    Up { touchveil: bool },
}

/// Asks PipeWire for its clients and looks for Touchveil's overlay among them.
fn pipewire_state(overlay_pids: &[u32]) -> PwState {
    use pipewire as pw;
    pw::init();
    let Ok(main) = pw::main_loop::MainLoopRc::new(None) else {
        return PwState::Down("no PipeWire main loop".into());
    };
    let Ok(context) = pw::context::ContextRc::new(&main, None) else {
        return PwState::Down("no PipeWire context".into());
    };
    let core = match context.connect_rc(None) {
        Ok(c) => c,
        Err(e) => return PwState::Down(e.to_string()),
    };
    let registry = match core.get_registry_rc() {
        Ok(r) => r,
        Err(e) => return PwState::Down(e.to_string()),
    };
    let found = Rc::new(Cell::new(false));
    let pids: Vec<String> = overlay_pids.iter().map(u32::to_string).collect();
    let _reg = registry
        .add_listener_local()
        .global({
            let found = found.clone();
            move |g| {
                if g.type_ != pw::types::ObjectType::Client {
                    return;
                }
                let Some(p) = g.props else {
                    return;
                };
                let binary = p.get("application.process.binary").unwrap_or_default();
                let pid = p
                    .get("pipewire.sec.pid")
                    .or_else(|| p.get("application.process.id"));
                if binary == "touchveil-overlay"
                    || pid.is_some_and(|pid| pids.iter().any(|p| p == pid))
                {
                    found.set(true);
                }
            }
        })
        .register();
    let done = Rc::new(Cell::new(false));
    let pending = match core.sync(0) {
        Ok(s) => s,
        Err(e) => return PwState::Down(e.to_string()),
    };
    let _core = core
        .add_listener_local()
        .done({
            let main = main.downgrade();
            let done = done.clone();
            move |id, seq| {
                if id == pw::core::PW_ID_CORE && seq == pending {
                    done.set(true);
                    if let Some(m) = main.upgrade() {
                        m.quit();
                    }
                }
            }
        })
        .register();
    // Never hang on a PipeWire that does not answer.
    let timer = main.loop_().add_timer({
        let main = main.downgrade();
        move |_| {
            if let Some(m) = main.upgrade() {
                m.quit();
            }
        }
    });
    let _ = timer.update_timer(Some(Duration::from_secs(3)), None);
    main.run();
    if !done.get() {
        return PwState::Down("PipeWire did not answer within 3 s".into());
    }
    PwState::Up {
        touchveil: found.get(),
    }
}

/// The test picture: rings to touch, fingers, and a flash when the button was pressed.
struct Picture {
    pixels: Vec<u8>,
    hit: [bool; 4],
    show_rings: bool,
    fingers: BTreeMap<u32, (f32, f32)>,
    pressed: bool,
}

impl Picture {
    fn new() -> Self {
        Self {
            pixels: vec![0; (W * H * 4) as usize],
            hit: [false; 4],
            show_rings: false,
            fingers: BTreeMap::new(),
            pressed: false,
        }
    }

    fn draw(&mut self) {
        let bg: [u8; 3] = if self.pressed {
            [30, 110, 60]
        } else {
            [24, 32, 52]
        };
        for (i, px) in self.pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let y = (i as u32 / W) as f32 / H as f32;
            let shade = 1.0 - 0.35 * y;
            px[0] = (bg[0] as f32 * shade) as u8;
            px[1] = (bg[1] as f32 * shade) as u8;
            px[2] = (bg[2] as f32 * shade) as u8;
            px[3] = 255;
        }
        // A frame around the picture shows where it ends.
        for x in 0..W {
            for t in 0..3 {
                self.put(x as f32, t as f32, [120, 140, 190]);
                self.put(x as f32, (H - 1 - t) as f32, [120, 140, 190]);
            }
        }
        for y in 0..H {
            for t in 0..3 {
                self.put(t as f32, y as f32, [120, 140, 190]);
                self.put((W - 1 - t) as f32, y as f32, [120, 140, 190]);
            }
        }
        if self.show_rings {
            for (i, (x, y, _)) in RINGS.iter().enumerate() {
                let (cx, cy) = (x * W as f32, y * H as f32);
                if self.hit[i] {
                    self.disc(cx, cy, RING_R, [70, 220, 110]);
                } else {
                    self.ring(cx, cy, RING_R, 4.0, [255, 255, 255]);
                    self.disc(cx, cy, 4.0, [255, 255, 255]);
                }
            }
        }
        let fingers: Vec<(f32, f32)> = self.fingers.values().copied().collect();
        for (x, y) in fingers {
            self.disc(x * W as f32, y * H as f32, 12.0, [255, 210, 70]);
        }
    }

    fn put(&mut self, x: f32, y: f32, c: [u8; 3]) {
        if x < 0.0 || y < 0.0 || x >= W as f32 || y >= H as f32 {
            return;
        }
        let i = ((y as u32 * W + x as u32) * 4) as usize;
        self.pixels[i..i + 3].copy_from_slice(&c);
    }

    fn disc(&mut self, cx: f32, cy: f32, r: f32, c: [u8; 3]) {
        self.shape(cx, cy, r, |d| d <= r, c);
    }

    fn ring(&mut self, cx: f32, cy: f32, r: f32, width: f32, c: [u8; 3]) {
        self.shape(cx, cy, r, |d| d <= r && d >= r - width, c);
    }

    fn shape(&mut self, cx: f32, cy: f32, r: f32, inside: impl Fn(f32) -> bool, c: [u8; 3]) {
        let (x0, x1) = ((cx - r).floor() as i32, (cx + r).ceil() as i32);
        let (y0, y1) = ((cy - r).floor() as i32, (cy + r).ceil() as i32);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let d = ((x as f32 - cx).powi(2) + (y as f32 - cy).powi(2)).sqrt();
                if inside(d) {
                    self.put(x as f32, y as f32, c);
                }
            }
        }
    }
}

/// The open surface and what the checks learned from its events.
struct App {
    surface: Surface,
    picture: Picture,
    dirty: bool,
    last_frame: Instant,
    shown: bool,
    hidden_after_shown: bool,
    size: Option<(u32, u32)>,
    downs: Vec<(f32, f32)>,
    button_up: bool,
}

impl App {
    /// Handles events and sends a frame, for at most `wait`.
    fn step(&mut self, wait: Duration) -> Result<(), String> {
        if let Some(ev) = self.surface.wait_event(Some(wait)) {
            self.handle(ev);
            while let Some(ev) = self.surface.poll_event() {
                self.handle(ev);
            }
        }
        if self.dirty || self.last_frame.elapsed() > Duration::from_millis(500) {
            self.picture.draw();
            self.surface
                .submit_rgba(&self.picture.pixels, (W * 4) as usize)
                .map_err(|e| e.to_string())?;
            self.dirty = false;
            self.last_frame = Instant::now();
        }
        Ok(())
    }

    fn handle(&mut self, ev: Event) {
        match ev {
            Event::Hello { width, height } => self.size = Some((width, height)),
            Event::Shown => self.shown = true,
            Event::Hidden => {
                if self.shown {
                    self.hidden_after_shown = true;
                }
                self.shown = false;
                self.picture.fingers.clear();
            }
            Event::Down { id, x, y } => {
                self.picture.fingers.insert(id, (x, y));
                self.downs.push((x, y));
            }
            Event::Move { id, x, y } => {
                self.picture.fingers.insert(id, (x, y));
            }
            Event::Up { id } | Event::Cancel { id } => {
                self.picture.fingers.remove(&id);
            }
            Event::ButtonUp { id: BUTTON } => {
                self.button_up = true;
                self.picture.pressed = true;
            }
            _ => {}
        }
        self.dirty = true;
    }
}

/// Distance of a touch from a ring, as a share of the picture's height (aspect kept).
fn distance(t: (f32, f32), r: (f32, f32)) -> f32 {
    let aspect = W as f32 / H as f32;
    (((t.0 - r.0) * aspect).powi(2) + (t.1 - r.1).powi(2)).sqrt()
}

/// Mirrors or turns a point on the picture.
type Flip = fn((f32, f32)) -> (f32, f32);

/// If a touch that hit no ring would hit one when the picture were mirrored or turned,
/// the way the touchscreen is mapped is probably off: says which way.
fn mapping_hint(t: (f32, f32), pending: &[usize]) -> Option<&'static str> {
    let ways: [(&str, Flip); 3] = [
        ("mirrored left to right", |(x, y)| (1.0 - x, y)),
        ("mirrored top to bottom", |(x, y)| (x, 1.0 - y)),
        ("turned by 180 degrees", |(x, y)| (1.0 - x, 1.0 - y)),
    ];
    ways.into_iter().find_map(|(name, f)| {
        let m = f(t);
        pending
            .iter()
            .any(|&i| distance(m, (RINGS[i].0, RINGS[i].1)) < HIT)
            .then_some(name)
    })
}

fn main() {
    let args = parse_args();
    let mut report = Report::default();
    println!("Touchveil connection test for touch apps\n");
    // Returns early where a check failed; the surface closes on the way out.
    run(&args, &mut report);
    report.finish();
}

fn run(args: &Args, report: &mut Report) {
    // 1. Processes.
    let overlay = processes(OVERLAY_COMM);
    let daemon = processes(DAEMON_COMM);
    match (overlay.is_empty(), daemon.is_empty()) {
        (false, false) => report.ok("Touchveil runs (overlay and daemon)"),
        (true, _) => report.fail(
            "Touchveil's overlay (touchveil-overlay) does not run",
            "Start Touchveil (as install.sh set it up, e.g. from Hyprland's autostart).",
        ),
        (false, true) => report.warn(
            "Touchveil's daemon (touchveil-daemon) does not run",
            "The overlay alone cannot open itself for a touch app that asks to be shown,\n\
             and gets no touches. Start the daemon.",
        ),
    }

    // 2. PipeWire.
    match pipewire_state(&overlay) {
        PwState::Down(e) => {
            report.fail(
                &format!("PipeWire cannot be reached ({e})"),
                "Touch apps send their picture through PipeWire: start it\n\
                 (systemctl --user start pipewire wireplumber).",
            );
            return;
        }
        PwState::Up { touchveil: true } => {
            report.ok("PipeWire runs, and Touchveil watches it for streams")
        }
        PwState::Up { touchveil: false } if overlay.is_empty() => {
            report.ok("PipeWire runs");
        }
        PwState::Up { touchveil: false } => report.warn(
            "PipeWire runs, but Touchveil does not watch it for streams right now",
            "Then it cannot offer a touch app on its own, only list it when you open\n\
             \"Touch apps\". To have it ask: [streams] app_mode = true and ask = true\n\
             in Touchveil's config (the defaults).",
        ),
    }

    // 3. The test picture as a touch app.
    // A quick check does not ask to be shown: nobody would tap the box.
    let ask = args.ask && !args.quick;
    let surface = match Surface::open(&Options::new(&args.title, W, H).ask(ask)) {
        Ok(s) => s,
        Err(e) => {
            report.fail(&format!("The test picture cannot be sent ({e})"), "");
            return;
        }
    };
    report.ok(&format!(
        "The test picture \"{}\" goes to Touchveil as a touch app (SDK {})",
        args.title,
        env!("CARGO_PKG_VERSION")
    ));
    let mut app = App {
        surface,
        picture: Picture::new(),
        dirty: true,
        last_frame: Instant::now(),
        shown: false,
        hidden_after_shown: false,
        size: None,
        downs: Vec::new(),
        button_up: false,
    };
    if let Err(e) = app.step(Duration::ZERO) {
        report.fail(&format!("The test picture cannot be sent ({e})"), "");
    }
    if args.quick || report.failed > 0 {
        if args.quick {
            report.skip("Showing, touches and buttons (--quick)");
        }
        return;
    }

    // 4. Shown and connected.
    if args.ask {
        report.todo(&format!(
            "Waiting for Touchveil to show it: tap \"Show\" in its box on the touchscreen\n       \
             (or open \"Touch apps\" and pick \"{}\")",
            args.title
        ));
    } else {
        report.todo(&format!(
            "Waiting for Touchveil to show it: open \"Touch apps\" and pick \"{}\"",
            args.title
        ));
    }
    let deadline = Instant::now() + args.timeout;
    let mut connected_at = None;
    loop {
        if let Err(e) = app.step(Duration::from_millis(30)) {
            report.fail(&format!("The test picture cannot be sent ({e})"), "");
            return;
        }
        if app.surface.is_connected() {
            let at = *connected_at.get_or_insert_with(Instant::now);
            if app.shown && app.surface.protocol_version().is_some() && app.size.is_some() {
                break;
            }
            if at.elapsed() > HELLO_WAIT {
                report.fail(
                    "Touchveil connected, but did not say hello",
                    "It is older than touch apps: update Touchveil (0.3 or later).",
                );
                return;
            }
        }
        if Instant::now() > deadline {
            let hint = if overlay.is_empty() {
                "Touchveil does not run (see above)."
            } else {
                "Did the box appear? If not: [streams] app_mode and ask in Touchveil's config,\n\
                 or open \"Touch apps\" by hand. Longer: --timeout SECONDS."
            };
            report.fail(
                &format!(
                    "Touchveil did not show the picture within {} s",
                    args.timeout.as_secs()
                ),
                hint,
            );
            return;
        }
    }
    let version = app.surface.protocol_version().unwrap_or(0);
    let (sw, sh) = app.size.unwrap_or((0, 0));
    report.ok(&format!(
        "Touchveil shows the picture and is connected: protocol version {version}, \
         {sw}x{sh} pixels on the touchscreen"
    ));

    // 5. Touches in the corners.
    report.todo("Touch the four rings in the corners of the picture, one after the other");
    app.picture.show_rings = true;
    app.dirty = true;
    app.downs.clear();
    let deadline = Instant::now() + args.timeout;
    let mut hints = Vec::new();
    let mut misses = 0;
    while !app.picture.hit.iter().all(|h| *h) {
        if let Err(e) = app.step(Duration::from_millis(30)) {
            report.fail(&format!("The test picture cannot be sent ({e})"), "");
            return;
        }
        for t in std::mem::take(&mut app.downs) {
            let pending: Vec<usize> = (0..RINGS.len()).filter(|i| !app.picture.hit[*i]).collect();
            let near = pending
                .iter()
                .copied()
                .map(|i| (i, distance(t, (RINGS[i].0, RINGS[i].1))))
                .min_by(|a, b| a.1.total_cmp(&b.1));
            match near {
                Some((i, d)) if d < HIT => {
                    app.picture.hit[i] = true;
                    app.dirty = true;
                    let off = (d * sh as f32).round();
                    println!(
                        "       ring {} ({}): hit, {off} px from its middle",
                        i + 1,
                        RINGS[i].2
                    );
                }
                _ => {
                    misses += 1;
                    println!(
                        "       a touch at {:.0} %, {:.0} % hit no ring",
                        t.0 * 100.0,
                        t.1 * 100.0
                    );
                    if let Some(h) = mapping_hint(t, &pending) {
                        hints.push(h);
                    }
                }
            }
        }
        if app.hidden_after_shown {
            report.fail(
                "The picture was closed before every ring was touched",
                "\"Leave app\" in the panel or closing the view leaves a touch app; start again.",
            );
            return;
        }
        if Instant::now() > deadline {
            let n = app.picture.hit.iter().filter(|h| **h).count();
            let mut hint = String::new();
            if let Some(h) = hints.first() {
                hint = format!(
                    "Touches look {h}: check the touchscreen's rotation\n\
                     (Hyprland: the touch device's transform and output)."
                );
            } else if misses == 0 && n == 0 {
                hint = "No touch arrived at all: is the daemon running, and does it see the\n\
                        touchscreen?"
                    .into();
            }
            report.fail(
                &format!(
                    "Only {n} of 4 rings were touched within {} s",
                    args.timeout.as_secs()
                ),
                &hint,
            );
            return;
        }
    }
    if hints.is_empty() {
        report.ok("Touches arrive where they should (all four rings)");
    } else {
        report.ok("Touches arrive where they should (all four rings), after some misses");
    }

    // 6. Buttons.
    app.picture.show_rings = false;
    app.dirty = true;
    if version < 3 {
        report.skip("Buttons: Touchveil speaks protocol version 2 (update it for buttons)");
        return;
    }
    if let Err(e) = app
        .surface
        .set_button(BUTTON, &Button::new("Tap me", BUTTON_RECT))
    {
        report.fail(&format!("The test button cannot be set ({e})"), "");
        return;
    }
    report.todo("Tap the button \"Tap me\" in the middle of the picture");
    let deadline = Instant::now() + args.timeout;
    while !app.button_up {
        if let Err(e) = app.step(Duration::from_millis(30)) {
            report.fail(&format!("The test picture cannot be sent ({e})"), "");
            return;
        }
        if app.hidden_after_shown {
            report.fail("The picture was closed before the button was pressed", "");
            return;
        }
        if Instant::now() > deadline {
            report.fail(
                &format!(
                    "The button was not pressed within {} s",
                    args.timeout.as_secs()
                ),
                "Touchveil draws it over the picture; if it is missing, Touchveil is older\n\
                 than buttons over touch apps.",
            );
            return;
        }
    }
    report.ok("Buttons work (Touchveil drew it, the press came back)");
    // Show the green picture for a moment.
    let until = Instant::now() + Duration::from_millis(600);
    while Instant::now() < until {
        let _ = app.step(Duration::from_millis(30));
    }
}
