//! The clipboard for the scratchpad and other text fields, without keyboard focus: through the data-control
//! protocols (ext-data-control-v1, or wlr-data-control-v1), which Hyprland and Sway offer.
//! Reading runs in a thread, since the app that copied has to send the data; a copy is
//! served by a thread of its own until something else takes the clipboard.

use std::io::Read;
use wl_clipboard_rs::copy;
use wl_clipboard_rs::paste::{self, ClipboardType, MimeType, Seat};

/// What was taken from the clipboard.
#[derive(Debug, PartialEq)]
pub enum Clip {
    Text(String),
    /// A supported picture (PNG, JPEG or WebP), as its file content.
    Image(Vec<u8>),
}

/// What the caller wants from the clipboard.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Want {
    Text,
    Image,
    /// Text if there is any, otherwise a picture (Ctrl+V in a text box).
    TextFirst,
}

/// Largest content read (a picture can be large; text much less).
const MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Text longer than this is cut, so that a pasted log does not make one huge text box.
pub const MAX_TEXT: usize = 20_000;

const IMAGE_TYPES: [&str; 3] = ["image/png", "image/jpeg", "image/webp"];
const TEXT_TYPES: [&str; 4] = [
    "text/plain;charset=utf-8",
    "UTF8_STRING",
    "text/plain",
    "STRING",
];

/// Puts a PNG picture on the clipboard (`image/png`).
pub fn set_png(bytes: Vec<u8>) -> Result<(), String> {
    wl_clipboard_rs::copy::Options::new()
        .copy(
            copy::Source::Bytes(bytes.into_boxed_slice()),
            copy::MimeType::Specific("image/png".into()),
        )
        .map_err(|e| match e {
            copy::Error::MissingProtocol { .. } | copy::Error::PrimarySelectionUnsupported => {
                "The compositor does not let Touchveil use the clipboard (no data-control)."
                    .to_string()
            }
            e => format!("Clipboard: {e}"),
        })
}

fn read(mime: &str) -> Result<Vec<u8>, String> {
    let (pipe, _) = paste::get_contents(
        ClipboardType::Regular,
        Seat::Unspecified,
        MimeType::Specific(mime),
    )
    .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    pipe.take(MAX_BYTES)
        .read_to_end(&mut out)
        .map_err(|e| e.to_string())?;
    Ok(out)
}

/// Reads the clipboard.
pub fn get(want: Want) -> Result<Clip, String> {
    let types =
        paste::get_mime_types_ordered(ClipboardType::Regular, Seat::Unspecified).map_err(|e| {
            match e {
                paste::Error::ClipboardEmpty | paste::Error::NoSeats => {
                    "The clipboard is empty.".to_string()
                }
                paste::Error::MissingProtocol { .. } => {
                    "The compositor does not let Touchveil read the clipboard (no data-control)."
                        .to_string()
                }
                e => format!("Clipboard: {e}"),
            }
        })?;
    let has = |t: &str| types.iter().any(|x| x == t);
    let image = || -> Option<Result<Clip, String>> {
        if let Some(t) = IMAGE_TYPES.iter().find(|t| has(t)) {
            return Some(read(t).map(Clip::Image));
        }
        // A picture file copied in a file manager.
        if has("text/uri-list") {
            let list = read("text/uri-list").ok()?;
            let path = file_from_uri_list(&String::from_utf8_lossy(&list))?;
            let bytes = std::fs::read(&path).ok()?;
            return super::images::kind(&bytes).map(|_| Ok(Clip::Image(bytes)));
        }
        None
    };
    let text = || -> Option<Result<Clip, String>> {
        let t = TEXT_TYPES.iter().find(|t| has(t)).copied().or_else(|| {
            types
                .iter()
                .find(|t| t.starts_with("text/"))
                .map(|s| s.as_str())
        })?;
        Some(read(t).map(|b| Clip::Text(clean_text(&String::from_utf8_lossy(&b)))))
    };
    let found = match want {
        Want::Image => image(),
        Want::Text => text(),
        Want::TextFirst => text().or_else(image),
    };
    match found {
        Some(Ok(Clip::Text(t))) if t.trim().is_empty() => {
            Err("The clipboard holds no text.".into())
        }
        Some(r) => r.map_err(|e| format!("Clipboard: {e}")),
        None => Err(match want {
            Want::Image => "The clipboard holds no picture.".into(),
            _ => "The clipboard holds no text.".into(),
        }),
    }
}

/// The first local file of a `text/uri-list`.
fn file_from_uri_list(list: &str) -> Option<std::path::PathBuf> {
    let uri = list
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))?;
    let path = uri.strip_prefix("file://")?;
    // Drop a host name ("file://host/path").
    let path = &path[path.find('/')?..];
    Some(std::path::PathBuf::from(percent_decode(path)))
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Text for a text box: Unix line ends, no other control characters, not too long.
pub fn clean_text(s: &str) -> String {
    let s = s.replace("\r\n", "\n").replace('\r', "\n");
    let mut out: String = s
        .chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect();
    let trimmed = out.trim_end_matches('\n').len();
    out.truncate(trimmed);
    if out.len() > MAX_TEXT {
        let cut = super::text::floor_char(&out, MAX_TEXT);
        out.truncate(cut);
        out.push('…');
    }
    out
}

/// Text for a field of one line: its lines and tabs become spaces.
pub fn one_line(s: &str) -> String {
    s.split(['\n', '\r', '\t'])
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_cleaned_and_uris_are_read() {
        assert_eq!(clean_text("a\r\nb\x07\tc\n\n"), "a\nb\tc");
        assert!(clean_text(&"x".repeat(MAX_TEXT + 5)).ends_with('…'));
        assert_eq!(
            file_from_uri_list("# comment\nfile:///home/s/My%20Pic.png\n"),
            Some("/home/s/My Pic.png".into())
        );
        assert_eq!(
            file_from_uri_list("file://host/tmp/a.png"),
            Some("/tmp/a.png".into())
        );
        assert_eq!(file_from_uri_list("https://example.org/a.png"), None);
        assert_eq!(one_line(" My\r\n\n  new\tname \n"), "My new name");
        assert_eq!(percent_decode("%C3%A4%2"), "ä%2");
    }
}
