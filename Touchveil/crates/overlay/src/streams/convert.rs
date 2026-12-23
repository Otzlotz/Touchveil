//! Turns a video frame of a PipeWire stream into RGBA, scaled down to fit a size.
//!
//! Senders can be any program, so the common raw formats of screens, cameras and video
//! players are understood, plus MJPEG (most USB cameras). Scaling picks the nearest
//! source pixel: previews are small and the full view is rarely larger than the
//! touchscreen, so this is enough and cheap.

use crate::mirror::Frame;
use layer_shika::slint::{Rgba8Pixel, SharedPixelBuffer};

/// Pixel formats a stream can deliver.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pix {
    Rgba,
    Rgbx,
    Bgra,
    Bgrx,
    Argb,
    Xrgb,
    Abgr,
    Xbgr,
    Rgb,
    Bgr,
    Gray8,
    /// Packed 4:2:2, Y0 U Y1 V.
    Yuy2,
    /// Packed 4:2:2, Y0 V Y1 U.
    Yvyu,
    /// Packed 4:2:2, U Y0 V Y1.
    Uyvy,
    /// Y plane, then interleaved U V at half size.
    Nv12,
    /// Y plane, then interleaved V U at half size.
    Nv21,
    /// Y, U, V planes; U and V at half size.
    I420,
    /// Y, V, U planes; V and U at half size.
    Yv12,
    /// Every buffer is a JPEG picture.
    Mjpg,
}

impl Pix {
    /// Number of planes.
    pub fn planes(self) -> usize {
        match self {
            Pix::Nv12 | Pix::Nv21 => 2,
            Pix::I420 | Pix::Yv12 => 3,
            _ => 1,
        }
    }

    /// Bytes per pixel of the first plane (0 for MJPEG).
    fn bpp(self) -> usize {
        match self {
            Pix::Rgba
            | Pix::Rgbx
            | Pix::Bgra
            | Pix::Bgrx
            | Pix::Argb
            | Pix::Xrgb
            | Pix::Abgr
            | Pix::Xbgr => 4,
            Pix::Rgb | Pix::Bgr => 3,
            Pix::Yuy2 | Pix::Yvyu | Pix::Uyvy => 2,
            Pix::Gray8 | Pix::Nv12 | Pix::Nv21 | Pix::I420 | Pix::Yv12 => 1,
            Pix::Mjpg => 0,
        }
    }

    /// Smallest stride of plane `i` for a frame `w` pixels wide.
    pub fn min_stride(self, i: usize, w: usize) -> usize {
        match (self, i) {
            (_, 0) => w * self.bpp(),
            (Pix::Nv12 | Pix::Nv21, _) => w.div_ceil(2) * 2,
            _ => w.div_ceil(2),
        }
    }

    /// Rows of plane `i` for a frame `h` pixels high.
    pub fn rows(self, i: usize, h: usize) -> usize {
        if i == 0 {
            h
        } else {
            h.div_ceil(2)
        }
    }
}

/// One plane of a frame: its bytes, starting at the first row.
#[derive(Clone, Copy)]
pub struct Plane<'a> {
    pub data: &'a [u8],
    pub stride: usize,
}

impl<'a> Plane<'a> {
    fn row(&self, y: usize) -> &'a [u8] {
        let start = y * self.stride;
        self.data.get(start..).unwrap_or(&[])
    }
}

/// Size of the picture shown for a `w`x`h` frame within `max`: the same shape, never
/// larger than the frame.
pub fn fit(w: u32, h: u32, max: (u32, u32)) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (0, 0);
    }
    let (mw, mh) = (max.0.max(1), max.1.max(1));
    if w <= mw && h <= mh {
        return (w, h);
    }
    let s = (mw as f64 / w as f64).min(mh as f64 / h as f64);
    (
        ((w as f64 * s).round() as u32).clamp(1, mw),
        ((h as f64 * s).round() as u32).clamp(1, mh),
    )
}

/// Converts a raw frame. `planes` must hold `pix.planes()` planes, each with at least
/// `rows` rows of `min_stride` bytes; otherwise the frame is refused.
pub fn convert(
    pix: Pix,
    w: u32,
    h: u32,
    planes: &[Plane],
    max: (u32, u32),
) -> Result<Frame, String> {
    if pix == Pix::Mjpg {
        return Err("MJPEG goes through decode_jpeg".into());
    }
    let (wu, hu) = (w as usize, h as usize);
    if wu == 0 || hu == 0 {
        return Err("empty frame".into());
    }
    if planes.len() < pix.planes() {
        return Err(format!(
            "{pix:?}: {} of {} planes",
            planes.len(),
            pix.planes()
        ));
    }
    for (i, p) in planes.iter().take(pix.planes()).enumerate() {
        let need = pix.min_stride(i, wu);
        let rows = pix.rows(i, hu);
        if p.stride < need || p.data.len() < (rows - 1) * p.stride + need {
            return Err(format!("{pix:?}: plane {i} is too small"));
        }
    }
    let (ow, oh) = fit(w, h, max);
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(ow, oh);
    let xs: Vec<usize> = (0..ow as usize).map(|x| x * wu / ow as usize).collect();
    let bytes = out.make_mut_bytes();
    for (oy, dst) in bytes.chunks_exact_mut(ow as usize * 4).enumerate() {
        let y = oy * hu / oh as usize;
        convert_row(pix, planes, y, &xs, dst);
    }
    Ok(out)
}

fn convert_row(pix: Pix, planes: &[Plane], y: usize, xs: &[usize], dst: &mut [u8]) {
    let row = planes[0].row(y);
    // Byte positions of R, G, B and alpha (None: opaque) in a 4-byte pixel.
    let four = |dst: &mut [u8], r: usize, g: usize, b: usize, a: Option<usize>| {
        for (d, &x) in dst.as_chunks_mut::<4>().0.iter_mut().zip(xs) {
            let s = &row[x * 4..x * 4 + 4];
            *d = [s[r], s[g], s[b], a.map_or(255, |a| s[a])];
        }
    };
    match pix {
        Pix::Rgba => four(dst, 0, 1, 2, Some(3)),
        Pix::Rgbx => four(dst, 0, 1, 2, None),
        Pix::Bgra => four(dst, 2, 1, 0, Some(3)),
        Pix::Bgrx => four(dst, 2, 1, 0, None),
        Pix::Argb => four(dst, 1, 2, 3, Some(0)),
        Pix::Xrgb => four(dst, 1, 2, 3, None),
        Pix::Abgr => four(dst, 3, 2, 1, Some(0)),
        Pix::Xbgr => four(dst, 3, 2, 1, None),
        Pix::Rgb | Pix::Bgr => {
            let (r, b) = if pix == Pix::Rgb { (0, 2) } else { (2, 0) };
            for (d, &x) in dst.as_chunks_mut::<4>().0.iter_mut().zip(xs) {
                let s = &row[x * 3..x * 3 + 3];
                *d = [s[r], s[1], s[b], 255];
            }
        }
        Pix::Gray8 => {
            for (d, &x) in dst.as_chunks_mut::<4>().0.iter_mut().zip(xs) {
                let v = row[x];
                *d = [v, v, v, 255];
            }
        }
        Pix::Yuy2 | Pix::Yvyu | Pix::Uyvy => {
            // Offsets of Y (even pixel), U and V in each 4-byte pair of pixels.
            let (y0, u, v) = match pix {
                Pix::Yuy2 => (0, 1, 3),
                Pix::Yvyu => (0, 3, 1),
                _ => (1, 0, 2),
            };
            for (d, &x) in dst.as_chunks_mut::<4>().0.iter_mut().zip(xs) {
                let pair = &row[(x / 2) * 4..(x / 2) * 4 + 4];
                let luma = pair[y0 + (x & 1) * 2];
                *d = yuv(luma, pair[u], pair[v]);
            }
        }
        Pix::Nv12 | Pix::Nv21 => {
            let uv = planes[1].row(y / 2);
            let (u, v) = if pix == Pix::Nv12 { (0, 1) } else { (1, 0) };
            for (d, &x) in dst.as_chunks_mut::<4>().0.iter_mut().zip(xs) {
                let c = (x / 2) * 2;
                *d = yuv(row[x], uv[c + u], uv[c + v]);
            }
        }
        Pix::I420 | Pix::Yv12 => {
            let (pu, pv) = if pix == Pix::I420 { (1, 2) } else { (2, 1) };
            let (us, vs) = (planes[pu].row(y / 2), planes[pv].row(y / 2));
            for (d, &x) in dst.as_chunks_mut::<4>().0.iter_mut().zip(xs) {
                *d = yuv(row[x], us[x / 2], vs[x / 2]);
            }
        }
        Pix::Mjpg => {}
    }
}

/// BT.601, limited range (what cameras and most video use), in fixed point.
fn yuv(y: u8, u: u8, v: u8) -> [u8; 4] {
    let c = (i32::from(y) - 16).max(0) * 298;
    let d = i32::from(u) - 128;
    let e = i32::from(v) - 128;
    let clamp = |x: i32| ((x + 128) >> 8).clamp(0, 255) as u8;
    [
        clamp(c + 409 * e),
        clamp(c - 100 * d - 208 * e),
        clamp(c + 516 * d),
        255,
    ]
}

/// Decodes one MJPEG frame and scales it down to `max`.
pub fn decode_jpeg(data: &[u8], max: (u32, u32)) -> Result<Frame, String> {
    use zune_core::bytestream::ZCursor;
    use zune_core::colorspace::ColorSpace;
    use zune_core::options::DecoderOptions;
    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGBA)
        .set_max_width(16384)
        .set_max_height(16384);
    let mut dec = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(data), options);
    let pixels = dec.decode().map_err(|e| format!("JPEG: {e:?}"))?;
    let (w, h) = dec.dimensions().ok_or("JPEG without size")?;
    let plane = Plane {
        data: &pixels,
        stride: w * 4,
    };
    convert(Pix::Rgba, w as u32, h as u32, &[plane], max)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rgba(f: &Frame) -> Vec<[u8; 4]> {
        f.as_bytes().as_chunks::<4>().0.to_vec()
    }

    #[test]
    fn fit_keeps_the_shape_and_never_grows() {
        assert_eq!(fit(1920, 1080, (480, 480)), (480, 270));
        assert_eq!(fit(1080, 1920, (480, 480)), (270, 480));
        assert_eq!(fit(320, 240, (4096, 4096)), (320, 240));
        assert_eq!(fit(0, 10, (100, 100)), (0, 0));
    }

    #[test]
    fn packed_rgb_formats_end_up_as_rgba() {
        let px = [10u8, 20, 30, 40];
        let one = |pix| {
            let p = Plane {
                data: &px,
                stride: 4,
            };
            rgba(&convert(pix, 1, 1, &[p], (8, 8)).unwrap())[0]
        };
        assert_eq!(one(Pix::Rgba), [10, 20, 30, 40]);
        assert_eq!(one(Pix::Rgbx), [10, 20, 30, 255]);
        assert_eq!(one(Pix::Bgra), [30, 20, 10, 40]);
        assert_eq!(one(Pix::Bgrx), [30, 20, 10, 255]);
        assert_eq!(one(Pix::Argb), [20, 30, 40, 10]);
        assert_eq!(one(Pix::Xbgr), [40, 30, 20, 255]);
        let p = Plane {
            data: &px[..3],
            stride: 3,
        };
        let bgr = convert(Pix::Bgr, 1, 1, &[p], (8, 8)).unwrap();
        assert_eq!(rgba(&bgr)[0], [30, 20, 10, 255]);
    }

    #[test]
    fn yuv_formats_agree() {
        // 2x2 frame: white, black / grey, a red-ish colour, in every YUV layout.
        let (wy, by, gy) = (235u8, 16u8, 126u8);
        let (ry, ru, rv) = (81u8, 90u8, 240u8);
        // The 2x2 frame has one chroma sample; make it neutral except where stated.
        let yuy2 = [wy, 128, by, 128, gy, 128, gy, 128];
        let f = convert(
            Pix::Yuy2,
            2,
            2,
            &[Plane {
                data: &yuy2,
                stride: 4,
            }],
            (8, 8),
        )
        .unwrap();
        let px = rgba(&f);
        assert_eq!(px[0], [255, 255, 255, 255]);
        assert_eq!(px[1], [0, 0, 0, 255]);
        assert!(px[2][0].abs_diff(128) <= 1 && px[2][0] == px[2][1]);

        let uyvy = [128, wy, 128, by, 128, gy, 128, gy];
        let g = convert(
            Pix::Uyvy,
            2,
            2,
            &[Plane {
                data: &uyvy,
                stride: 4,
            }],
            (8, 8),
        )
        .unwrap();
        assert_eq!(rgba(&g), px);

        // Red: same in NV12, NV21, I420 and YV12.
        let y = [ry, ry, ry, ry];
        let red = |pix, planes: &[Plane]| rgba(&convert(pix, 2, 2, planes, (8, 8)).unwrap())[3];
        let yp = Plane {
            data: &y,
            stride: 2,
        };
        let nv12 = red(
            Pix::Nv12,
            &[
                yp,
                Plane {
                    data: &[ru, rv],
                    stride: 2,
                },
            ],
        );
        let nv21 = red(
            Pix::Nv21,
            &[
                yp,
                Plane {
                    data: &[rv, ru],
                    stride: 2,
                },
            ],
        );
        let u = Plane {
            data: &[ru],
            stride: 1,
        };
        let v = Plane {
            data: &[rv],
            stride: 1,
        };
        let i420 = red(Pix::I420, &[yp, u, v]);
        let yv12 = red(Pix::Yv12, &[yp, v, u]);
        assert_eq!(nv12, nv21);
        assert_eq!(nv12, i420);
        assert_eq!(nv12, yv12);
        assert!(nv12[0] > 240 && nv12[1] < 20 && nv12[2] < 20, "{nv12:?}");
    }

    #[test]
    fn scaling_samples_the_nearest_pixel_and_honours_the_stride() {
        // 4x2 RGBA with 2 bytes of padding per row; scaled to 2x1.
        let mut data = Vec::new();
        for y in 0..2u8 {
            for x in 0..4u8 {
                data.extend_from_slice(&[x, y, 0, 255]);
            }
            data.extend_from_slice(&[9, 9]);
        }
        let p = Plane {
            data: &data,
            stride: 18,
        };
        let f = convert(Pix::Rgba, 4, 2, &[p], (2, 2)).unwrap();
        assert_eq!((f.width(), f.height()), (2, 1));
        assert_eq!(rgba(&f), vec![[0, 0, 0, 255], [2, 0, 0, 255]]);
    }

    #[test]
    fn short_buffers_are_refused() {
        let data = [0u8; 10];
        let p = Plane {
            data: &data,
            stride: 8,
        };
        assert!(convert(Pix::Rgba, 2, 2, &[p], (8, 8)).is_err());
        assert!(convert(Pix::Nv12, 2, 2, &[p], (8, 8)).is_err()); // one plane missing
        assert!(decode_jpeg(&data, (8, 8)).is_err());
    }
}
