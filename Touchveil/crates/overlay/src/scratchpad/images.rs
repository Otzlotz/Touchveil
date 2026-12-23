//! Pictures in the scratchpad: each inserted picture is copied next to the note
//! (`images/<hash>.<ext>`), so that the note does not depend on the original file. The
//! decoded pictures are kept in memory for drawing.

use super::Doc;
use super::Element;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use tiny_skia::Pixmap;

/// Longest side kept in memory for drawing; larger pictures are scaled down for the
/// screen (the copy on disk and the exports keep all pixels).
const DRAW_SIDE: u32 = 2048;
/// Largest picture accepted (pixels), so that a huge file cannot exhaust the memory.
const MAX_PIXELS: u64 = 64_000_000;

static DIR: OnceLock<PathBuf> = OnceLock::new();
type Cache = Mutex<HashMap<String, Option<Arc<Pixmap>>>>;
static CACHE: OnceLock<Cache> = OnceLock::new();

/// Sets the folder of the copies: `images` next to the note. Only the first call counts.
pub fn set_dir(note: &Path) {
    let dir = note
        .parent()
        .map(|p| p.join("images"))
        .unwrap_or_else(|| PathBuf::from("images"));
    let _ = DIR.set(dir);
}

pub fn dir() -> PathBuf {
    DIR.get_or_init(|| {
        super::store::path()
            .parent()
            .map(|p| p.join("images"))
            .unwrap_or_else(|| PathBuf::from("images"))
    })
    .clone()
}

fn cache() -> &'static Cache {
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A stable name for the bytes (FNV-1a, 64 bit).
fn hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The extension of a supported picture (png, jpg, webp), from its content.
pub fn kind(bytes: &[u8]) -> Option<&'static str> {
    match image::guess_format(bytes).ok()? {
        image::ImageFormat::Png => Some("png"),
        image::ImageFormat::Jpeg => Some("jpg"),
        image::ImageFormat::WebP => Some("webp"),
        _ => None,
    }
}

/// MIME type for a stored file name.
pub fn mime(file: &str) -> &'static str {
    match file.rsplit('.').next() {
        Some("jpg") => "image/jpeg",
        Some("webp") => "image/webp",
        _ => "image/png",
    }
}

/// Decodes a supported picture.
pub fn decode(bytes: &[u8]) -> Result<image::RgbaImage, String> {
    let fmt = match kind(bytes) {
        Some("png") => image::ImageFormat::Png,
        Some("jpg") => image::ImageFormat::Jpeg,
        Some("webp") => image::ImageFormat::WebP,
        _ => return Err("not a PNG, JPEG or WebP picture".into()),
    };
    let mut reader = image::ImageReader::with_format(std::io::Cursor::new(bytes), fmt);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_PIXELS * 4);
    reader.limits(limits);
    reader
        .decode()
        .map(|i| i.to_rgba8())
        .map_err(|e| format!("picture could not be read: {e}"))
}

/// A picture for drawing: scaled down to `side` at most, premultiplied.
pub fn pixmap(img: &image::RgbaImage, side: u32) -> Option<Pixmap> {
    let (w, h) = img.dimensions();
    let scaled;
    let img = if w.max(h) > side {
        let k = side as f32 / w.max(h) as f32;
        scaled = image::imageops::resize(
            img,
            ((w as f32 * k).round() as u32).max(1),
            ((h as f32 * k).round() as u32).max(1),
            image::imageops::FilterType::Triangle,
        );
        &scaled
    } else {
        img
    };
    let (w, h) = img.dimensions();
    let mut data = img.as_raw().clone();
    for px in data.as_chunks_mut::<4>().0 {
        let a = u16::from(px[3]);
        for c in &mut px[..3] {
            *c = ((u16::from(*c) * a + 127) / 255) as u8;
        }
    }
    Pixmap::from_vec(data, tiny_skia::IntSize::from_wh(w, h)?)
}

/// A picture copied next to the note.
#[derive(Clone, Debug, PartialEq)]
pub struct Stored {
    pub file: String,
    /// Size in pixels.
    pub size: [f32; 2],
}

/// Copies a picture next to the note (once per content) and keeps it ready for drawing.
pub fn store(bytes: &[u8]) -> Result<Stored, String> {
    let ext = kind(bytes).ok_or("not a PNG, JPEG or WebP picture")?;
    let img = decode(bytes)?;
    let file = format!("{:016x}.{ext}", hash(bytes));
    let dir = dir();
    let path = dir.join(&file);
    if !path.exists() {
        super::store::write_atomic(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    }
    let (w, h) = img.dimensions();
    let pix = pixmap(&img, DRAW_SIDE).map(Arc::new);
    cache().lock().unwrap().insert(file.clone(), pix);
    Ok(Stored {
        file,
        size: [w as f32, h as f32],
    })
}

/// The bytes of a stored picture.
pub fn bytes(file: &str) -> Option<Vec<u8>> {
    if file.contains('/') {
        return None;
    }
    std::fs::read(dir().join(file)).ok()
}

/// The decoded picture for drawing (read from disk on first use).
pub fn get(file: &str) -> Option<Arc<Pixmap>> {
    if let Some(p) = cache().lock().unwrap().get(file) {
        return p.clone();
    }
    let pix = bytes(file)
        .and_then(|b| decode(&b).ok())
        .and_then(|img| pixmap(&img, DRAW_SIDE))
        .map(Arc::new);
    if pix.is_none() {
        eprintln!("Scratchpad: picture {file} is missing or broken");
    }
    cache()
        .lock()
        .unwrap()
        .insert(file.to_string(), pix.clone());
    pix
}

/// A picture scaled for the screen (see [`scaled`]).
struct Scaled {
    file: String,
    crop: Option<[f32; 4]>,
    pix: Arc<Pixmap>,
    opaque: bool,
    /// When it was last used (counter), the oldest goes first.
    used: u64,
}

/// How many scaled pictures are kept (a page with a screenshot, plus a few to go back to).
const SCALED_KEEP: usize = 4;

static SCALED: OnceLock<Mutex<(u64, Vec<Scaled>)>> = OnceLock::new();

/// The picture `file` (its part `crop`) scaled to `w` x `h` pixels, and whether it is
/// fully opaque. Kept for the next frames, so that the screen does not scale a big picture
/// (a screenshot) again each time something is drawn; `make` scales it when the size or
/// the part changed.
pub fn scaled(
    file: &str,
    crop: Option<[f32; 4]>,
    w: u32,
    h: u32,
    make: impl FnOnce() -> Option<Pixmap>,
) -> Option<(Arc<Pixmap>, bool)> {
    let mut guard = SCALED
        .get_or_init(|| Mutex::new((0, Vec::new())))
        .lock()
        .unwrap();
    let (clock, list) = &mut *guard;
    *clock += 1;
    if let Some(s) = list
        .iter_mut()
        .find(|s| s.file == file && s.crop == crop && s.pix.width() == w && s.pix.height() == h)
    {
        s.used = *clock;
        return Some((s.pix.clone(), s.opaque));
    }
    let pix = make()?;
    let opaque = pix.pixels().iter().all(|p| p.alpha() == 255);
    let pix = Arc::new(pix);
    // One size per picture and part: the old one is of no use any more.
    list.retain(|s| !(s.file == file && s.crop == crop));
    if list.len() >= SCALED_KEEP {
        if let Some(i) = (0..list.len()).min_by_key(|&i| list[i].used) {
            list.swap_remove(i);
        }
    }
    list.push(Scaled {
        file: file.to_string(),
        crop,
        pix: pix.clone(),
        opaque,
        used: *clock,
    });
    Some((pix, opaque))
}

/// Deletes copies that the note no longer uses (when it is loaded, so that undo within
/// a session can still bring a picture back).
pub fn clean_up(pages: &[Doc]) {
    let used: Vec<&str> = pages
        .iter()
        .flat_map(|d| &d.elements)
        .filter_map(|e| match e {
            Element::Image { file, .. } => Some(file.as_str()),
            _ => None,
        })
        .collect();
    let Ok(entries) = std::fs::read_dir(dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !used.contains(&name.as_str()) && kind_of_name(&name) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// Whether a file name looks like one of our copies.
fn kind_of_name(name: &str) -> bool {
    let Some((stem, ext)) = name.split_once('.') else {
        return false;
    };
    stem.len() == 16
        && stem.bytes().all(|b| b.is_ascii_hexdigit())
        && matches!(ext, "png" | "jpg" | "webp")
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn png(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba([10, 200, 30, 128]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn pictures_are_recognized_and_premultiplied() {
        let bytes = png(3, 2);
        assert_eq!(kind(&bytes), Some("png"));
        assert_eq!(kind(b"GIF89a......"), None);
        let img = decode(&bytes).unwrap();
        let pix = pixmap(&img, 2).unwrap();
        assert_eq!((pix.width(), pix.height()), (2, 1), "scaled down");
        let p = pix.pixel(0, 0).unwrap();
        assert_eq!((p.alpha(), p.green()), (128, 100));
        assert_eq!(mime("a.jpg"), "image/jpeg");
        assert!(kind_of_name("0123456789abcdef.png"));
        assert!(!kind_of_name("scratchpad.json"));
    }
}
