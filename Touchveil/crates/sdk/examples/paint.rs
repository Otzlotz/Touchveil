//! Smallest touch app: a moving gradient with a dot under every finger, and two buttons
//! that Touchveil draws over it: "Color" changes the dots' color, the toggle "Dim"
//! darkens the gradient. Prints every event, one per line.
//!
//!   cargo run -p touchveil-sdk --example paint -- [--ask] [--title NAME] [--seconds N]

use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use touchveil::{Button, Event, Options, Surface};

const W: u32 = 640;
const H: u32 = 360;

/// Button ids.
const COLOR: u32 = 1;
const DIM: u32 = 2;

/// Colors of the dots ("Color" goes to the next).
const DOTS: [[u8; 3]; 3] = [[255, 255, 255], [255, 220, 80], [90, 240, 255]];

fn main() {
    let mut args = std::env::args().skip(1);
    let (mut ask, mut title, mut seconds) = (false, "Paint".to_string(), None);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--ask" => ask = true,
            "--title" => title = args.next().unwrap_or(title),
            "--seconds" => seconds = args.next().and_then(|s| s.parse::<f32>().ok()),
            _ => {
                eprintln!("usage: paint [--ask] [--title NAME] [--seconds N]");
                std::process::exit(2);
            }
        }
    }
    let surface = match Surface::open(&Options::new(&title, W, H).ask(ask)) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("paint: {e}");
            std::process::exit(1);
        }
    };
    // Top right corner of the picture: x, y, width, height from 0 to 1.
    let buttons = [
        (COLOR, Button::new("Color", [0.82, 0.04, 0.15, 0.14])),
        (DIM, Button::toggle("Dim", [0.82, 0.22, 0.15, 0.14], false)),
    ];
    for (id, b) in &buttons {
        if let Err(e) = surface.set_button(*id, b) {
            eprintln!("paint: {e}");
            std::process::exit(1);
        }
    }
    println!("open {title}");
    let start = Instant::now();
    let (mut dot, mut dim) = (0, false);
    let mut fingers: BTreeMap<u32, (f32, f32)> = BTreeMap::new();
    let mut pixels = vec![0u8; (W * H * 4) as usize];
    loop {
        while let Some(ev) = surface.poll_event() {
            print_event(&ev);
            if let Event::Hello { .. } = ev {
                // The touch protocol Touchveil speaks (3: buttons too).
                println!("protocol {}", surface.protocol_version().unwrap_or(0));
            }
            match ev {
                Event::Down { id, x, y } | Event::Move { id, x, y } => {
                    fingers.insert(id, (x, y));
                }
                Event::Up { id } | Event::Cancel { id } => {
                    fingers.remove(&id);
                }
                Event::ButtonUp { id: COLOR } => dot = (dot + 1) % DOTS.len(),
                Event::ButtonToggle { id: DIM, on } => dim = on,
                _ => {}
            }
        }
        let t = start.elapsed().as_secs_f32();
        if seconds.is_some_and(|s| t > s) {
            break;
        }
        draw(&mut pixels, t, &fingers, DOTS[dot], dim);
        if let Err(e) = surface.submit_rgba(&pixels, (W * 4) as usize) {
            eprintln!("paint: {e}");
            std::process::exit(1);
        }
        std::thread::sleep(Duration::from_millis(33));
    }
}

fn print_event(ev: &Event) {
    match *ev {
        Event::Hello { width, height } => println!("hello {width} {height}"),
        Event::Shown => println!("shown"),
        Event::Hidden => println!("hidden"),
        Event::Down { id, x, y } => println!("down {id} {x:.3} {y:.3}"),
        Event::Move { id, x, y } => println!("move {id} {x:.3} {y:.3}"),
        Event::Up { id } => println!("up {id}"),
        Event::Cancel { id } => println!("cancel {id}"),
        Event::ButtonDown { id } => println!("button {id} down"),
        Event::ButtonUp { id } => println!("button {id} up"),
        Event::ButtonCancel { id } => println!("button {id} cancel"),
        Event::ButtonToggle { id, on } => println!("button {id} toggle {}", u8::from(on)),
        _ => println!("other"),
    }
}

/// A gradient that drifts with time (dimmed: a third as bright), dots of color `dot`
/// under the fingers.
fn draw(px: &mut [u8], t: f32, fingers: &BTreeMap<u32, (f32, f32)>, dot: [u8; 3], dim: bool) {
    let r2 = 24.0f32 * 24.0;
    for y in 0..H {
        for x in 0..W {
            let i = ((y * W + x) * 4) as usize;
            let (fx, fy) = (x as f32 / W as f32, y as f32 / H as f32);
            let k = if dim { 1.0 / 3.0 } else { 1.0 };
            let mut c = [
                ((60.0 + 120.0 * fx) * k) as u8,
                ((40.0 + 100.0 * fy) * k) as u8,
                ((120.0 + 100.0 * (0.5 + 0.5 * (t + fx * 6.0).sin())) * k) as u8,
            ];
            for &(tx, ty) in fingers.values() {
                let (dx, dy) = (x as f32 - tx * W as f32, y as f32 - ty * H as f32);
                if dx * dx + dy * dy < r2 {
                    c = dot;
                }
            }
            px[i..i + 4].copy_from_slice(&[c[0], c[1], c[2], 255]);
        }
    }
}
