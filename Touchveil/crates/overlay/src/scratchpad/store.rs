//! Where the scratchpad lives on disk, loading and saving it, and the export folder.
//!
//! The note is one JSON file (`$XDG_DATA_HOME/touchveil/scratchpad.json`) with all its
//! pages; files from before pages hold one page and are read as such. Every change is
//! saved right away by a thread (write to a temporary file, then rename), so that a crash
//! or a restart of the overlay (monitor unplugged) loses nothing.

use super::export::Format;
use super::{Book, BookRef};
use std::path::{Path, PathBuf};
use std::sync::mpsc;

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// `$XDG_DATA_HOME/touchveil` (default `~/.local/share/touchveil`).
pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home().map(|h| h.join(".local/share")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("touchveil")
}

/// The note in [`data_dir`].
pub fn default_path() -> PathBuf {
    data_dir().join("scratchpad.json")
}

/// Path of the note: `TOUCHVEIL_SCRATCHPAD` (for tests) or the default.
pub fn path() -> PathBuf {
    std::env::var_os("TOUCHVEIL_SCRATCHPAD")
        .map(PathBuf::from)
        .unwrap_or_else(default_path)
}

/// Reads a saved note: pages, or one page from before there were pages.
fn parse(text: &str) -> Result<Book, serde_json::Error> {
    let v: serde_json::Value = serde_json::from_str(text)?;
    if v.get("pages").is_some() {
        let b: Book = serde_json::from_value(v)?;
        Ok(Book::of(b.pages, b.page))
    } else {
        Ok(Book::of(vec![serde_json::from_value(v)?], 0))
    }
}

/// Loads the note. A missing file is an empty note; a broken one is moved aside
/// (`scratchpad.json.broken`) so that it is not overwritten, and the note starts empty.
pub fn load(path: &Path) -> (Book, Option<String>) {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Book::new(), None),
        Err(e) => return (Book::new(), Some(format!("{}: {e}", path.display()))),
    };
    match parse(&text) {
        Ok(b) => (b, None),
        Err(e) => {
            let aside = path.with_extension("json.broken");
            let _ = std::fs::rename(path, &aside);
            (
                Book::new(),
                Some(format!(
                    "{} could not be read ({e}); kept as {}",
                    path.display(),
                    aside.display()
                )),
            )
        }
    }
}

/// Writes `text` to `path` through a temporary file, so that the old file stays whole
/// until the new one is complete.
pub fn write_atomic(path: &Path, text: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// Saves in the background; newer saves replace waiting ones.
pub struct Saver {
    tx: mpsc::Sender<(PathBuf, String)>,
}

impl Saver {
    pub fn spawn() -> Self {
        let (tx, rx) = mpsc::channel::<(PathBuf, String)>();
        std::thread::spawn(move || {
            while let Ok(mut job) = rx.recv() {
                // Only the newest one counts.
                while let Ok(newer) = rx.try_recv() {
                    job = newer;
                }
                if let Err(e) = write_atomic(&job.0, job.1.as_bytes()) {
                    eprintln!("Scratchpad: saving {} failed: {e}", job.0.display());
                }
            }
        });
        Self { tx }
    }

    pub fn save(&self, path: &Path, book: &BookRef) {
        match serde_json::to_string(book) {
            Ok(text) => {
                let _ = self.tx.send((path.to_path_buf(), text));
            }
            Err(e) => eprintln!("Scratchpad: {e}"),
        }
    }
}

/// Saves right away (before the overlay restarts).
pub fn save_now(path: &Path, book: &BookRef) {
    match serde_json::to_string(book) {
        Ok(text) => {
            if let Err(e) = write_atomic(path, text.as_bytes()) {
                eprintln!("Scratchpad: saving {} failed: {e}", path.display());
            }
        }
        Err(e) => eprintln!("Scratchpad: {e}"),
    }
}

/// Where the formats last picked in the export popup are kept: next to the note
/// (`scratchpad.export.json`).
pub fn formats_path(note: &Path) -> PathBuf {
    note.with_extension("export.json")
}

/// The formats last picked in the export popup; `None` if none were saved yet (or the file
/// is unreadable), then the config's `export` counts.
pub fn load_formats(path: &Path) -> Option<Vec<Format>> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

/// Keeps the formats picked in the export popup for the next time.
pub fn save_formats(path: &Path, formats: &[Format]) {
    let text = serde_json::to_string(formats).unwrap_or_default();
    if let Err(e) = write_atomic(path, text.as_bytes()) {
        eprintln!("Scratchpad: saving {} failed: {e}", path.display());
    }
}

/// `XDG_DOCUMENTS_DIR` from `user-dirs.dirs`, or `~/Documents`.
fn documents_dir() -> Option<PathBuf> {
    let home = home()?;
    let conf = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"))
        .join("user-dirs.dirs");
    let from_file = std::fs::read_to_string(conf).ok().and_then(|text| {
        text.lines().find_map(|l| {
            let v = l.trim().strip_prefix("XDG_DOCUMENTS_DIR=")?;
            Some(expand(v.trim().trim_matches('"'), &home))
        })
    });
    Some(from_file.unwrap_or_else(|| home.join("Documents")))
}

/// `~/` and `$HOME` at the start of a path.
fn expand(p: &str, home: &Path) -> PathBuf {
    if p == "~" || p == "$HOME" {
        home.to_path_buf()
    } else if let Some(rest) = p.strip_prefix("~/").or_else(|| p.strip_prefix("$HOME/")) {
        home.join(rest)
    } else {
        PathBuf::from(p)
    }
}

/// Folder for the exports: `dir` from the config, or `<Documents>/Touchveil`.
pub fn export_dir(dir: &str) -> PathBuf {
    let dir = dir.trim();
    if dir.is_empty() {
        return documents_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Touchveil");
    }
    match home() {
        Some(h) => expand(dir, &h),
        None => PathBuf::from(dir),
    }
}

/// A folder from the config: `~/` and `$HOME/` at its start are the home folder.
pub fn user_path(p: &str) -> PathBuf {
    match home() {
        Some(h) => expand(p.trim(), &h),
        None => PathBuf::from(p.trim()),
    }
}

/// Local date and time as (`2026-12-07_2132`, `2026-12-07 21:32`).
pub fn timestamp() -> (String, String) {
    // SAFETY: time(NULL) and localtime_r with a valid out pointer have no other
    // requirements; tm is plain data.
    let tm = unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        tm
    };
    let (y, mo, d, h, mi) = (
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
    );
    (
        format!("{y:04}-{mo:02}-{d:02}_{h:02}{mi:02}"),
        format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}"),
    )
}

/// A file name in `dir` that does not exist yet for any of `extensions`, also not as the
/// first page of an export of all pages (`stem-p1.ext`): `stem`, or `stem-2`, `stem-3`, ...
pub fn free_stem(dir: &Path, stem: &str, extensions: &[&str]) -> String {
    let taken = |s: &str| {
        extensions.iter().any(|e| {
            dir.join(format!("{s}.{e}")).exists() || dir.join(format!("{s}-p1.{e}")).exists()
        })
    };
    if !taken(stem) {
        return stem.to_string();
    }
    (2..)
        .map(|n| format!("{stem}-{n}"))
        .find(|s| !taken(s))
        .unwrap_or_default()
}

/// The path for showing it to the user, with `~` for the home folder.
pub fn pretty(p: &Path) -> String {
    match home().and_then(|h| p.strip_prefix(h).ok().map(Path::to_path_buf)) {
        Some(rest) => format!("~/{}", rest.display()),
        None => p.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratchpad::{Doc, Element, View};

    #[test]
    fn picked_formats_roundtrip() {
        let dir = std::env::temp_dir().join(format!("touchveil-fmt-{}", std::process::id()));
        let path = formats_path(&dir.join("scratchpad.json"));
        assert_eq!(path, dir.join("scratchpad.export.json"));
        assert_eq!(load_formats(&path), None, "nothing saved yet");
        save_formats(&path, &[Format::Pdf, Format::Png]);
        assert_eq!(load_formats(&path), Some(vec![Format::Pdf, Format::Png]));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), r#"["pdf","png"]"#);
        std::fs::write(&path, "nonsense").unwrap();
        assert_eq!(load_formats(&path), None, "broken file: config counts");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_and_load_roundtrip_and_broken_file() {
        let dir = std::env::temp_dir().join(format!("touchveil-pad-{}", std::process::id()));
        let path = dir.join("scratchpad.json");
        let mut doc = Doc::new();
        doc.view = View {
            x: 3.0,
            y: 4.0,
            scale: 2.0,
        };
        doc.elements.push(Element::Stroke {
            points: vec![[1.0, 2.0], [3.0, 4.0]],
            color: [1, 2, 3, 255],
            width: 4.0,
            marker: true,
        });
        let mut second = Doc::new();
        second.elements.push(Element::Image {
            at: [0.0, 0.0],
            w: 10.0,
            h: 5.0,
            file: "a.png".into(),
            background: true,
            crop: Some([0.1, 0.2, 0.5, 0.5]),
        });
        save_now(&path, &BookRef::new(vec![&doc, &second], 1));
        assert_eq!(
            load(&path),
            (Book::of(vec![doc.clone(), second.clone()], 1), None)
        );

        // A file from before pages is the first page.
        std::fs::write(&path, serde_json::to_string(&doc).unwrap()).unwrap();
        assert_eq!(load(&path), (Book::of(vec![doc], 0), None));

        std::fs::write(&path, "{ not json").unwrap();
        let (b, err) = load(&path);
        assert!(b.pages.len() == 1 && b.pages[0].elements.is_empty());
        assert!(err.is_some());
        assert!(dir.join("scratchpad.json.broken").exists());
        assert_eq!(load(&path), (Book::new(), None), "missing file: empty note");

        std::fs::write(dir.join("a.md"), "").unwrap();
        assert_eq!(free_stem(&dir, "a", &["md", "svg"]), "a-2");
        assert_eq!(free_stem(&dir, "b", &["md", "svg"]), "b");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn export_dir_expands_home() {
        let home = home().unwrap();
        assert_eq!(export_dir("~/Notes"), home.join("Notes"));
        assert_eq!(export_dir("$HOME/x"), home.join("x"));
        assert_eq!(export_dir("/srv/notes"), PathBuf::from("/srv/notes"));
        assert!(export_dir("").ends_with("Touchveil"));
    }
}
