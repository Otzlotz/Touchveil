//! Typing into a text box with the real keyboard. The overlay takes the keyboard only
//! while a text box is being edited; the keys arrive as Slint key events (text of the key,
//! or Slint's codes for special keys) and are applied here.

use super::text::{self, floor_char};

/// Slint's codes for special keys (see `slint::platform::Key`).
const LEFT: char = '\u{F702}';
const RIGHT: char = '\u{F703}';
const UP: char = '\u{F700}';
const DOWN: char = '\u{F701}';
const HOME: char = '\u{F729}';
const END: char = '\u{F72B}';
const BACKSPACE: char = '\u{8}';
const DELETE: char = '\u{7f}';
const ESCAPE: char = '\u{1b}';
/// Ctrl+V as the keyboard map reports it.
const CTRL_V: char = '\u{16}';

/// What a key asks the scratchpad to do besides editing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    /// Nothing (a modifier key, or nothing to do).
    None,
    /// The text or the cursor changed: draw again.
    Changed,
    /// Done editing (Escape).
    Done,
    /// Paste from the clipboard (Ctrl+V).
    Paste,
}

/// The text being edited and where the cursor is (byte offset).
#[derive(Clone, Debug, PartialEq)]
pub struct Editor {
    pub text: String,
    pub cursor: usize,
    /// Font size, for moving up and down by line.
    pub size: f32,
}

impl Editor {
    pub fn new(text: String, cursor: usize, size: f32) -> Self {
        let cursor = floor_char(&text, cursor);
        Self { text, cursor, size }
    }

    /// Inserts `s` at the cursor (control characters other than new lines are dropped).
    pub fn insert(&mut self, s: &str) {
        let s: String = s
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .chars()
            .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
            .collect();
        let room = super::clip::MAX_TEXT.saturating_sub(self.text.len());
        let s = &s[..floor_char(&s, room)];
        self.text.insert_str(self.cursor, s);
        self.cursor += s.len();
    }

    fn prev(&self) -> usize {
        self.text[..self.cursor]
            .char_indices()
            .next_back()
            .map_or(0, |(i, _)| i)
    }

    fn next(&self) -> usize {
        self.text[self.cursor..]
            .chars()
            .next()
            .map_or(self.cursor, |c| self.cursor + c.len_utf8())
    }

    /// Start of the word before the cursor (Ctrl+Left, Ctrl+Backspace).
    fn word_back(&self) -> usize {
        let before = &self.text[..self.cursor];
        let trimmed = before.trim_end_matches(|c: char| c.is_whitespace());
        trimmed
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace())
            .map_or(0, |(i, c)| i + c.len_utf8())
    }

    /// End of the word after the cursor (Ctrl+Right, Ctrl+Delete).
    fn word_forward(&self) -> usize {
        let after = &self.text[self.cursor..];
        let start = after.len() - after.trim_start().len();
        after[start..]
            .char_indices()
            .find(|(_, c)| c.is_whitespace())
            .map_or(self.text.len(), |(i, _)| self.cursor + start + i)
    }

    fn line_start(&self) -> usize {
        self.text[..self.cursor].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end(&self) -> usize {
        self.text[self.cursor..]
            .find('\n')
            .map_or(self.text.len(), |i| self.cursor + i)
    }

    /// The cursor one line up (`dir` -1) or down (+1), at the same x if it can.
    fn vertical(&self, dir: f32) -> usize {
        let fonts = text::fonts();
        let (x, y) = fonts.caret(&self.text, self.size, self.cursor);
        let line = self.size * text::LINE;
        let y = y + line / 2.0 + dir * line;
        if y < 0.0 {
            return 0;
        }
        if y > text::lines(&self.text) as f32 * line {
            return self.text.len();
        }
        fonts.offset_at(&self.text, self.size, [x, y])
    }

    /// Applies a key: `key` is the text of the key event.
    pub fn key(&mut self, key: &str, ctrl: bool) -> Action {
        let mut chars = key.chars();
        let (Some(c), None) = (chars.next(), chars.clone().next()) else {
            // Several characters at once (compose, dead keys): type them.
            if key.is_empty() {
                return Action::None;
            }
            self.insert(key);
            return Action::Changed;
        };
        let before = (self.cursor, self.text.len());
        match c {
            ESCAPE => return Action::Done,
            CTRL_V => return Action::Paste,
            'v' | 'V' if ctrl => return Action::Paste,
            BACKSPACE => {
                let from = if ctrl { self.word_back() } else { self.prev() };
                self.text.replace_range(from..self.cursor, "");
                self.cursor = from;
            }
            DELETE => {
                let to = if ctrl {
                    self.word_forward()
                } else {
                    self.next()
                };
                self.text.replace_range(self.cursor..to, "");
            }
            LEFT => self.cursor = if ctrl { self.word_back() } else { self.prev() },
            RIGHT => {
                self.cursor = if ctrl {
                    self.word_forward()
                } else {
                    self.next()
                }
            }
            HOME => self.cursor = if ctrl { 0 } else { self.line_start() },
            END => {
                self.cursor = if ctrl {
                    self.text.len()
                } else {
                    self.line_end()
                }
            }
            UP => self.cursor = self.vertical(-1.0),
            DOWN => self.cursor = self.vertical(1.0),
            '\r' | '\n' => self.insert("\n"),
            '\t' => self.insert("\t"),
            // Other shortcuts (Ctrl+A, ...) and keys without text (Shift, F1, ...).
            _ if ctrl || c.is_control() || ('\u{F700}'..='\u{F8FF}').contains(&c) => {
                return Action::None
            }
            c => self.insert(c.encode_utf8(&mut [0; 4])),
        }
        if (self.cursor, self.text.len()) == before && !matches!(c, UP | DOWN) {
            Action::None
        } else {
            Action::Changed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typed(keys: &[&str]) -> Editor {
        let mut e = Editor::new(String::new(), 0, 20.0);
        for k in keys {
            e.key(k, false);
        }
        e
    }

    #[test]
    fn typing_and_moving() {
        let mut e = typed(&["H", "ä", "l", "l", "o", "\r", "W"]);
        assert_eq!(e.text, "Hällo\nW");
        assert_eq!(e.key("\u{8}", false), Action::Changed);
        assert_eq!(e.text, "Hällo\n");
        e.key("\u{8}", false);
        e.key(&LEFT.to_string(), false);
        e.key(&LEFT.to_string(), false);
        e.key(&LEFT.to_string(), false);
        e.key(&LEFT.to_string(), false);
        assert_eq!(e.cursor, 1, "left over the umlaut");
        e.key(&DELETE.to_string(), false);
        assert_eq!(e.text, "Hllo");
        e.key(&END.to_string(), false);
        assert_eq!(e.cursor, 4);
        assert_eq!(e.key(&BACKSPACE.to_string(), true), Action::Changed);
        assert_eq!(e.text, "");
        assert_eq!(e.key("\u{1b}", false), Action::Done);
        assert_eq!(e.key("\u{16}", true), Action::Paste);
        assert_eq!(e.key("v", true), Action::Paste);
        assert_eq!(e.key("a", true), Action::None, "Ctrl+A does nothing");
        assert_eq!(e.key("\u{10}", false), Action::None, "Shift");
        assert_eq!(e.text, "");
    }

    #[test]
    fn words_lines_and_paste() {
        let mut e = Editor::new("one two\nthree".into(), 4, 20.0);
        e.key(&RIGHT.to_string(), true);
        assert_eq!(e.cursor, 7, "end of the word");
        e.key(&LEFT.to_string(), true);
        assert_eq!(e.cursor, 4, "start of the word");
        e.key(&DOWN.to_string(), false);
        assert!(e.cursor > 8, "next line: {}", e.cursor);
        e.key(&HOME.to_string(), false);
        assert_eq!(e.cursor, 8);
        e.key(&UP.to_string(), false);
        assert_eq!(e.cursor, 0);
        e.insert("a\r\nb\u{7}");
        assert_eq!(e.text, "a\nbone two\nthree");
        assert_eq!(e.cursor, 3);
    }
}
