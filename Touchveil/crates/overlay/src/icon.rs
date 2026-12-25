//! Touchveil's own icon: a fingertip touching above wisps of fog. Drawn here for the tray, so it does not depend on the icon theme (whose
//! "input-touchscreen" often looks like a menu symbol). `packaging/touchveil.svg` is the
//! same shape for the app menu.

/// Color of the icon (the default fog color).
const COLOR: [u8; 3] = [0xdf, 0xe6, 0xef];
/// Color and strength of the outline that keeps the icon visible on light bars.
const OUTLINE: [u8; 3] = [0x2b, 0x35, 0x44];
const OUTLINE_ALPHA: f32 = 0.85;
/// Width of the outline (the icon goes from -1 to 1).
const OUTLINE_WIDTH: f32 = 0.075;
/// Sizes handed to the tray; it picks the one that fits.
pub const SIZES: [u32; 4] = [16, 22, 32, 64];

/// Fog wisps: (height, wave amplitude, wave phase, left end, right end).
const WISPS: [(f32, f32, f32, f32, f32); 3] = [
    (0.2, 0.07, 0.0, -0.8, 0.85),
    (0.48, 0.07, 1.3, -0.6, 0.8),
    (0.74, 0.06, 2.1, -0.85, 0.5),
];

/// Coverage 0..1 of the icon at (x, y), both from -1 to 1: a fingertip with touch
/// ripples above wisps of fog. All lines are `grow` wider on each side.
fn coverage(x: f32, y: f32, grow: f32) -> f32 {
    let mut a: f32 = 0.0;
    // The fingertip and two ripples, open towards the fog.
    let d = (x + 0.1).hypot(y + 0.25);
    if d < 0.17 + grow {
        a = 1.0;
    }
    if y < -0.05 + grow {
        if (d - 0.33).abs() < 0.045 + grow {
            a = a.max(0.75);
        }
        if (d - 0.52).abs() < 0.045 + grow {
            a = a.max(0.45);
        }
    }
    // The fog.
    for (cy, amp, phase, left, right) in WISPS {
        let wy = cy + amp * (x * 6.0 + phase).sin();
        if x > left - grow && x < right + grow && (y - wy).abs() < 0.075 + grow {
            a = a.max(0.95);
        }
    }
    a
}

/// The icon as ARGB32 in network byte order (what StatusNotifierItem expects), `n`×`n`,
/// smoothed with 4×4 samples per pixel.
pub fn argb(n: u32) -> Vec<u8> {
    const SS: u32 = 4;
    let mut out = Vec::with_capacity((n * n * 4) as usize);
    let n_f = n as f32;
    for j in 0..n {
        for i in 0..n {
            // Coverage of the icon itself, and of the outline where it shows through.
            let (mut icon, mut outline) = (0.0, 0.0);
            for v in 0..SS {
                for u in 0..SS {
                    let x = (i as f32 + (u as f32 + 0.5) / SS as f32) / n_f * 2.0 - 1.0;
                    let y = (j as f32 + (v as f32 + 0.5) / SS as f32) / n_f * 2.0 - 1.0;
                    let a = coverage(x, y, 0.0);
                    icon += a;
                    outline += (1.0 - a) * OUTLINE_ALPHA * coverage(x, y, OUTLINE_WIDTH);
                }
            }
            let sum = icon + outline;
            out.push((sum / (SS * SS) as f32 * 255.0).round() as u8);
            let share = if sum > 0.0 { icon / sum } else { 0.0 };
            for (c, o) in COLOR.iter().zip(OUTLINE) {
                out.push((f32::from(*c) * share + f32::from(o) * (1.0 - share)).round() as u8);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn alpha(px: &[u8], n: u32, x: u32, y: u32) -> u8 {
        px[((y * n + x) * 4) as usize]
    }

    #[test]
    fn icon_is_a_touch_above_fog() {
        let n = 64;
        let px = argb(n);
        assert_eq!(px.len(), (n * n * 4) as usize);
        assert_eq!(alpha(&px, n, 0, 0), 0, "transparent corner");
        assert_eq!(alpha(&px, n, 29, 24), 255, "fingertip");
        assert_eq!(
            coverage(-0.1, 0.0, 0.0),
            0.0,
            "ripples stay above the fingertip"
        );
        assert!(alpha(&px, n, 32, 39) > 200, "first wisp of fog");
        assert_eq!(alpha(&px, n, 62, 60), 0, "fog ends before the edge");
    }

    /// Light on dark bars and dark on light ones, in the smallest size too.
    #[test]
    fn icon_shows_on_any_bar() {
        for n in SIZES {
            let px = argb(n);
            for bar in [255.0, 0.0] {
                let strongest = px
                    .chunks(4)
                    .map(|p| (f32::from(p[2]) - bar).abs() * f32::from(p[0]) / 255.0)
                    .fold(0.0, f32::max);
                assert!(strongest > 110.0, "size {n} on {bar}: {strongest}");
            }
        }
    }
}
