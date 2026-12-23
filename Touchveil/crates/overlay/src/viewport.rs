//! Viewport of the mirror: which part of the captured picture is shown, and where.
//!
//! The picture is fitted into the window (zoom 1 = as large as fits, centered). While it
//! is smaller than the window in one direction it may sit anywhere on the window, so the
//! point under the fingers stays there and the whole display can be used; where it is
//! larger it always covers the window (no empty bars). All source values are in pixels
//! of the captured frame, all screen values in logical pixels of the window.

/// Placement of the visible part of the picture on the screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    /// Visible part of the source: x, y, width, height in source pixels.
    pub src: [f32; 4],
    /// Where it is drawn: x, y, width, height in window pixels.
    pub screen: [f32; 4],
}

#[derive(Clone, Debug)]
pub struct Viewport {
    screen: (f32, f32),
    src: (f32, f32),
    zoom: f32,
    max_zoom: f32,
    /// Top left corner of the whole picture on the window, in window pixels. `None`:
    /// centered (until the first pinch, and after a reset).
    pos: Option<(f32, f32)>,
}

impl Viewport {
    pub fn new(max_zoom: f32) -> Self {
        Self {
            screen: (0.0, 0.0),
            src: (0.0, 0.0),
            zoom: 1.0,
            max_zoom: max_zoom.max(1.0),
            pos: None,
        }
    }

    pub fn set_max_zoom(&mut self, max_zoom: f32) {
        self.max_zoom = max_zoom.max(1.0);
        if self.zoom > self.max_zoom {
            // Shrink around the middle of the window.
            let mid = (self.screen.0 / 2.0, self.screen.1 / 2.0);
            match self.to_source(mid.0, mid.1) {
                Some(a) => self.zoom_at(a, mid, self.max_zoom),
                None => self.zoom = self.max_zoom,
            }
        }
    }

    /// The window size changed.
    pub fn set_screen(&mut self, screen: (f32, f32)) {
        self.screen = screen;
        self.clamp();
    }

    /// Size of the captured frames. A new size starts over at zoom 1.
    pub fn set_source(&mut self, src: (f32, f32)) {
        if src != self.src {
            self.reset();
            self.src = src;
        }
        self.clamp();
    }

    pub fn source(&self) -> (f32, f32) {
        self.src
    }

    pub fn reset(&mut self) {
        self.zoom = 1.0;
        self.pos = None;
    }

    pub fn zoom(&self) -> f32 {
        self.zoom
    }

    fn ready(&self) -> bool {
        self.screen.0 > 0.0 && self.screen.1 > 0.0 && self.src.0 > 0.0 && self.src.1 > 0.0
    }

    /// Window pixels per source pixel.
    fn scale(&self) -> f32 {
        (self.screen.0 / self.src.0).min(self.screen.1 / self.src.1) * self.zoom
    }

    /// Top left corner of the whole picture on the window.
    fn corner(&self) -> (f32, f32) {
        let s = self.scale();
        self.pos.unwrap_or((
            (self.screen.0 - self.src.0 * s) / 2.0,
            (self.screen.1 - self.src.1 * s) / 2.0,
        ))
    }

    /// Keeps the picture on the window: smaller than the window, it stays inside it;
    /// larger, it covers it.
    fn clamp(&mut self) {
        if !self.ready() {
            return;
        }
        let Some((x, y)) = self.pos else {
            return;
        };
        let s = self.scale();
        let fit = |p: f32, size: f32, screen: f32| {
            let room = screen - size;
            // `room` >= 0: anywhere from 0 to room; < 0: from room to 0.
            p.clamp(room.min(0.0), room.max(0.0))
        };
        self.pos = Some((
            fit(x, self.src.0 * s, self.screen.0),
            fit(y, self.src.1 * s, self.screen.1),
        ));
    }

    /// `None` until both sizes are known.
    pub fn placement(&self) -> Option<Placement> {
        if !self.ready() {
            return None;
        }
        let s = self.scale();
        let (px, py) = self.corner();
        // Part of the picture on the window, in window pixels.
        let x0 = px.max(0.0);
        let y0 = py.max(0.0);
        let x1 = (px + self.src.0 * s).min(self.screen.0);
        let y1 = (py + self.src.1 * s).min(self.screen.1);
        let (w, h) = ((x1 - x0).max(0.0), (y1 - y0).max(0.0));
        Some(Placement {
            src: [(x0 - px) / s, (y0 - py) / s, w / s, h / s],
            screen: [x0, y0, w, h],
        })
    }

    /// Window point -> source point (may lie outside the picture, in the bars).
    pub fn to_source(&self, x: f32, y: f32) -> Option<(f32, f32)> {
        if !self.ready() {
            return None;
        }
        let s = self.scale();
        let (px, py) = self.corner();
        Some(((x - px) / s, (y - py) / s))
    }

    /// Sets the zoom and moves the picture so that source point `anchor` ends up under
    /// window point `at` (as far as the window's borders allow). This is all a pinch
    /// needs: the anchor is the source point under the fingers when they came down.
    pub fn zoom_at(&mut self, anchor: (f32, f32), at: (f32, f32), zoom: f32) {
        if !self.ready() {
            return;
        }
        self.zoom = zoom.clamp(1.0, self.max_zoom);
        let s = self.scale();
        self.pos = Some((at.0 - anchor.0 * s, at.1 - anchor.1 * s));
        self.clamp();
    }

    // ---------- Rubber band and animations ----------
    //
    // A pinch with the rubber band works on a "free" state that knows no limits: its
    // zoom is the fingers' zoom, its corner the one that keeps the anchor under them.
    // What is shown follows the free state 1:1 inside the limits and with growing
    // resistance outside them (`rubber`). On release the picture springs back to the
    // nearest state inside the limits (`rest`).

    /// Zoom and top left corner of the picture as shown (may lie past the limits).
    pub fn state(&self) -> Option<(f32, (f32, f32))> {
        self.ready().then(|| (self.zoom, self.corner()))
    }

    /// Shows exactly this zoom and corner, past the limits too (animations).
    pub fn set_state(&mut self, zoom: f32, corner: (f32, f32)) {
        self.zoom = zoom;
        self.pos = Some(corner);
    }

    /// Range of the corner at `zoom` in which the picture keeps to the window (see
    /// `clamp`), per axis.
    pub fn bounds(&self, zoom: f32) -> [(f32, f32); 2] {
        let s = (self.screen.0 / self.src.0).min(self.screen.1 / self.src.1) * zoom;
        let room = (
            self.screen.0 - self.src.0 * s,
            self.screen.1 - self.src.1 * s,
        );
        [
            (room.0.min(0.0), room.0.max(0.0)),
            (room.1.min(0.0), room.1.max(0.0)),
        ]
    }

    /// How far the picture may be pulled past an edge at most, per axis.
    fn reach(&self) -> (f32, f32) {
        (self.screen.0 * STRETCH, self.screen.1 * STRETCH)
    }

    fn zoom_limits(&self) -> (f32, f32) {
        (0.0, self.max_zoom.ln())
    }

    /// The free state that shows as the current one: its zoom, and the source point
    /// that the free corner puts under window point `at`.
    pub fn free_anchor(&self, at: (f32, f32)) -> Option<(f32, (f32, f32))> {
        let (zoom, corner) = self.state()?;
        let (lo, hi) = self.zoom_limits();
        let free_zoom = unrubber(zoom.ln(), lo, hi, ZOOM_STRETCH).exp();
        let [bx, by] = self.bounds(zoom);
        let (rx, ry) = self.reach();
        let free = (
            unrubber(corner.0, bx.0, bx.1, rx),
            unrubber(corner.1, by.0, by.1, ry),
        );
        let s = self.scale();
        Some((free_zoom, ((at.0 - free.0) / s, (at.1 - free.1) / s)))
    }

    /// Like `zoom_at`, but past the limits the picture follows with resistance instead
    /// of stopping. `zoom` is the free zoom (the fingers' zoom without limits).
    pub fn stretch_at(&mut self, anchor: (f32, f32), at: (f32, f32), zoom: f32) {
        if !self.ready() {
            return;
        }
        let (lo, hi) = self.zoom_limits();
        self.zoom = rubber(zoom.max(1e-3).ln(), lo, hi, ZOOM_STRETCH).exp();
        let s = self.scale();
        let free = (at.0 - anchor.0 * s, at.1 - anchor.1 * s);
        self.set_free_corner(free);
    }

    /// Shows the corner `free` at the current zoom, with resistance past the limits.
    pub fn set_free_corner(&mut self, free: (f32, f32)) {
        let [bx, by] = self.bounds(self.zoom);
        let (rx, ry) = self.reach();
        self.pos = Some((
            rubber(free.0, bx.0, bx.1, rx),
            rubber(free.1, by.0, by.1, ry),
        ));
    }

    /// The free corner that shows as the current corner (start of a fling).
    pub fn free_corner(&self) -> Option<(f32, f32)> {
        let (zoom, corner) = self.state()?;
        let [bx, by] = self.bounds(zoom);
        let (rx, ry) = self.reach();
        Some((
            unrubber(corner.0, bx.0, bx.1, rx),
            unrubber(corner.1, by.0, by.1, ry),
        ))
    }

    /// Per axis: does the free corner `free` lie past the limits (at the current zoom)?
    pub fn outside(&self, free: (f32, f32)) -> (bool, bool) {
        let [bx, by] = self.bounds(self.zoom);
        (
            free.0 < bx.0 - 0.5 || free.0 > bx.1 + 0.5,
            free.1 < by.0 - 0.5 || free.1 > by.1 + 0.5,
        )
    }

    /// The nearest state inside the limits: the zoom within 1 and the largest, the
    /// source point under window point `focus` staying there as far as possible, the
    /// picture kept to the window.
    pub fn rest(&self, focus: (f32, f32)) -> Option<(f32, (f32, f32))> {
        let mut v = self.clone();
        let anchor = self.to_source(focus.0, focus.1)?;
        v.zoom_at(anchor, focus, self.zoom);
        v.state()
    }

    /// The picture lies past its limits (it should spring back).
    pub fn stretched(&self) -> bool {
        let (Some((z0, c0)), Some((z1, c1))) = (self.state(), self.rest(self.center())) else {
            return false;
        };
        (z0 - z1).abs() > 1e-3 || (c0.0 - c1.0).abs() > 0.5 || (c0.1 - c1.1).abs() > 0.5
    }

    pub fn center(&self) -> (f32, f32) {
        (self.screen.0 / 2.0, self.screen.1 / 2.0)
    }

    /// The state of zoom 1, centered (where a reset goes).
    pub fn home(&self) -> Option<(f32, (f32, f32))> {
        let mut v = self.clone();
        v.reset();
        v.state()
    }
}

/// The picture can be pulled past an edge by at most this part of the window.
const STRETCH: f32 = 0.25;

/// The zoom can be pinched past its limits by at most this much (in ln: ~15 %).
const ZOOM_STRETCH: f32 = 0.14;

/// Resistance at the start of the stretch: the picture moves this part of the fingers'
/// way (and less the further it is pulled).
const STIFFNESS: f32 = 0.5;

/// Rubber band: `x` inside `lo..=hi` stays; past it the excess `e` shrinks to
/// `reach * k e / (reach + k e)`, which never gets to `reach`.
pub fn rubber(x: f32, lo: f32, hi: f32, reach: f32) -> f32 {
    let d = |e: f32| reach * STIFFNESS * e / (reach + STIFFNESS * e);
    if x < lo {
        lo - d(lo - x)
    } else if x > hi {
        hi + d(x - hi)
    } else {
        x
    }
}

/// Inverse of `rubber` (values at or past `reach` count as just short of it).
pub fn unrubber(y: f32, lo: f32, hi: f32, reach: f32) -> f32 {
    let e = |d: f32| {
        let d = d.min(reach * 0.99);
        reach * d / (STIFFNESS * (reach - d))
    };
    if y < lo {
        lo - e(lo - y)
    } else if y > hi {
        hi + e(y - hi)
    } else {
        y
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-3
    }

    /// 2560x720 touchscreen showing a 1920x1080 monitor.
    fn wide() -> Viewport {
        let mut v = Viewport::new(8.0);
        v.set_screen((2560.0, 720.0));
        v.set_source((1920.0, 1080.0));
        v
    }

    #[test]
    fn zoom_one_fits_and_centers() {
        let p = wide().placement().unwrap();
        assert_eq!(p.src, [0.0, 0.0, 1920.0, 1080.0]);
        // Scale 720/1080 = 2/3: 1280 wide, centered.
        assert_eq!(p.screen, [640.0, 0.0, 1280.0, 720.0]);
    }

    #[test]
    fn zooming_fills_the_bars_first() {
        let mut v = wide();
        // Pinch in the middle of the screen, anchored at the middle of the picture.
        v.zoom_at((960.0, 540.0), (1280.0, 360.0), 2.0);
        let p = v.placement().unwrap();
        // Scale 4/3: the full width now fills 2560, the height is cropped to 540.
        assert!(close(p.screen[2], 2560.0) && close(p.screen[3], 720.0));
        assert!(close(p.src[2], 1920.0) && close(p.src[3], 540.0));
        assert!(close(p.src[1], 270.0));
        let (x, y) = v.to_source(1280.0, 360.0).unwrap();
        assert!(close(x, 960.0) && close(y, 540.0));
    }

    #[test]
    fn the_anchor_stays_under_the_fingers() {
        let mut v = wide();
        v.zoom_at((1000.0, 500.0), (1200.0, 400.0), 4.0);
        let (x, y) = v.to_source(1200.0, 400.0).unwrap();
        assert!(close(x, 1000.0) && close(y, 500.0));
        // Two-finger pan: same zoom, fingers moved.
        v.zoom_at((1000.0, 500.0), (1100.0, 300.0), 4.0);
        let (x, y) = v.to_source(1100.0, 300.0).unwrap();
        assert!(close(x, 1000.0) && close(y, 500.0));
    }

    #[test]
    fn a_small_picture_may_sit_anywhere_on_the_window() {
        let mut v = wide();
        // Zoom 1.5 at the right edge: the picture (1920 wide) grows there instead of
        // staying centered, and the point under the fingers stays under them.
        v.zoom_at((1800.0, 540.0), (2440.0, 360.0), 1.5);
        let (x, y) = v.to_source(2440.0, 360.0).unwrap();
        assert!(close(x, 1800.0) && close(y, 540.0));
        let p = v.placement().unwrap();
        assert!(close(p.screen[0] + p.screen[2], 2560.0) && close(p.screen[2], 1920.0));
        // Dragging it past the window's edge stops at the edge.
        v.zoom_at((1800.0, 540.0), (3000.0, 360.0), 1.5);
        let p = v.placement().unwrap();
        assert!(close(p.screen[0], 640.0) && close(p.screen[2], 1920.0));
        assert!(close(p.src[0], 0.0) && close(p.src[2], 1920.0));
        // Zooming out to 1 keeps it on the window.
        v.zoom_at((0.0, 0.0), (0.0, 0.0), 0.5);
        let p = v.placement().unwrap();
        assert_eq!(p.src, [0.0, 0.0, 1920.0, 1080.0]);
        assert!(p.screen[0] >= 0.0 && p.screen[0] + p.screen[2] <= 2560.0 + 1e-3);
        // A reset centers it again.
        v.reset();
        assert_eq!(v.placement().unwrap().screen, [640.0, 0.0, 1280.0, 720.0]);
    }

    #[test]
    fn zooming_out_never_jumps() {
        let mut v = wide();
        v.zoom_at((960.0, 540.0), (1280.0, 360.0), 4.0);
        let mut last = v.placement().unwrap();
        // Fingers pinch together and drift; step by step nothing may leap.
        for i in 1..200 {
            let z = 4.0 - i as f32 * 0.025;
            let at = (1280.0 + i as f32 * 2.0, 360.0 - i as f32 * 0.5);
            let anchor = v.to_source(at.0 - 2.0, at.1 + 0.5).unwrap();
            v.zoom_at(anchor, at, z);
            let p = v.placement().unwrap();
            for k in 0..4 {
                assert!(
                    (p.screen[k] - last.screen[k]).abs() < 40.0,
                    "{i}: {p:?} {last:?}"
                );
            }
            last = p;
        }
        assert_eq!(v.zoom(), 1.0);
    }

    #[test]
    fn the_view_stays_inside_the_picture() {
        let mut v = wide();
        // Try to drag the top left corner to the middle of the screen.
        v.zoom_at((0.0, 0.0), (1280.0, 360.0), 4.0);
        let p = v.placement().unwrap();
        assert_eq!((p.src[0], p.src[1]), (0.0, 0.0));
        v.zoom_at((1920.0, 1080.0), (0.0, 0.0), 4.0);
        let p = v.placement().unwrap();
        assert!(close(p.src[0] + p.src[2], 1920.0) && close(p.src[1] + p.src[3], 1080.0));
    }

    #[test]
    fn zoom_is_limited() {
        let mut v = wide();
        v.zoom_at((0.0, 0.0), (0.0, 0.0), 100.0);
        assert_eq!(v.zoom(), 8.0);
        v.zoom_at((0.0, 0.0), (0.0, 0.0), 0.2);
        assert_eq!(v.zoom(), 1.0);
        assert_eq!(v.placement().unwrap().src, [0.0, 0.0, 1920.0, 1080.0]);
        v.set_max_zoom(0.5);
        assert_eq!(v.zoom(), 1.0);
    }

    #[test]
    fn a_new_frame_size_resets_and_unknown_sizes_place_nothing() {
        let mut v = wide();
        v.zoom_at((960.0, 540.0), (1280.0, 360.0), 3.0);
        v.set_source((1920.0, 1080.0));
        assert_eq!(v.zoom(), 3.0);
        // A smaller window keeps the zoom; the view stays inside the picture.
        v.set_screen((1280.0, 720.0));
        assert_eq!(v.zoom(), 3.0);
        let p = v.placement().unwrap();
        assert!(p.src[0] + p.src[2] <= 1920.0 + 1e-3);
        v.set_source((1280.0, 720.0));
        assert_eq!(v.zoom(), 1.0);
        assert_eq!(Viewport::new(8.0).placement(), None);
    }

    #[test]
    fn rubber_resists_more_the_further_it_goes_and_inverts() {
        assert_eq!(rubber(5.0, 0.0, 10.0, 100.0), 5.0);
        let mut last = 10.0;
        let mut step = f32::MAX;
        for i in 1..100 {
            let y = rubber(10.0 + i as f32 * 20.0, 0.0, 10.0, 100.0);
            assert!(y > last && y - last < step && y < 110.0);
            step = y - last;
            last = y;
            let back = unrubber(y, 0.0, 10.0, 100.0);
            assert!((back - (10.0 + i as f32 * 20.0)).abs() < 0.5, "{i}: {back}");
        }
        assert!(close(
            rubber(-10.0, 0.0, 10.0, 100.0),
            -10.0 * 100.0 * 0.5 / 105.0
        ));
    }

    #[test]
    fn stretching_past_the_edge_and_springing_back() {
        let mut v = wide();
        v.rubber_zoom_in();
        // Pull the top left corner of the picture 400 px to the right of the window's.
        v.stretch_at((0.0, 0.0), (400.0, 0.0), 4.0);
        let (_, c) = v.state().unwrap();
        assert!(c.0 > 0.0 && c.0 < 400.0 * 0.5, "{c:?}");
        assert!(v.stretched());
        // The free state gives back exactly what is shown.
        let (z, anchor) = v.free_anchor((400.0, 0.0)).unwrap();
        assert!(close(z, 4.0) && anchor.0.abs() < 0.5 && anchor.1.abs() < 0.5);
        let (zr, cr) = v.rest(v.center()).unwrap();
        assert!(close(zr, 4.0) && close(cr.0, 0.0) && close(cr.1, 0.0));
        v.set_state(zr, cr);
        assert!(!v.stretched());
    }

    #[test]
    fn stretching_the_zoom_past_its_limits() {
        let mut v = wide();
        v.stretch_at((960.0, 540.0), (1280.0, 360.0), 20.0);
        assert!(v.zoom() > 8.0 && v.zoom() < 8.0 * 1.16, "{}", v.zoom());
        // The anchor stays under the fingers while the zoom is stretched.
        let (x, y) = v.to_source(1280.0, 360.0).unwrap();
        assert!(close(x, 960.0) && close(y, 540.0));
        let (zr, _) = v.rest((1280.0, 360.0)).unwrap();
        assert_eq!(zr, 8.0);
        v.stretch_at((960.0, 540.0), (1280.0, 360.0), 0.3);
        assert!(v.zoom() < 1.0 && v.zoom() > 0.86, "{}", v.zoom());
        assert!(v.placement().is_some());
        let (zr, cr) = v.rest(v.center()).unwrap();
        assert_eq!(zr, 1.0);
        assert!(close(cr.0, 640.0) && close(cr.1, 0.0), "{cr:?}");
    }

    #[test]
    fn inside_the_limits_stretching_is_plain_zooming() {
        let mut a = wide();
        let mut b = wide();
        a.zoom_at((1000.0, 500.0), (1200.0, 400.0), 3.0);
        b.stretch_at((1000.0, 500.0), (1200.0, 400.0), 3.0);
        assert_eq!(a.placement(), b.placement());
        assert!(!b.stretched());
        assert_eq!(b.home().unwrap(), (1.0, (640.0, 0.0)));
    }

    impl Viewport {
        fn rubber_zoom_in(&mut self) {
            self.zoom_at((960.0, 540.0), (1280.0, 360.0), 4.0);
        }
    }
}
