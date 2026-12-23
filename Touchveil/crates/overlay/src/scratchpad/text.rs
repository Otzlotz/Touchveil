//! Text of the scratchpad's text boxes: system fonts, a simple layout (lines as typed, no
//! wrapping, no kerning or ligatures) and the glyph outlines.
//!
//! Text is drawn from the outlines with tiny-skia, on the screen and in every export, so
//! that a text box looks and measures the same everywhere. Glyphs missing in the main font
//! come from a fallback font that fontconfig names for them.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use skrifa::instance::{LocationRef, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::{FontRef, GlyphId, MetadataProvider};

/// Height of a line, in font sizes.
pub const LINE: f32 = 1.3;
/// Width of an empty text box (and of a missing glyph), in font sizes.
const EMPTY: f32 = 0.6;

/// A loaded font face.
struct Face {
    data: Arc<Vec<u8>>,
    index: u32,
}

impl Face {
    fn font(&self) -> Option<FontRef<'_>> {
        FontRef::from_index(&self.data, self.index).ok()
    }
}

/// The fonts in use: the main face and fallbacks, found once per character.
pub struct Fonts {
    db: fontdb::Database,
    faces: Mutex<Vec<Arc<Face>>>,
    /// Face index (into `faces`) for each character seen so far; `None`: no font has it.
    by_char: Mutex<HashMap<char, Option<usize>>>,
    /// Ascent and descent of the main face, in font sizes.
    ascent: f32,
    descent: f32,
    /// Family of the main face (for the SVG export).
    family: String,
}

/// Font family wanted for text boxes ("" = the system's sans-serif); set before first use.
static FAMILY: OnceLock<String> = OnceLock::new();
static FONTS: OnceLock<Fonts> = OnceLock::new();

/// Chooses the font family (from the config). Only the first call counts; later changes
/// need a restart of the overlay.
pub fn set_family(family: &str) {
    let _ = FAMILY.set(family.trim().to_string());
}

/// The fonts, loaded on first use (reads the system's font list, some 100 ms).
pub fn fonts() -> &'static Fonts {
    FONTS.get_or_init(|| Fonts::load(FAMILY.get().map(String::as_str).unwrap_or("")))
}

/// Asks fontconfig for a family name: `pattern` is e.g. `sans-serif` or `:charset=20ac`.
fn fc_match(pattern: &str) -> Option<String> {
    let out = std::process::Command::new("fc-match")
        .args(["-f", "%{family[0]}", pattern])
        .output()
        .ok()?;
    let name = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !name.is_empty()).then_some(name)
}

impl Fonts {
    fn load(family: &str) -> Fonts {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        let wanted = if family.is_empty() {
            fc_match("sans-serif")
        } else {
            Some(family.to_string())
        };
        let mut fonts = Fonts {
            db,
            faces: Mutex::new(Vec::new()),
            by_char: Mutex::new(HashMap::new()),
            ascent: 0.8,
            descent: 0.2,
            family: "sans-serif".into(),
        };
        let mut names: Vec<&str> = wanted.as_deref().into_iter().collect();
        names.extend(["DejaVu Sans", "Noto Sans", "Liberation Sans", "Cantarell"]);
        let main = names
            .iter()
            .find_map(|n| Some((fonts.face_of(n)?, n.to_string())))
            .or_else(|| {
                let f = fonts.db.faces().next()?;
                let name = f.families.first().map(|n| n.0.clone()).unwrap_or_default();
                Some((fonts.load_face(f.id)?, name))
            })
            .map(|(face, name)| {
                fonts.family = name;
                face
            });
        match &main {
            Some(face) => {
                if let Some(font) = face.font() {
                    let m = font.metrics(Size::unscaled(), LocationRef::default());
                    let upem = f32::from(m.units_per_em.max(1));
                    let (a, d) = (m.ascent / upem, -m.descent / upem);
                    if a > 0.0 && d >= 0.0 && a + d < LINE {
                        fonts.ascent = a;
                        fonts.descent = d;
                    }
                }
                fonts.faces.lock().unwrap().push(face.clone());
            }
            None => eprintln!("Scratchpad: no font found, text boxes stay empty"),
        }
        fonts
    }

    fn load_face(&self, id: fontdb::ID) -> Option<Arc<Face>> {
        self.db
            .with_face_data(id, |data, index| {
                Arc::new(Face {
                    data: Arc::new(data.to_vec()),
                    index,
                })
            })
            .filter(|f| f.font().is_some())
    }

    /// The regular face of a family.
    fn face_of(&self, family: &str) -> Option<Arc<Face>> {
        let id = self.db.query(&fontdb::Query {
            families: &[fontdb::Family::Name(family)],
            ..fontdb::Query::default()
        })?;
        self.load_face(id)
    }

    /// The face that has a glyph for `c`, as an index into `faces`.
    fn face_for(&self, c: char) -> Option<usize> {
        if let Some(found) = self.by_char.lock().unwrap().get(&c) {
            return *found;
        }
        let has = |f: &Face| f.font().is_some_and(|f| f.charmap().map(c).is_some());
        let mut found = self.faces.lock().unwrap().iter().position(|f| has(f));
        if found.is_none() && !c.is_control() {
            if let Some(face) = fc_match(&format!(":charset={:x}", c as u32))
                .and_then(|n| self.face_of(&n))
                .filter(|f| has(f))
            {
                let mut faces = self.faces.lock().unwrap();
                faces.push(face);
                found = Some(faces.len() - 1);
            }
        }
        self.by_char.lock().unwrap().insert(c, found);
        found
    }

    fn face(&self, i: usize) -> Option<Arc<Face>> {
        self.faces.lock().unwrap().get(i).cloned()
    }

    /// Advance of `c` at font size `size`, and where its glyph is.
    fn glyph(&self, c: char, size: f32) -> (f32, Option<(usize, GlyphId)>) {
        let fallback = (size * EMPTY, None);
        if c == '\t' {
            return (self.glyph(' ', size).0 * 4.0, None);
        }
        let Some(i) = self.face_for(c) else {
            return fallback;
        };
        let Some(face) = self.face(i) else {
            return fallback;
        };
        let Some(font) = face.font() else {
            return fallback;
        };
        let Some(id) = font.charmap().map(c) else {
            return fallback;
        };
        let adv = font
            .glyph_metrics(Size::new(size), LocationRef::default())
            .advance_width(id)
            .unwrap_or(size * EMPTY);
        (adv, Some((i, id)))
    }

    /// Positions of the characters of one line: the x of each char boundary (one more
    /// than chars), with the byte offset of each boundary.
    fn stops(&self, line: &str, size: f32) -> Vec<(usize, f32)> {
        let mut x = 0.0;
        let mut out = Vec::with_capacity(line.len() + 1);
        for (b, c) in line.char_indices() {
            out.push((b, x));
            x += self.glyph(c, size).0;
        }
        out.push((line.len(), x));
        out
    }

    /// Family of the main font.
    pub fn family(&self) -> &str {
        &self.family
    }

    /// Distance from the top of a line to its baseline.
    pub fn baseline(&self, size: f32) -> f32 {
        (size * LINE - (self.ascent + self.descent) * size) / 2.0 + self.ascent * size
    }

    pub fn line_width(&self, line: &str, size: f32) -> f32 {
        self.stops(line, size).last().map_or(0.0, |s| s.1)
    }

    /// Size of the box around `text` at font size `size`.
    pub fn measure(&self, text: &str, size: f32) -> (f32, f32) {
        let w = text
            .split('\n')
            .map(|l| self.line_width(l, size))
            .fold(size * EMPTY, f32::max);
        (w, lines(text) as f32 * size * LINE)
    }

    /// Where the text cursor at byte offset `at` stands, relative to the top left corner
    /// of the box: x, and the top of its line.
    pub fn caret(&self, text: &str, size: f32, at: usize) -> (f32, f32) {
        let at = at.min(text.len());
        let before = &text[..floor_char(text, at)];
        let row = before.matches('\n').count();
        let start = before.rfind('\n').map_or(0, |i| i + 1);
        let x = self.line_width(&text[start..before.len()], size);
        (x, row as f32 * size * LINE)
    }

    /// The byte offset of the char boundary nearest to `p` (relative to the box).
    pub fn offset_at(&self, text: &str, size: f32, p: [f32; 2]) -> usize {
        let row = (p[1] / (size * LINE)).floor().max(0.0) as usize;
        let mut start = 0;
        for (i, line) in text.split('\n').enumerate() {
            if i == row || start + line.len() >= text.len() {
                let stops = self.stops(line, size);
                let best = stops
                    .iter()
                    .min_by(|a, b| (a.1 - p[0]).abs().total_cmp(&(b.1 - p[0]).abs()))
                    .map_or(0, |s| s.0);
                return start + best;
            }
            start += line.len() + 1;
        }
        text.len()
    }

    /// The glyph outlines of `text`, with the box's top left corner at `at`.
    pub fn path(&self, text: &str, size: f32, at: [f32; 2]) -> Option<tiny_skia::Path> {
        let mut pen = Pen {
            pb: tiny_skia::PathBuilder::new(),
            x: 0.0,
            y: 0.0,
        };
        let lh = size * LINE;
        let base = self.baseline(size);
        for (row, line) in text.split('\n').enumerate() {
            pen.y = at[1] + row as f32 * lh + base;
            pen.x = at[0];
            for c in line.chars() {
                let (adv, glyph) = self.glyph(c, size);
                if let Some((i, id)) = glyph {
                    if let Some(face) = self.face(i) {
                        if let Some(g) = face.font().and_then(|f| f.outline_glyphs().get(id)) {
                            let settings =
                                DrawSettings::unhinted(Size::new(size), LocationRef::default());
                            let _ = g.draw(settings, &mut pen);
                        }
                    }
                }
                pen.x += adv;
            }
        }
        pen.pb.finish()
    }
}

/// Moves the outline to the pen position and turns y down.
struct Pen {
    pb: tiny_skia::PathBuilder,
    x: f32,
    y: f32,
}

impl OutlinePen for Pen {
    fn move_to(&mut self, x: f32, y: f32) {
        self.pb.move_to(self.x + x, self.y - y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.pb.line_to(self.x + x, self.y - y);
    }
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        self.pb
            .quad_to(self.x + cx, self.y - cy, self.x + x, self.y - y);
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        self.pb.cubic_to(
            self.x + cx0,
            self.y - cy0,
            self.x + cx1,
            self.y - cy1,
            self.x + x,
            self.y - y,
        );
    }
    fn close(&mut self) {
        self.pb.close();
    }
}

/// Number of lines (at least one).
pub fn lines(text: &str) -> usize {
    text.matches('\n').count() + 1
}

/// The nearest char boundary at or before `at`.
pub fn floor_char(text: &str, mut at: usize) -> usize {
    at = at.min(text.len());
    while !text.is_char_boundary(at) {
        at -= 1;
    }
    at
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_measures_lines_and_finds_offsets() {
        let f = fonts();
        let (w1, h1) = f.measure("ab", 20.0);
        let (w2, h2) = f.measure("ab\nabcd", 20.0);
        assert_eq!(h1, 20.0 * LINE);
        assert_eq!(h2, 2.0 * 20.0 * LINE);
        assert!(w2 > w1, "the longer line counts");
        assert!(
            f.measure("", 20.0).0 > 0.0,
            "an empty box still has a width"
        );
        // The cursor after "ab" in the second line stands where the first line ends.
        let (x, y) = f.caret("ab\nabcd", 20.0, 5);
        assert_eq!((x, y), (w1, 20.0 * LINE));
        assert_eq!(f.offset_at("ab\nabcd", 20.0, [w1 + 0.1, 30.0]), 5);
        assert_eq!(f.offset_at("ab\nabcd", 20.0, [-5.0, 0.0]), 0);
        assert_eq!(f.offset_at("ab\nabcd", 20.0, [999.0, 999.0]), 7);
        // Umlauts are two bytes: offsets stay on char boundaries.
        assert_eq!(f.offset_at("äö", 20.0, [999.0, 0.0]), 4);
        assert_eq!(floor_char("äö", 3), 2);
    }
}
