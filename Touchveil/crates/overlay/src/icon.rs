//! Touchveil's own icon: a fingertip touching above wisps of fog. Drawn here for the tray, so it does not depend on the icon theme (whose
//! "input-touchscreen" often looks like a menu symbol). `packaging/touchveil.svg` is the
//! same shape for the app menu.

/// Color of the icon (the default fog color).
const COLOR: [u8; 3] = [0xdf, 0xe6, 0xef];
/// Sizes handed to the tray; it picks the one that fits.
pub const SIZES: [u32; 4] = [16, 22, 32, 64];

/// Fog wisps: (height, wave amplitude, wave phase, left end, right end).
const WISPS: [(f32, f32, f32, f32, f32); 3] = [
    (0.2, 0.07, 0.0, -0.8, 0.85),
    (0.48, 0.07, 1.3, -0.6, 0.8),
    (0.74, 0.06, 2.1, -0.85, 0.5),
];

/// Coverage 0..1 of the icon at (x, y), both from -1 to 1: a fingertip with touch
/// ripples above wisps of fog.
fn coverage(x: f32, y: f32) -> f32 {
    let mut a: f32 = 0.0;
    // The fingertip and two ripples, open towards the fog.
    let d = (x + 0.1).hypot(y + 0.25);
    if d < 0.17 {
        a = 1.0;
    }
    if y < -0.05 {
        if (d - 0.33).abs() < 0.045 {
            a = a.max(0.75);
        }
        if (d - 0.52).abs() < 0.045 {
            a = a.max(0.45);
        }
    }
    // The fog.
    for (cy, amp, phase, left, right) in WISPS {
        let wy = cy + amp * (x * 6.0 + phase).sin();
        if x > left && x < right && (y - wy).abs() < 0.075 {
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
            let mut sum = 0.0;
            for v in 0..SS {
                for u in 0..SS {
                    let x = (i as f32 + (u as f32 + 0.5) / SS as f32) / n_f * 2.0 - 1.0;
                    let y = (j as f32 + (v as f32 + 0.5) / SS as f32) / n_f * 2.0 - 1.0;
                    sum += coverage(x, y);
                }
            }
            let alpha = (sum / (SS * SS) as f32 * 255.0).round() as u8;
            out.extend_from_slice(&[alpha, COLOR[0], COLOR[1], COLOR[2]]);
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
        assert_eq!(alpha(&px, n, 29, 31), 0, "ripples stay above the fingertip");
        assert!(alpha(&px, n, 32, 39) > 200, "first wisp of fog");
        assert_eq!(alpha(&px, n, 62, 60), 0, "fog ends before the edge");
    }
}
