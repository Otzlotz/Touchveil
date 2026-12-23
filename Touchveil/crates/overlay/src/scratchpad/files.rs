//! Files offered by the scratchpad's own file picker: pictures or texts from the folders
//! of `[scratchpad] pick_dirs`, newest first. A portal dialog would open behind the
//! overlay and be hard to use with a finger, so the overlay shows them as large tiles.

use super::store;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// What the picker looks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pick {
    Image,
    Text,
}

impl Pick {
    fn takes(self, path: &Path) -> bool {
        let ext = path
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default();
        match self {
            Pick::Image => matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "webp"),
            Pick::Text => matches!(ext.as_str(), "txt" | "md" | "markdown" | "text"),
        }
    }
}

/// A file in the picker.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    /// The folder, short (`~/Pictures`).
    pub folder: String,
    modified: SystemTime,
}

/// At most this many files are shown.
pub const MAX_FILES: usize = 300;
/// Text files larger than this are not offered.
const MAX_TEXT_FILE: u64 = 1024 * 1024;
/// Picture files larger than this are not offered.
const MAX_IMAGE_FILE: u64 = 64 * 1024 * 1024;

/// The files of `dirs` (not their subfolders) that fit `pick`, newest first.
pub fn list(dirs: &[String], pick: Pick) -> Vec<Entry> {
    let mut out = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    for d in dirs {
        let dir = store::user_path(d);
        if seen.contains(&dir) {
            continue;
        }
        seen.push(dir.clone());
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let folder = store::pretty(&dir);
        for e in entries.flatten() {
            let path = e.path();
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            let limit = match pick {
                Pick::Image => MAX_IMAGE_FILE,
                Pick::Text => MAX_TEXT_FILE,
            };
            if !meta.is_file() || meta.len() > limit || !pick.takes(&path) {
                continue;
            }
            out.push(Entry {
                name: e.file_name().to_string_lossy().into_owned(),
                folder: folder.clone(),
                modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                path,
            });
        }
    }
    out.sort_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.name.cmp(&b.name))
    });
    out.truncate(MAX_FILES);
    out
}

/// The text of a text file, ready for a text box.
pub fn read_text(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", store::pretty(path)))?;
    let text = super::clip::clean_text(&String::from_utf8_lossy(&bytes));
    if text.trim().is_empty() {
        return Err(format!("{} is empty.", store::pretty(path)));
    }
    Ok(text)
}

/// The first lines of a text file, for its tile.
pub fn snippet(path: &Path) -> String {
    use std::io::Read;
    let mut buf = Vec::new();
    if let Ok(f) = std::fs::File::open(path) {
        let _ = f.take(600).read_to_end(&mut buf);
    }
    String::from_utf8_lossy(&buf)
        .lines()
        .take(6)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_matching_files_newest_first() {
        let dir = std::env::temp_dir().join(format!("touchveil-pick-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        for (name, age) in [
            ("old.png", 100),
            ("new.JPG", 0),
            ("note.md", 50),
            ("x.gif", 0),
        ] {
            let p = dir.join(name);
            std::fs::write(&p, b"x").unwrap();
            let t = SystemTime::now() - std::time::Duration::from_secs(age);
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(t)
                .unwrap();
        }
        std::fs::write(dir.join("sub/deep.png"), b"x").unwrap();
        let d = dir.to_string_lossy().to_string();
        let names = |p| {
            list(&[d.clone(), d.clone()], p)
                .into_iter()
                .map(|e| e.name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(Pick::Image), ["new.JPG", "old.png"]);
        assert_eq!(names(Pick::Text), ["note.md"]);
        assert!(list(&["/does/not/exist".into()], Pick::Image).is_empty());
        std::fs::write(dir.join("note.md"), "# A\r\nline\n").unwrap();
        assert_eq!(read_text(&dir.join("note.md")).unwrap(), "# A\nline");
        assert_eq!(snippet(&dir.join("note.md")), "# A\nline");
        let _ = std::fs::remove_dir_all(dir);
    }
}
