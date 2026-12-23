//! Fog wall: the edge hint drawn as drifting fog instead of a glowing strip.
//!
//! Slint has no custom shaders, so the fog is computed on the CPU into a small picture
//! (at most `MAX_PIXELS`, about a seventh of a 1080p window in each direction) that Slint
//! scales up with smooth filtering; scaling up is what makes the fog soft. Density = distance to the edge against a depth that grows
//! next to the finger and follows the panel while it slides in, frayed with fractal value
//! noise. Frames are only computed while fog is moving: when nothing happens, or once the
//! open panel has settled, no frames are drawn.
//!
//! There are two layers: the front fog (hint and the wall the panel comes out of) lies
//! above the panel, the back haze lies behind it. Once the overlay opens, a fixed-length
//! transition dissolves the front fog and lets the haze come up behind the panel, so an
//! open panel never has fog on top of it.

use crate::layout::Rect;
use std::time::Instant;
use touchveil_common::{Edge, Side};

/// Size limit of the fog picture; larger windows get a coarser picture, so a frame costs
/// about the same everywhere (a few ms on one core).
const MAX_PIXELS: f32 = 40_000.0;
/// The fog picture is at least this many times smaller than the window.
const MIN_DOWNSCALE: f32 = 4.0;
/// Fog depth at rest, in strip widths.
const BASE: f32 = 2.25;
/// How much deeper the wall bulges next to the finger.
const BULGE: f32 = 1.9;
/// Width of the bulge along the edge (share of the edge length).
const BULGE_SIGMA: f32 = 0.16;
/// Extra depth beyond the panel's inner edge while it slides in (share of the screen).
const WALL_MARGIN: f32 = 0.05;
/// Noise cells across the longer side of the screen.
const NOISE_CELLS: f32 = 7.0;
/// Highest opacity of a fog pixel.
const MAX_ALPHA: f32 = 0.92;
/// How far beyond its depth the fog thins out to nothing (share of the depth). A wide
/// falloff gives a soft gradient instead of a cut-out silhouette.
const FALLOFF: f32 = 2.0;
/// How much the noise frays the fog's inner edge (share of the depth).
const FRAY: f32 = 0.3;
/// Duration of the fixed transition when the overlay opens: front fog dissolves, haze
/// comes up behind the panel.
const OPEN_SECS: f32 = 0.6;
/// Same transition backwards when the overlay closes.
const CLOSE_SECS: f32 = 0.25;
/// Haze behind the open panel: distance of its centre outside the panel's inner edge and
/// its width (shares of the screen), and its opacity.
const HAZE_OFFSET: f32 = 0.012;
const HAZE_WIDTH: f32 = 0.045;
const HAZE_ALPHA: f32 = 0.4;
/// Fog band that hides the panel's inner edge while it slides in (width as share of the
/// screen, opacity).
const SEAM_WIDTH: f32 = 0.04;
const SEAM_ALPHA: f32 = 0.75;

/// What the fog looks like and where it is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub edge: Edge,
    /// Window size in logical pixels.
    pub w: f32,
    pub h: f32,
    /// Edge strip width of the gesture (share of the screen).
    pub strip: f32,
    pub color: [u8; 3],
    /// 0.3 to 1.4, multiplies the opacity.
    pub density: f32,
}

/// State of the panel the fog follows, read each frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Panel {
    /// Visible progress 0..1 (Slint's animated value).
    pub shown: f32,
    /// A finger moves the panel.
    pub dragging: bool,
    /// The overlay is open.
    pub open: bool,
    /// The panel's current rectangle (window coordinates).
    pub rect: Rect,
}

/// Fog state between frames.
#[derive(Debug)]
pub struct Fog {
    /// Eased hint strength 0..1.
    hint: f32,
    hint_on: bool,
    /// Finger position along the edge, 0..1.
    along: f32,
    /// Fog left behind on release, decays.
    fade: f32,
    /// Fog welling up on close, decays.
    surge: f32,
    /// Drift time in seconds.
    t: f32,
    /// Progress of the open transition 0..1: 0 fog in front, 1 only haze behind.
    veil: f32,
    /// The open panel's haze was drawn and stands still.
    rested: bool,
    last: Option<Instant>,
}

impl Default for Fog {
    fn default() -> Self {
        Self {
            hint: 0.0,
            hint_on: false,
            along: 0.5,
            fade: 0.0,
            surge: 0.0,
            t: 0.0,
            veil: 0.0,
            rested: false,
            last: None,
        }
    }
}

fn smooth(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl Fog {
    /// A finger in the edge strip at (x, y) in window coordinates, or none.
    pub fn set_hint(&mut self, at: Option<(f32, f32)>, shape: &Shape) {
        match at {
            Some((x, y)) => {
                self.along = match shape.edge.side() {
                    Side::Left | Side::Right => y / shape.h.max(1.0),
                    Side::Top | Side::Bottom => x / shape.w.max(1.0),
                }
                .clamp(0.0, 1.0);
                self.hint_on = true;
            }
            None if self.hint_on => {
                self.hint_on = false;
                self.fade = 1.0;
            }
            None => {}
        }
        self.rested = false;
    }

    /// The overlay starts closing: the fog wells up once more.
    pub fn closing(&mut self) {
        self.surge = 1.0;
        self.rested = false;
    }

    /// Something changed that needs a new still frame (size, colors).
    pub fn invalidate(&mut self) {
        self.rested = false;
    }

    /// Advance the clock to `now`.
    pub fn step(&mut self, now: Instant, p: &Panel) {
        let dt = self
            .last
            .map_or(0.0, |l| now.duration_since(l).as_secs_f32())
            .min(0.05);
        self.last = Some(now);
        self.advance(dt, p);
    }

    /// The open transition heads for 1 (open, settled) or 0.
    fn veil_target(p: &Panel) -> f32 {
        if p.open && !p.dragging {
            1.0
        } else {
            0.0
        }
    }

    fn advance(&mut self, dt: f32, p: &Panel) {
        // Fixed-length transition, independent of how the panel got there.
        let target = Self::veil_target(p);
        if target > self.veil {
            self.veil = (self.veil + dt / OPEN_SECS).min(target);
        } else if target < self.veil {
            self.veil = (self.veil - dt / CLOSE_SECS).max(target);
        }
        if self.veil >= 1.0 {
            // The front fog is gone; leftovers of the hint must not come back on close.
            self.fade = 0.0;
            self.hint = 0.0;
        }
        self.t += dt;
        let rate = if self.hint_on { 18.0 } else { 6.0 };
        let target = if self.hint_on { 1.0 } else { 0.0 };
        self.hint += (target - self.hint) * (1.0 - (-dt * rate).exp());
        if !self.hint_on && self.hint < 0.004 {
            self.hint = 0.0;
        }
        self.fade = (self.fade - dt * 1.4).max(0.0);
        self.surge = (self.surge - dt * 1.1).max(0.0);
    }

    /// The open panel stands still and only its haze is left.
    fn resting(&self, p: &Panel) -> bool {
        p.open && !p.dragging && p.shown > 0.995 && self.veil >= 1.0 && self.surge < 0.01
    }

    /// Frames are needed: fog is moving. Stops when there is nothing to draw or when the
    /// still haze of the open panel has been drawn once.
    pub fn moving(&self, p: &Panel) -> bool {
        let front = self.hint_on || self.hint > 0.0 || self.fade > 0.0 || self.surge > 0.0;
        let busy = (front && self.veil < 1.0)
            || self.veil != Self::veil_target(p)
            || (p.shown > 0.001 && p.shown < 0.995)
            || p.dragging;
        busy || (self.resting(p) && !self.rested)
    }

    /// Nothing to show at all.
    pub fn clear(&self, p: &Panel) -> bool {
        self.hint <= 0.0
            && self.fade <= 0.0
            && self.surge <= 0.0
            && self.veil <= 0.0
            && p.shown <= 0.001
    }

    /// Compute a frame, or `None` when there is no fog.
    pub fn render(&mut self, s: &Shape, p: &Panel) -> Option<Frame> {
        if self.clear(p) {
            return None;
        }
        if self.resting(p) {
            self.rested = true;
        }
        let scale = downscale(s.w, s.h);
        let fw = (s.w / scale).ceil().max(1.0) as u32;
        let fh = (s.h / scale).ceil().max(1.0) as u32;
        // Transparent pixels carry the fog colour too: smooth scaling blends neighbours
        // without premultiplied alpha, and black ones would draw a dark seam at the edge.
        let clear_px = [s.color[0], s.color[1], s.color[2], 0];
        let mut front = clear_px.repeat((fw * fh) as usize);
        let mut back = front.clone();
        let (mut any_front, mut any_back) = (false, false);
        let side = s.edge.side();
        // Perpendicular axis length: depths are measured in shares of it.
        let axis = match side {
            Side::Left | Side::Right => s.w,
            Side::Top | Side::Bottom => s.h,
        }
        .max(1.0);
        let edge_len = match side {
            Side::Left | Side::Right => s.h,
            Side::Top | Side::Bottom => s.w,
        }
        .max(1.0);
        let corner = corner_point(s);
        let long = s.w.max(s.h).max(1.0);

        // The wall follows the panel's inner edge while it comes in.
        let (edge, wall) = if p.shown > 0.001 {
            let e = inner_depth(side, &p.rect, s.w, s.h) / axis;
            (e, e + WALL_MARGIN)
        } else {
            (0.0, 0.0)
        };
        // Thin out while the panel comes in.
        let thin = 1.0 - 0.55 * smooth(p.shown);
        // Open transition: the front fog dissolves, the haze behind comes up.
        let veil = smooth(self.veil);
        let (front_k, back_k) = (1.0 - veil, veil);
        let lingering = self.hint.max(self.surge).max(self.fade);
        let amp = self.hint.max(self.fade * 0.9).max(self.surge) * s.density;
        let base = s.strip * BASE;
        let t = self.t;

        for j in 0..fh {
            let y = (j as f32 + 0.5) * scale;
            for i in 0..fw {
                let x = (i as f32 + 0.5) * scale;
                let (u, v) = match side {
                    Side::Left => (x / axis, y / edge_len),
                    Side::Right => ((s.w - x) / axis, y / edge_len),
                    Side::Top => (y / axis, x / edge_len),
                    Side::Bottom => ((s.h - y) / axis, x / edge_len),
                };
                // Depth of the hint part: along a side it bulges next to the finger,
                // at a corner it is a round bank around the corner.
                let (hu, hdepth) = match corner {
                    Some((cx, cy)) => {
                        let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() / long;
                        (d, s.strip * 3.0 * (1.0 + 0.5 * self.hint) * lingering)
                    }
                    None => {
                        let b = (-((v - self.along) / BULGE_SIGMA).powi(2)).exp();
                        (u, base * (1.0 + BULGE * self.hint * b) * lingering)
                    }
                };
                let reach = (wall * FALLOFF).max(edge + HAZE_OFFSET + 3.0 * HAZE_WIDTH);
                if hu > hdepth * FALLOFF && (wall <= 0.0 || u > reach) {
                    continue;
                }
                let nx = x / long * NOISE_CELLS;
                let ny = y / long * NOISE_CELLS * 1.6;
                let warp = fbm(nx * 0.6 + t * 0.03, ny * 0.6, 2) * 1.4;
                let n = fbm(nx + warp + t * 0.06, ny - t * 0.035 + warp * 0.5, 4);
                let k = ((j * fw + i) * 4 + 3) as usize;
                if front_k > 0.0 {
                    let mut a = frayed(hu, hdepth, n) * (0.35 + 0.75 * n) * amp * thin;
                    if wall > 0.0 {
                        let come = (p.shown * 3.0).min(1.0);
                        let body = frayed(u, wall, n) * (0.3 + 0.7 * n) * thin;
                        // Denser band over the panel's inner edge, so its straight edge
                        // never shows through thin fog while it slides in.
                        let q = (u - edge + (n - 0.5) * SEAM_WIDTH) / SEAM_WIDTH;
                        let seam =
                            (-q * q).exp() * (0.55 + 0.45 * smooth(n * 1.6 - 0.2)) * SEAM_ALPHA;
                        a = a.max(body.max(seam) * s.density * come);
                    }
                    let a = (a * front_k).clamp(0.0, MAX_ALPHA);
                    if a > 0.0 {
                        front[k] = (a * 255.0) as u8;
                        any_front = true;
                    }
                }
                if back_k > 0.0 && wall > 0.0 {
                    // Still haze just outside the open panel's inner edge, behind it.
                    let q = (u - edge - HAZE_OFFSET + (n - 0.5) * HAZE_WIDTH) / HAZE_WIDTH;
                    let a =
                        (-q * q).exp() * smooth(n * 1.5 - 0.1) * HAZE_ALPHA * s.density * back_k;
                    let a = a.clamp(0.0, MAX_ALPHA);
                    if a > 0.0 {
                        back[k] = (a * 255.0) as u8;
                        any_back = true;
                    }
                }
            }
        }
        let size = (fw, fh);
        Some(Frame {
            size,
            front: any_front.then_some(front),
            back: any_back.then_some(back),
        })
    }
}

/// One computed fog frame: RGBA pixels (not premultiplied) of `size` = (w, h) for each
/// layer, `None` where a layer is empty.
#[derive(Debug)]
pub struct Frame {
    pub size: (u32, u32),
    /// Above the panel.
    pub front: Option<Vec<u8>>,
    /// Behind the panel.
    pub back: Option<Vec<u8>>,
}

/// Fog density at distance `dist` from the edge for a fog `depth` deep: full at the edge,
/// fading out softly up to `FALLOFF` times the depth, the inner edge frayed by noise `n`.
fn frayed(dist: f32, depth: f32, n: f32) -> f32 {
    if depth <= 0.0 {
        return 0.0;
    }
    let x = (FALLOFF - dist / depth + (n - 0.5) * 2.0 * FRAY) / FALLOFF;
    // Squared smoothstep: a long, thin tail instead of a visible rim.
    let v = smooth(x);
    v * v
}

/// How many times smaller than the window the fog picture is.
fn downscale(w: f32, h: f32) -> f32 {
    (w * h / MAX_PIXELS).sqrt().max(MIN_DOWNSCALE)
}

/// Window position of the gesture's corner, if it starts at one.
fn corner_point(s: &Shape) -> Option<(f32, f32)> {
    match s.edge {
        Edge::TopLeft => Some((0.0, 0.0)),
        Edge::TopRight => Some((s.w, 0.0)),
        Edge::BottomLeft => Some((0.0, s.h)),
        Edge::BottomRight => Some((s.w, s.h)),
        _ => None,
    }
}

/// Distance from the screen edge to the panel's far (inner) side, in pixels.
fn inner_depth(side: Side, r: &Rect, w: f32, h: f32) -> f32 {
    match side {
        Side::Left => r.x + r.w,
        Side::Right => w - r.x,
        Side::Top => r.y + r.h,
        Side::Bottom => h - r.y,
    }
    .max(0.0)
}

// ---------- Noise ----------

/// Fixed permutation (seeded shuffle), so the fog looks the same every time.
fn perm() -> &'static [u8; 512] {
    static P: std::sync::OnceLock<[u8; 512]> = std::sync::OnceLock::new();
    P.get_or_init(|| {
        let mut p = [0u8; 512];
        for (i, v) in p.iter_mut().take(256).enumerate() {
            *v = i as u8;
        }
        let mut s: u64 = 1_234_567;
        for i in (1..256).rev() {
            s = s * 16_807 % 2_147_483_647;
            p.swap(i, (s % (i as u64 + 1)) as usize);
        }
        for i in 0..256 {
            p[i + 256] = p[i];
        }
        p
    })
}

/// Value noise, 0..1.
fn value_noise(x: f32, y: f32) -> f32 {
    let p = perm();
    let (xf, yf) = (x.floor(), y.floor());
    let (xi, yi) = ((xf as i32 & 255) as usize, (yf as i32 & 255) as usize);
    let (u, v) = (smooth(x - xf), smooth(y - yf));
    let h = |a: usize, b: usize| f32::from(p[(a & 255) + p[b & 255] as usize]);
    let (a, b) = (h(xi, yi), h(xi + 1, yi));
    let (c, d) = (h(xi, yi + 1), h(xi + 1, yi + 1));
    ((a + (b - a) * u) * (1.0 - v) + (c + (d - c) * u) * v) / 255.0
}

/// Fractal value noise with `octaves` octaves, 0..1.
fn fbm(mut x: f32, mut y: f32, octaves: u32) -> f32 {
    let (mut sum, mut amp, mut total) = (0.0, 0.5, 0.0);
    for _ in 0..octaves {
        sum += amp * value_noise(x, y);
        total += amp;
        x *= 2.03;
        y *= 2.03;
        amp *= 0.5;
    }
    sum / total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shape(edge: Edge) -> Shape {
        Shape {
            edge,
            w: 800.0,
            h: 480.0,
            strip: 0.04,
            color: [223, 230, 239],
            density: 0.85,
        }
    }

    fn alpha(px: &[u8], fw: u32, i: u32, j: u32) -> u8 {
        px[((j * fw + i) * 4 + 3) as usize]
    }

    /// Sum of the opacity in one column of the fog picture.
    fn column(px: &[u8], (fw, fh): (u32, u32), i: u32) -> u32 {
        (0..fh).map(|j| u32::from(alpha(px, fw, i, j))).sum()
    }

    fn closed() -> Panel {
        Panel::default()
    }

    fn open_panel() -> Panel {
        Panel {
            shown: 1.0,
            dragging: false,
            open: true,
            rect: Rect {
                x: 440.0,
                y: 0.0,
                w: 360.0,
                h: 480.0,
            },
        }
    }

    fn run(f: &mut Fog, p: &Panel, secs: f32) {
        for _ in 0..(secs / 0.016).ceil() as u32 {
            f.advance(0.016, p);
        }
    }

    /// Front layer of a frame (must be there).
    fn front(f: &mut Fog, s: &Shape, p: &Panel) -> ((u32, u32), Vec<u8>) {
        let fr = f.render(s, p).expect("a frame");
        (fr.size, fr.front.expect("front fog"))
    }

    fn settled_hint(edge: Edge, at: (f32, f32)) -> (Fog, Shape) {
        let s = shape(edge);
        let mut f = Fog::default();
        f.set_hint(Some(at), &s);
        run(&mut f, &closed(), 0.5);
        (f, s)
    }

    #[test]
    fn nothing_without_a_hint() {
        let mut f = Fog::default();
        let p = closed();
        assert!(!f.moving(&p));
        assert!(f.render(&shape(Edge::Right), &p).is_none());
    }

    #[test]
    fn fog_sits_at_the_edge() {
        let (mut f, s) = settled_hint(Edge::Right, (800.0, 240.0));
        let p = closed();
        assert!(f.moving(&p));
        let fr = f.render(&s, &p).unwrap();
        assert!(fr.back.is_none(), "no haze without a panel");
        let (size, px) = (fr.size, fr.front.unwrap());
        assert_eq!(size, (200, 120), "small windows: a quarter of the size");
        assert!(column(&px, size, 199) > 0, "fog at the right edge");
        assert_eq!(column(&px, size, 0), 0, "no fog at the far edge");
        assert_eq!(column(&px, size, 100), 0, "no fog in the middle");
    }

    #[test]
    fn fog_thins_out_softly() {
        let (mut f, s) = settled_hint(Edge::Right, (800.0, 240.0));
        let (size, px) = front(&mut f, &s, &closed());
        // Averaged over the edge, the opacity falls off in small steps, without a rim.
        let cols: Vec<u32> = (0..size.0).map(|i| column(&px, size, i)).collect();
        let max = *cols.iter().max().unwrap();
        let fading = cols.iter().filter(|&&c| c > 0 && c < max / 2).count();
        assert!(fading >= 8, "{fading} columns of soft falloff");
        for w in cols.windows(2) {
            assert!(
                w[0].abs_diff(w[1]) < max / 5,
                "steep step {} -> {}",
                w[0],
                w[1]
            );
        }
    }

    #[test]
    fn transparent_pixels_carry_the_fog_colour() {
        let (mut f, s) = settled_hint(Edge::Right, (800.0, 240.0));
        let (_, px) = front(&mut f, &s, &closed());
        assert_eq!(&px[..4], &[223, 230, 239, 0]);
    }

    #[test]
    fn fog_bulges_at_the_finger() {
        let (mut f, s) = settled_hint(Edge::Left, (0.0, 60.0));
        let (size, px) = front(&mut f, &s, &closed());
        // Furthest reach into the screen, near the finger and far from it.
        let reach = |rows: std::ops::Range<u32>| {
            rows.filter_map(|j| (0..size.0).rev().find(|&i| alpha(&px, size.0, i, j) > 20))
                .max()
                .unwrap_or(0)
        };
        assert!(reach(10..20) > reach(100..110));
    }

    #[test]
    fn fog_fades_after_release_and_stops() {
        let (mut f, s) = settled_hint(Edge::Bottom, (400.0, 480.0));
        f.set_hint(None, &s);
        let p = closed();
        assert!(f.moving(&p), "fog lingers after release");
        run(&mut f, &p, 3.2);
        assert!(!f.moving(&p));
        assert!(f.render(&s, &p).is_none());
    }

    #[test]
    fn corner_fog_is_round_around_the_corner() {
        let (mut f, s) = settled_hint(Edge::TopRight, (800.0, 0.0));
        let (size, px) = front(&mut f, &s, &closed());
        assert!(alpha(&px, size.0, size.0 - 1, 0) > 0);
        assert_eq!(alpha(&px, size.0, 0, size.1 - 1), 0);
    }

    #[test]
    fn opening_moves_the_fog_behind_the_panel_in_fixed_time() {
        let (mut f, s) = settled_hint(Edge::Right, (800.0, 240.0));
        f.set_hint(None, &s);
        let p = open_panel();
        // At the start of the transition the fog still lies over the panel's edge.
        let (size, start) = front(&mut f, &s, &p);
        run(&mut f, &p, OPEN_SECS / 2.0);
        let (_, half) = front(&mut f, &s, &p);
        let over = |px: &[u8]| (108..140).map(|i| column(px, size, i)).sum::<u32>();
        assert!(over(&half) < over(&start), "front fog dissolves");
        assert!(f.moving(&p));
        run(&mut f, &p, OPEN_SECS / 2.0 + 0.05);
        // Settled: nothing on top of the panel, only haze behind it, drawn once.
        let fr = f.render(&s, &p).unwrap();
        assert!(fr.front.is_none(), "no fog over the open panel");
        let back = fr.back.expect("haze behind the panel");
        assert!(!f.moving(&p), "then nothing moves");
        // The haze sits just outside the panel's inner edge (x = 440 -> column 110).
        assert!(column(&back, size, 105) > column(&back, size, 30));
        assert!(column(&back, size, 105) > column(&back, size, 150));
    }

    #[test]
    fn opening_from_the_tray_also_ends_without_front_fog() {
        let s = shape(Edge::Right);
        let mut f = Fog::default();
        let p = open_panel();
        assert!(f.moving(&p));
        run(&mut f, &p, OPEN_SECS + 0.05);
        let fr = f.render(&s, &p).unwrap();
        assert!(fr.front.is_none());
        assert!(fr.back.is_some());
        assert!(!f.moving(&p));
    }

    #[test]
    fn closing_wells_up_in_front_again() {
        let s = shape(Edge::Right);
        let mut f = Fog::default();
        run(&mut f, &open_panel(), 1.0);
        f.render(&s, &open_panel());
        f.closing();
        let p = Panel {
            open: false,
            ..open_panel()
        };
        assert!(f.moving(&p));
        run(&mut f, &p, CLOSE_SECS);
        let fr = f.render(&s, &p).unwrap();
        assert!(fr.front.is_some(), "the panel sinks into fog");
        assert!(fr.back.is_none(), "the haze behind is gone");
    }

    #[test]
    fn picture_size_is_limited() {
        let px = |w: f32, h: f32| {
            let k = downscale(w, h);
            (w / k).ceil() * (h / k).ceil()
        };
        assert!(px(3840.0, 2160.0) < MAX_PIXELS * 1.05);
        assert!(px(1920.0, 1080.0) < MAX_PIXELS * 1.05);
        assert!((downscale(800.0, 480.0) - MIN_DOWNSCALE).abs() < 1e-6);
    }

    #[test]
    fn noise_stays_in_range() {
        for i in 0..500 {
            let v = fbm(i as f32 * 0.37, i as f32 * 0.11 - 40.0, 4);
            assert!((0.0..=1.0).contains(&v), "{v}");
        }
    }
}
