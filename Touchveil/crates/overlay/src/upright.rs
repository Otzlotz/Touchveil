//! Turns captured pixels into an upright RGBA picture: decodes the pixel format, undoes
//! `y_invert` and, for rotated or flipped monitors, the monitor's transform.
//!
//! wlr-screencopy does not say in which orientation a frame is. wlroots compositors (and
//! Hyprland before its screenshare rework) hand out the monitor's framebuffer as the
//! panel scans it out, so a monitor rotated by 90 degrees arrives lying on its side;
//! clients such as grim turn it with the monitor's `wl_output` transform. Hyprland 0.57
//! renders the frames upright. [`decide`] tells the two apart (see `[mirror] transform`).

use wayland_client::protocol::wl_shm;

/// A `wl_output` transform: 0 to 3 turn the picture by that many quarter turns
/// clockwise (as seen on the panel), 4 to 7 mirror it horizontally first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Transform(u8);

impl Transform {
    pub const NORMAL: Self = Self(0);

    /// From the `wl_output` value; unknown values count as normal.
    pub fn from_wl(v: u32) -> Self {
        Self(if v < 8 { v as u8 } else { 0 })
    }

    pub fn is_normal(self) -> bool {
        self.0 == 0
    }

    /// Width and height trade places.
    pub fn swaps_axes(self) -> bool {
        self.0 % 2 == 1
    }

    /// Size of the upright picture made from a frame of `w` x `h`.
    pub fn upright_size(self, w: u32, h: u32) -> (u32, u32) {
        if self.swaps_axes() {
            (h, w)
        } else {
            (w, h)
        }
    }

    /// Frame pixel that ends up at `(x, y)` of the upright picture; `w` x `h` is the
    /// size of the frame. Same convention as grim: mirror first, then turn.
    pub fn source(self, x: u32, y: u32, w: u32, h: u32) -> (u32, u32) {
        let (fx, fy) = match self.0 % 4 {
            0 => (x, y),
            1 => (y, h - 1 - x),
            2 => (w - 1 - x, h - 1 - y),
            _ => (w - 1 - y, x),
        };
        if self.0 >= 4 {
            (w - 1 - fx, fy)
        } else {
            (fx, fy)
        }
    }
}

/// `[mirror] transform`: how frames of rotated or flipped monitors are turned upright.
#[derive(serde::Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Find out from the frame's size, the compositor and the monitor's transform.
    #[default]
    Auto,
    /// Frames are already upright (Hyprland 0.57 and later).
    Upright,
    /// Frames come as the panel shows them: turn them with the monitor's transform
    /// (wlroots compositors such as Sway, older Hyprland).
    Output,
}

/// How to turn frames of a monitor with transform `t` upright.
///
/// `frame`: size of a captured frame; `expected`: size of what was captured in the
/// monitor's logical orientation (the region, or the whole monitor), if known;
/// `hyprland`: the compositor is Hyprland.
pub fn decide(
    mode: Mode,
    t: Transform,
    frame: (u32, u32),
    expected: Option<(i32, i32)>,
    hyprland: bool,
) -> Transform {
    match mode {
        Mode::Upright => return Transform::NORMAL,
        Mode::Output => return t,
        Mode::Auto => {}
    }
    if t.is_normal() {
        return t;
    }
    // A quarter turn shows in the frame's shape, unless the area is (nearly) square.
    if t.swaps_axes() {
        if let Some((ew, eh)) = expected.filter(|&(w, h)| w > 0 && h > 0) {
            let (fw, fh) = (frame.0 as f32, frame.1 as f32);
            let (ew, eh) = (ew as f32, eh as f32);
            let ratio = |a: f32, b: f32| (a / b).max(b / a);
            if fw > 0.0 && fh > 0.0 && ratio(ew, eh) > 1.05 {
                let upright = (fw > fh) == (ew > eh);
                return if upright { Transform::NORMAL } else { t };
            }
        }
    }
    // Half turns and flips look the same either way: go by the compositor.
    if hyprland {
        Transform::NORMAL
    } else {
        t
    }
}

/// Pixel formats the mirror can read from shared memory.
pub fn supported(format: wl_shm::Format) -> bool {
    decoder(format).is_some()
}

/// Reads one pixel (4 bytes in memory) as RGBA.
type Decoder = fn(&[u8; 4]) -> [u8; 4];

fn decoder(format: wl_shm::Format) -> Option<Decoder> {
    use wl_shm::Format as F;
    // Little endian throughout: ARGB8888 is B, G, R, A in memory.
    Some(match format {
        F::Argb8888 => |s| [s[2], s[1], s[0], s[3]],
        F::Xrgb8888 => |s| [s[2], s[1], s[0], 255],
        F::Abgr8888 => |s| [s[0], s[1], s[2], s[3]],
        F::Xbgr8888 => |s| [s[0], s[1], s[2], 255],
        // 10 bits per color (monitors with a 10 bit mode): keep the top 8.
        F::Argb2101010 => |s| {
            let (r, g, b, a) = split_1010102(s);
            [b, g, r, a]
        },
        F::Xrgb2101010 => |s| {
            let (r, g, b, _) = split_1010102(s);
            [b, g, r, 255]
        },
        F::Abgr2101010 => |s| {
            let (r, g, b, a) = split_1010102(s);
            [r, g, b, a]
        },
        F::Xbgr2101010 => |s| {
            let (r, g, b, _) = split_1010102(s);
            [r, g, b, 255]
        },
        _ => return None,
    })
}

/// The fields of a 2:10:10:10 pixel from the lowest bits up, reduced to 8 bits each.
fn split_1010102(s: &[u8; 4]) -> (u8, u8, u8, u8) {
    let v = u32::from_le_bytes(*s);
    let c = |shift: u32| ((v >> shift) & 0x3ff) as u16 >> 2;
    (c(0) as u8, c(10) as u8, c(20) as u8, ((v >> 30) * 85) as u8)
}

/// Converts a frame of `w` x `h` (rows `stride` bytes apart) into the upright RGBA
/// picture `dst` of `t.upright_size(w, h)`. Unsupported formats leave `dst` as it is.
#[allow(clippy::too_many_arguments)]
pub fn convert(
    src: &[u8],
    dst: &mut [u8],
    format: wl_shm::Format,
    w: u32,
    h: u32,
    stride: u32,
    y_invert: bool,
    t: Transform,
) {
    let Some(decode) = decoder(format) else {
        return;
    };
    let (uw, uh) = t.upright_size(w, h);
    if w == 0 || h == 0 {
        return;
    }
    let stride = stride as usize;
    if t.is_normal() {
        // Row by row: the common case, kept simple for the optimizer.
        for (y, out) in dst
            .chunks_exact_mut(uw as usize * 4)
            .take(uh as usize)
            .enumerate()
        {
            let sy = if y_invert { h as usize - 1 - y } else { y };
            let row = &src[sy * stride..sy * stride + w as usize * 4];
            for (s, d) in row
                .as_chunks::<4>()
                .0
                .iter()
                .zip(out.as_chunks_mut::<4>().0)
            {
                *d = decode(s);
            }
        }
        return;
    }
    // The source offset is affine in (x, y): one step right or down in the picture is a
    // fixed step in the frame. Tiles keep the column-wise reads of a turn in the cache.
    let offset = |x: u32, y: u32| {
        let (sx, sy) = t.source(x, y, w, h);
        let sy = if y_invert { h - 1 - sy } else { sy };
        (sy as usize * stride + sx as usize * 4) as isize
    };
    let origin = offset(0, 0);
    let step_x = if uw > 1 { offset(1, 0) - origin } else { 0 };
    let step_y = if uh > 1 { offset(0, 1) - origin } else { 0 };
    const TILE: usize = 32;
    let (uw, uh) = (uw as usize, uh as usize);
    for ty in (0..uh).step_by(TILE) {
        for tx in (0..uw).step_by(TILE) {
            for y in ty..(ty + TILE).min(uh) {
                let row = origin + y as isize * step_y;
                let out = &mut dst[(y * uw + tx) * 4..(y * uw + (tx + TILE).min(uw)) * 4];
                for (i, d) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let p = (row + (tx + i) as isize * step_x) as usize;
                    *d = decode(src[p..p + 4].try_into().unwrap());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 3 x 2 frame whose pixels are numbered 0..6 in the red channel (XBGR8888).
    fn numbered() -> Vec<u8> {
        (0..6u8).flat_map(|i| [i, 0, 0, 0]).collect()
    }

    fn reds(t: Transform, y_invert: bool) -> Vec<u8> {
        let (uw, uh) = t.upright_size(3, 2);
        let mut dst = vec![0u8; (uw * uh * 4) as usize];
        convert(
            &numbered(),
            &mut dst,
            wl_shm::Format::Xbgr8888,
            3,
            2,
            12,
            y_invert,
            t,
        );
        dst.chunks(4).map(|p| p[0]).collect()
    }

    #[test]
    fn turns_like_grim() {
        // Frame:  0 1 2
        //         3 4 5
        assert_eq!(reds(Transform(0), false), [0, 1, 2, 3, 4, 5]);
        // A quarter turn clockwise: the left column becomes the top row, read upwards.
        assert_eq!(reds(Transform(1), false), [3, 0, 4, 1, 5, 2]);
        assert_eq!(reds(Transform(2), false), [5, 4, 3, 2, 1, 0]);
        assert_eq!(reds(Transform(3), false), [2, 5, 1, 4, 0, 3]);
        // Flipped: mirrored left to right first.
        assert_eq!(reds(Transform(4), false), [2, 1, 0, 5, 4, 3]);
        assert_eq!(reds(Transform(5), false), [5, 2, 4, 1, 3, 0]);
        assert_eq!(reds(Transform(6), false), [3, 4, 5, 0, 1, 2]);
        assert_eq!(reds(Transform(7), false), [0, 3, 1, 4, 2, 5]);
    }

    #[test]
    fn y_invert_comes_first() {
        assert_eq!(reds(Transform(0), true), [3, 4, 5, 0, 1, 2]);
        // The frame is read bottom row first, then turned.
        assert_eq!(reds(Transform(1), true), [0, 3, 1, 4, 2, 5]);
    }

    #[test]
    fn every_transform_is_a_permutation() {
        for t in 0..8 {
            let mut r = reds(Transform(t), false);
            r.sort();
            assert_eq!(r, [0, 1, 2, 3, 4, 5], "transform {t}");
        }
    }

    #[test]
    fn decides_by_shape_then_compositor() {
        let t90 = Transform(1);
        let t180 = Transform(2);
        let portrait = Some((1440, 2560));
        // A monitor turned to portrait: a landscape frame still needs turning.
        assert_eq!(decide(Mode::Auto, t90, (2560, 1440), portrait, true), t90);
        assert_eq!(
            decide(Mode::Auto, t90, (1440, 2560), portrait, false),
            Transform::NORMAL
        );
        // Square area or no size known: by compositor.
        assert_eq!(
            decide(Mode::Auto, t90, (800, 800), Some((800, 800)), true),
            Transform::NORMAL
        );
        assert_eq!(decide(Mode::Auto, t90, (800, 600), None, false), t90);
        assert_eq!(
            decide(Mode::Auto, t180, (1920, 1080), Some((1920, 1080)), true),
            Transform::NORMAL
        );
        assert_eq!(
            decide(Mode::Auto, t180, (1920, 1080), Some((1920, 1080)), false),
            t180
        );
        // Explicit settings win; a normal monitor never turns.
        assert_eq!(
            decide(Mode::Upright, t90, (2560, 1440), portrait, false),
            Transform::NORMAL
        );
        assert_eq!(decide(Mode::Output, t180, (1, 1), None, true), t180);
        assert_eq!(
            decide(Mode::Auto, Transform::NORMAL, (2560, 1440), portrait, false),
            Transform::NORMAL
        );
    }

    #[test]
    fn reads_ten_bit_pixels() {
        // XRGB2101010: R = 1023, G = 512, B = 4 -> 255, 128, 1.
        let v: u32 = (1023 << 20) | (512 << 10) | 4;
        let mut dst = [0u8; 4];
        convert(
            &v.to_le_bytes(),
            &mut dst,
            wl_shm::Format::Xrgb2101010,
            1,
            1,
            4,
            false,
            Transform::NORMAL,
        );
        assert_eq!(dst, [255, 128, 1, 255]);
        // ABGR2101010 with alpha 2 of 3.
        let v: u32 = (2 << 30) | (4 << 20) | (512 << 10) | 1023;
        convert(
            &v.to_le_bytes(),
            &mut dst,
            wl_shm::Format::Abgr2101010,
            1,
            1,
            4,
            false,
            Transform::NORMAL,
        );
        assert_eq!(dst, [255, 128, 1, 170]);
        assert!(!supported(wl_shm::Format::Rgb565));
    }
}
