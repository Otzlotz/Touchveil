//! Is an icon easy to see on its tile? Compares its average color with the tile's. The
//! layout editor points out icons with a low contrast (it never forbids them).

use crate::config::{Color, Theme};

/// Contrast below which an icon is hard to see. Less than the 3:1 WCAG asks for, because
/// colorful icons average out darker than they look.
pub const LOW: f32 = 2.5;

/// Average color of a picture from its RGBA pixels (alpha not multiplied in); see-through
/// pixels count less. `None`: nothing to see.
pub fn average(px: impl IntoIterator<Item = [u8; 4]>) -> Option<Color> {
    let mut sum = [0u64; 4];
    for [r, g, b, a] in px {
        for (s, c) in sum.iter_mut().zip([r, g, b, 1]) {
            *s += u64::from(c) * u64::from(a);
        }
    }
    let [r, g, b, a] = sum;
    (a > 0).then(|| {
        let c = |s: u64| (s / a) as u8;
        Color([c(r), c(g), c(b), 0xff])
    })
}

/// Contrast (1 to 21, as WCAG defines it) of an icon's color with the tiles.
pub fn with_tile(icon: Color, theme: &Theme) -> f32 {
    let Color([r, g, b, _]) = theme.panel;
    let tile = luminance(over(theme.widget, Color([r, g, b, 0xff])));
    let icon = luminance(icon);
    (icon.max(tile) + 0.05) / (icon.min(tile) + 0.05)
}

/// `top` drawn over the opaque `below`.
fn over(top: Color, below: Color) -> Color {
    let a = f32::from(top.0[3]) / 255.0;
    let m = |i: usize| (f32::from(top.0[i]) * a + f32::from(below.0[i]) * (1.0 - a)).round() as u8;
    Color([m(0), m(1), m(2), 0xff])
}

fn luminance(c: Color) -> f32 {
    let l = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * l(c.0[0]) + 0.7152 * l(c.0[1]) + 0.0722 * l(c.0[2])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn average_ignores_what_is_see_through() {
        let dark = [0x44, 0x44, 0x44, 0xff];
        assert_eq!(average([dark, [255, 255, 255, 0]]), Some(Color(dark)));
        assert_eq!(
            average([[0, 0, 0, 255], [200, 100, 50, 255]]),
            Some(Color([100, 50, 25, 255]))
        );
        assert_eq!(average([[255, 255, 255, 0]]), None);
        assert_eq!(average([]), None);
    }

    #[test]
    fn dark_icons_have_a_low_contrast_on_a_dark_tile() {
        let mut t = Theme::default();
        let (dark, white) = (Color([0x44, 0x44, 0x44, 0xff]), Color([0xff; 4]));
        assert!(with_tile(dark, &t) < LOW);
        assert!(with_tile(white, &t) > 10.0);
        // The other way round on a light panel seen through the tile.
        t.panel = white;
        t.widget = Color([0, 0, 0, 0]);
        assert!(with_tile(dark, &t) > LOW);
        assert!((with_tile(white, &t) - 1.0).abs() < 0.01);
        assert!((with_tile(Color([0, 0, 0, 0xff]), &t) - 21.0).abs() < 0.01);
    }
}
