//! Brings the explanations in an existing config.toml up to date.
//!
//! The config starts as a copy of `config.example.toml` and is never overwritten, so it
//! keeps the explanations of the version it was installed with. [`updated`] writes them
//! anew: the text of the current example, with the user's values, widgets, gestures and
//! own comments in it. Options the user does not have are added commented out, so the
//! config means exactly the same before and after (which is checked).
//!
//! What counts as the user's own comment: every comment that is neither in the example nor
//! in `config.old-comments.txt`, the list of comments that earlier examples had.
//!
//! Offered once in a dialog box (`app/config_box.rs`), or by hand with
//! `touchveil-overlay --update-config`.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

const EXAMPLE: &str = include_str!("../../../config.example.toml");
const OLD_COMMENTS: &str = include_str!("../../../config.old-comments.txt");

/// A config with fewer comments from the example than this was written by hand: it has no
/// explanations to bring up to date, so nothing is offered.
const FROM_EXAMPLE: usize = 10;

// ---------- Reading ----------

/// `key = value  # comment`, maybe commented out.
#[derive(Clone, Debug)]
struct Entry {
    name: String,
    /// `key = value` as written, without the comment (may span lines).
    code: String,
    /// From the `#` on.
    comment: Option<String>,
    raw: String,
}

impl Entry {
    fn value(&self) -> &str {
        self.code.split_once('=').map_or("", |(_, v)| v.trim())
    }

    /// Column of the comment.
    fn column(&self) -> usize {
        let line = self.raw.lines().last().unwrap_or("");
        let len = self.comment.as_ref().map_or(0, |c| c.chars().count());
        line.trim_end().chars().count().saturating_sub(len)
    }

    /// `prefix` and `code` with `comment` behind it, at `column` if there is room.
    fn line(prefix: &str, code: &str, comment: Option<&str>, column: usize) -> String {
        let mut out = format!("{prefix}{code}");
        if let Some(c) = comment {
            let used = out.lines().last().unwrap_or("").chars().count();
            out.push_str(&" ".repeat(column.saturating_sub(used).max(2)));
            out.push_str(c);
        }
        out
    }
}

#[derive(Clone, Debug)]
enum Item {
    Blank,
    Comment(String),
    /// An option that is commented out.
    Off(Entry),
    On(Entry),
    /// `[name]` or `[[name]]`: the name, whether it is a list, and the line.
    Header(String, bool, String),
}

fn is_toml(s: &str) -> bool {
    s.parse::<toml_edit::DocumentMut>().is_ok()
}

/// Splits a statement into code and comment.
fn split_comment(s: &str) -> (&str, Option<&str>) {
    s.match_indices('#')
        .map(|(i, _)| (&s[..i], &s[i..]))
        .find(|(code, comment)| !comment.contains('\n') && is_toml(code))
        .map_or((s.trim_end(), None), |(code, comment)| {
            (code.trim_end(), Some(comment.trim_end()))
        })
}

fn entry(statement: &str, raw: &str) -> Option<Entry> {
    let (code, comment) = split_comment(statement);
    let (name, _) = code.split_once('=')?;
    Some(Entry {
        name: name.trim().to_string(),
        code: code.to_string(),
        comment: comment.map(str::to_string),
        raw: raw.to_string(),
    })
}

/// `# key = value`: an option that is commented out.
fn off_entry(line: &str) -> Option<Entry> {
    let s = line.strip_prefix('#')?;
    let s = s.strip_prefix(' ').unwrap_or(s);
    let name = s.split_once('=')?.0.trim_end();
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    (!name.is_empty() && name.chars().all(plain) && is_toml(s))
        .then(|| entry(s, line))
        .flatten()
}

/// The lines of a config (valid TOML) as items.
fn read(text: &str) -> Vec<Item> {
    let mut items = Vec::new();
    // Commented-out options after a commented-out header belong to an example.
    let mut example = false;
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let s = line.trim();
        if s.starts_with('#') {
            example |= s.trim_start_matches('#').trim_start().starts_with('[');
            items.push(match off_entry(line).filter(|_| !example) {
                Some(e) => Item::Off(e),
                None => Item::Comment(line.trim_end().to_string()),
            });
            continue;
        }
        example = false;
        if s.is_empty() {
            items.push(Item::Blank);
            continue;
        }
        // Arrays and strings may span lines.
        let mut raw = line.trim_end().to_string();
        while !is_toml(&raw) {
            let Some(next) = lines.next() else { break };
            raw.push('\n');
            raw.push_str(next);
        }
        let (code, _) = split_comment(&raw);
        let code = code.trim();
        if let Some(name) = code.strip_prefix("[[").and_then(|c| c.strip_suffix("]]")) {
            items.push(Item::Header(name.trim().to_string(), true, raw));
        } else if let Some(name) = code.strip_prefix('[').and_then(|c| c.strip_suffix(']')) {
            items.push(Item::Header(name.trim().to_string(), false, raw));
        } else if let Some(e) = entry(&raw, &raw) {
            items.push(Item::On(e));
        }
    }
    items
}

// ---------- Comments ----------

/// A comment without its indentation and alignment.
fn plain(comment: &str) -> String {
    comment.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The explanations in a config: whole comment lines and what stands behind options.
fn explanations(items: &[Item]) -> HashSet<String> {
    items
        .iter()
        .filter_map(|i| match i {
            Item::Comment(c) => Some(plain(c)),
            Item::On(e) | Item::Off(e) => e.comment.as_deref().map(plain),
            _ => None,
        })
        .filter(|c| c != "#")
        .collect()
}

/// Comments that come from an example, this one or an earlier one.
struct Known(HashSet<String>);

impl Known {
    fn new(example: &[Item]) -> Self {
        let mut all = explanations(example);
        all.extend(OLD_COMMENTS.lines().map(plain));
        all.insert("#".into());
        all.extend(example.iter().filter_map(|i| match i {
            Item::Off(e) => Some(plain(&e.raw)),
            _ => None,
        }));
        Self(all)
    }

    fn has(&self, comment: &str) -> bool {
        self.0.contains(&plain(comment))
    }

    /// The user's own lines of a run of comment lines. A widget or gesture that was
    /// commented out can have lines that the examples have too (`# type = "button"`), so
    /// code next to an own line stays with it.
    fn own(&self, run: &[String]) -> Vec<String> {
        let code = |l: &String| {
            let s = l.trim_start().trim_start_matches('#').trim();
            s.starts_with('[') || is_toml(s) && s.contains('=')
        };
        let mut keep: Vec<bool> = run.iter().map(|l| !self.has(l)).collect();
        for i in 1..run.len() {
            keep[i] |= keep[i - 1] && code(&run[i - 1]) && code(&run[i]);
        }
        for i in (1..run.len()).rev() {
            keep[i - 1] |= keep[i] && code(&run[i]) && code(&run[i - 1]);
        }
        run.iter()
            .zip(keep)
            .filter(|(_, k)| *k)
            .map(|(l, _)| l.clone())
            .collect()
    }
}

// ---------- The user's config, taken apart ----------

/// An option of the user with the own comments above it.
struct Mine {
    entry: Entry,
    on: bool,
    own: Vec<String>,
}

#[derive(Default)]
struct Section {
    name: String,
    own: Vec<String>,
    options: Vec<Mine>,
}

/// What the user has: the sections (the first one without a name), the lists
/// (`[[widget]]` and so on, by the first part of their name) as text, and the own comments
/// at the end.
struct User {
    sections: Vec<Section>,
    lists: Vec<(String, String)>,
    end: Vec<String>,
}

fn root(name: &str) -> &str {
    name.split('.').next().unwrap_or(name).trim()
}

fn take_apart(items: &[Item], example: &Example, known: &Known) -> User {
    let mut user = User {
        sections: vec![Section::default()],
        lists: Vec::new(),
        end: Vec::new(),
    };
    let mut own: Vec<String> = Vec::new();
    let mut run: Vec<String> = Vec::new();
    // Inside a `[[list]]`: its lines are kept as they are.
    let mut list: Option<String> = None;
    let mut after_option = false;
    for item in items {
        if !matches!(item, Item::Comment(_)) {
            own.extend(known.own(&std::mem::take(&mut run)));
        }
        let was_option = std::mem::replace(&mut after_option, false);
        match item {
            // A paragraph of its own stays one.
            Item::Blank => {
                if own.last().is_some_and(|l| !l.is_empty()) {
                    own.push(String::new());
                }
            }
            Item::Comment(c) => {
                // Indented below an option of a list: the rest of its comment.
                if let Some((_, text)) = user
                    .lists
                    .last_mut()
                    .filter(|_| list.is_some() && was_option && c.starts_with([' ', '\t']))
                {
                    text.push_str(&format!("{c}\n"));
                    after_option = true;
                } else {
                    run.push(c.clone());
                }
            }
            Item::Header(name, true, raw) => {
                let text = own.drain(..).chain([raw.clone()]).collect::<Vec<_>>();
                let first = !user.lists.is_empty()
                    && name.contains('.')
                    && list.as_deref() == Some(root(name));
                // A list inside a list stays with it.
                let text = format!("{}{}\n", if first { "\n" } else { "" }, text.join("\n"));
                match user.lists.last_mut().filter(|_| first) {
                    Some((_, t)) => t.push_str(&text),
                    None => user.lists.push((root(name).to_string(), text)),
                }
                list = Some(root(name).to_string());
            }
            Item::Header(name, false, _) => {
                list = None;
                user.sections.push(Section {
                    name: name.clone(),
                    own: std::mem::take(&mut own),
                    options: Vec::new(),
                });
            }
            Item::On(e) if list.is_some() => {
                if let Some((_, text)) = user.lists.last_mut() {
                    for l in own.drain(..) {
                        text.push_str(&format!("{l}\n"));
                    }
                    text.push_str(&format!("{}\n", e.raw));
                    after_option = true;
                }
            }
            Item::Off(e) if list.is_some() => run.push(e.raw.clone()),
            Item::On(e) | Item::Off(e) => {
                let on = matches!(item, Item::On(_));
                let Some(section) = user.sections.last_mut() else {
                    continue;
                };
                let taken = section.options.iter().any(|o| o.entry.name == e.name);
                if !on && (taken || !example.has(&section.name, &e.name)) {
                    run.push(e.raw.clone());
                    continue;
                }
                let mut entry = e.clone();
                if let Some(c) = &e.comment {
                    if !known.has(c) {
                        // The example's comment goes behind it, the own one above.
                        own.push(c.clone());
                        entry.comment = None;
                    }
                }
                // Switched on below its commented-out line: only that one counts.
                if let Some(old) = section.options.iter_mut().find(|o| o.entry.name == e.name) {
                    if !known.has(&old.entry.raw) && old.entry.value() != entry.value() {
                        old.own.push(old.entry.raw.clone());
                    }
                    old.own.append(&mut own);
                    old.entry = entry;
                    old.on = true;
                    continue;
                }
                section.options.push(Mine {
                    entry,
                    on,
                    own: std::mem::take(&mut own),
                });
            }
        }
    }
    own.extend(known.own(&run));
    if own.last().is_some_and(String::is_empty) {
        own.pop();
    }
    user.end = own;
    user
}

/// The example's options by section, and where its parts end.
struct Example {
    items: Vec<Item>,
    options: HashSet<(String, String)>,
}

impl Example {
    fn new() -> Self {
        let mut items = read(EXAMPLE);
        // Its widgets are replaced by the user's.
        if let Some(i) = items
            .iter()
            .position(|i| matches!(i, Item::Header(_, true, _)))
        {
            items.truncate(i);
        }
        let mut section = String::new();
        let mut options = HashSet::new();
        for i in &items {
            match i {
                Item::Header(name, ..) => section = name.clone(),
                Item::On(e) | Item::Off(e) => {
                    options.insert((section.clone(), e.name.clone()));
                }
                _ => {}
            }
        }
        Self { items, options }
    }

    fn has(&self, section: &str, option: &str) -> bool {
        self.options
            .contains(&(section.to_string(), option.to_string()))
    }

    /// The item after which options of the user that the example does not know go: the last
    /// option of the section that starts at `from`, with the rest of its comment.
    fn last_option(&self, from: usize) -> usize {
        let mut last = from;
        for (i, item) in self.items.iter().enumerate().skip(from) {
            match item {
                Item::On(_) | Item::Off(_) => last = i,
                Item::Comment(c) if last == i.wrapping_sub(1) && c.starts_with(' ') => last = i,
                Item::Header(..) if i > from => break,
                _ => {}
            }
        }
        last
    }

    /// The item after which the user's lists named `list` go: the end of the comment with
    /// the example of one.
    fn list_place(&self, list: &str) -> Option<usize> {
        let start = |c: &str| {
            c.strip_prefix("# [[")
                .and_then(|c| c.split_once("]]"))
                .is_some_and(|(name, _)| root(name) == list)
        };
        let at = self
            .items
            .iter()
            .rposition(|i| matches!(i, Item::Comment(c) if start(c)))?;
        let len = self.items[at..]
            .iter()
            .take_while(|i| matches!(i, Item::Comment(_)))
            .count();
        Some(at + len - 1)
    }
}

// ---------- Writing ----------

fn push(out: &mut String, line: &str) {
    out.push_str(line);
    out.push('\n');
}

/// The example's option `e` with what the user has for it.
fn write_option(out: &mut String, e: &Entry, on_in_example: bool, mine: Option<&Mine>) {
    let comment = e.comment.as_deref();
    let Some(m) = mine else {
        if on_in_example {
            push(out, &Entry::line("# ", &e.code, comment, e.column()));
        } else {
            push(out, &e.raw);
        }
        return;
    };
    for l in &m.own {
        push(out, l);
    }
    let same = m.entry.comment.as_deref().map(plain) == comment.map(plain);
    if same {
        push(out, &m.entry.raw);
    } else {
        let prefix = if m.on { "" } else { "# " };
        push(
            out,
            &Entry::line(prefix, &m.entry.code, comment, e.column()),
        );
    }
}

fn write_lists(out: &mut String, user: &mut User, name: Option<&str>) {
    user.lists.retain(|(list, text)| {
        let here = name.is_none_or(|n| n == list);
        if here {
            out.push('\n');
            out.push_str(text);
        }
        !here
    });
}

/// `text` with the explanations of the current example. An error if it is not valid TOML
/// or written in a way this cannot take apart.
pub fn updated(text: &str) -> Result<String, String> {
    let before: toml::Table = toml::from_str(text).map_err(|e| e.to_string())?;
    let example = Example::new();
    let known = Known::new(&read(EXAMPLE));
    let mut user = take_apart(&read(text), &example, &known);

    let places: Vec<(usize, String)> = {
        let mut names: Vec<&String> = user.lists.iter().map(|(n, _)| n).collect();
        names.dedup();
        names
            .into_iter()
            .filter_map(|n| Some((example.list_place(n)?, n.clone())))
            .collect()
    };
    let mut out = String::new();
    let mut section = user.sections.remove(0);
    let mut last = example.last_option(0);
    for (i, item) in example.items.iter().enumerate() {
        match item {
            Item::Blank => out.push('\n'),
            Item::Comment(c) => push(&mut out, c),
            Item::Header(name, _, raw) => {
                section = match user.sections.iter().position(|s| &s.name == name) {
                    Some(at) => user.sections.remove(at),
                    None => Section::default(),
                };
                for l in &section.own {
                    push(&mut out, l);
                }
                push(&mut out, raw);
                last = example.last_option(i);
            }
            Item::On(e) | Item::Off(e) => {
                let at = section.options.iter().position(|o| o.entry.name == e.name);
                let mine = at.map(|at| section.options.remove(at));
                write_option(&mut out, e, matches!(item, Item::On(_)), mine.as_ref());
            }
        }
        if i == last {
            for m in section.options.drain(..) {
                for l in &m.own {
                    push(&mut out, l);
                }
                push(&mut out, &m.entry.raw);
            }
        }
        for (_, name) in places.iter().filter(|(at, _)| *at == i) {
            write_lists(&mut out, &mut user, Some(name));
        }
    }
    for s in std::mem::take(&mut user.sections) {
        out.push('\n');
        for l in &s.own {
            push(&mut out, l);
        }
        push(&mut out, &format!("[{}]", s.name));
        for m in &s.options {
            for l in &m.own {
                push(&mut out, l);
            }
            push(&mut out, &m.entry.raw);
        }
    }
    let mut out = format!("{}\n", out.trim_end());
    write_lists(&mut out, &mut user, None);
    if !user.end.is_empty() {
        out.push('\n');
        for l in &user.end {
            push(&mut out, l);
        }
    }

    // The point of it all: the settings are the same as before.
    let after: toml::Table = toml::from_str(&out)
        .map_err(|_| "it is written in a way that cannot be updated automatically".to_string())?;
    if filled(after) != filled(before) {
        return Err("it could not be updated without changing settings".into());
    }
    Ok(out)
}

/// Without empty sections, which mean the same as none.
fn filled(mut t: toml::Table) -> toml::Table {
    t.retain(|_, v| v.as_table().is_none_or(|t| !t.is_empty()));
    t
}

/// Whether `text` came from an example and lacks explanations of the current one.
fn outdated(text: &str) -> bool {
    let Ok(new) = updated(text) else {
        return false;
    };
    let have = explanations(&read(text));
    let example = explanations(&read(EXAMPLE));
    let known = Known::new(&read(EXAMPLE));
    have.iter().filter(|c| known.has(c)).count() >= FROM_EXAMPLE
        && explanations(&read(&new))
            .iter()
            .any(|c| example.contains(c) && !have.contains(c))
}

// ---------- Files ----------

/// The old file is kept under this name (`config.toml.bak` is the layout editor's).
fn kept(path: &Path) -> PathBuf {
    path.with_extension("toml.old")
}

/// Updates the config file. Returns where the old one is kept, `None` if it was up to date.
pub fn update_file(path: &Path) -> Result<Option<PathBuf>, String> {
    // A link (dotfiles) stays one.
    let path = path
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let text = std::fs::read_to_string(&path).map_err(|e| err(&e))?;
    let new = updated(&text).map_err(|e| err(&e))?;
    if new == text {
        return Ok(None);
    }
    let old = kept(&path);
    // Copying keeps the permissions; renaming never shows a reader half a file.
    std::fs::copy(&path, &old).map_err(|e| format!("{}: {e}", old.display()))?;
    let tmp = path.with_extension("toml.tmp");
    std::fs::copy(&path, &tmp)
        .and_then(|_| std::fs::write(&tmp, new))
        .and_then(|()| std::fs::rename(&tmp, &path))
        .map_err(|e| err(&e))?;
    Ok(Some(old))
}

/// `touchveil-overlay --update-config`: updates and says what happened.
pub fn run(path: Option<&Path>) -> Result<(), String> {
    let path = path.ok_or("No config.toml found.")?;
    match update_file(path)? {
        Some(old) => println!(
            "Explanations in {} updated, your settings are unchanged. The old file is kept as {}.",
            path.display(),
            old.display()
        ),
        None => println!("{} is up to date.", path.display()),
    }
    Ok(())
}

/// Remembers that the box was shown. It is never shown again, whatever the answer was.
fn marker() -> PathBuf {
    crate::scratchpad::store::data_dir().join("config-update-offered")
}

/// Whether the box should be shown for the config at `path`.
pub fn should_offer(path: &Path) -> bool {
    if marker().exists() {
        return false;
    }
    let Ok(path) = path.canonicalize() else {
        return false;
    };
    // Not for a config that cannot be written (/etc, NixOS), nor if it cannot be remembered.
    std::fs::read_to_string(&path).is_ok_and(|t| outdated(&t))
        && writable(&path.with_extension("toml.tmp"))
        && writable(&marker().with_extension("tmp"))
}

/// Whether files like `probe` can be created.
fn writable(probe: &Path) -> bool {
    let made = probe
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(probe, ""));
    if let Err(e) = &made {
        eprintln!("Config update not offered: {}: {e}", probe.display());
        return false;
    }
    let _ = std::fs::remove_file(probe);
    true
}

/// To be called before the box is shown: `false` if it was shown before, or if that cannot
/// be remembered (then it must not be shown, it would come again on every start).
pub fn claim_offer() -> bool {
    claim(&marker())
}

fn claim(marker: &Path) -> bool {
    let made = marker
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::File::create_new(marker));
    match made {
        Ok(_) => true,
        Err(e) => {
            eprintln!("Config update not offered: {}: {e}", marker.display());
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A config of an earlier version: old and missing explanations, changed values, own
    /// comments, widgets, a gesture and a folder.
    const OLD: &str = r##"# Lives at ~/.config/touchveil/config.toml (install.sh creates it).
# All fields are optional; the values shown are the defaults.

# my touchscreen, the left one
device = "wch*touch"

rotate = 90

[gesture]
# Where the gesture starts and where the panel slides in from:
#   "left" | "right" | "top" | "bottom"
edge = "left"
fingers = 3             # three, two is taken
travel = 0.35           # distance for 100 % progress, fraction of the screen

[overlay]
title = "Desk # 1"
size = 0.45                 # panel width (left/right) or height (top/bottom), 1.0 = full screen
width = 0.5
edge_hint = "glow"          # glowing strip at the edge as soon as a finger is in the start zone

[scratchpad]
# hint when the note no longer fits well into Markdown
colors = [
  "#ffffff", # white
  "#000000",
]

[mirror]
output = "DP-1"
# fps = 60

# [[gestures]]
# direction = "left"
# fingers = 3
# dispatch = "workspace e+1"

[[gestures]]
direction = "up"
exec = "foot"

[apps]
rows = 4                    # rows of icons (2 to 5); pinching the icons or + / - change
                            #   it, and the overlay writes the new value back here

[[apps.folder]]
name = "Games"
apps = ["steam"]

# Every widget: type, col, row (from 1), optional w/h (cells, default 1),
# Buttons and toggles: confirm = true only fires on a second tap (within 3 s).

# the clock
[[widget]]
type = "display"
exec = "date +%H:%M"        # 24 h
                            # not 12 h
col = 1
row = 1

# [[widget]]
# type = "button"
# label = "Not now"
# exec = "true"
# col = 1
# row = 2

[[widget]]
type = "button"
exec = "true"
col = 2
row = 1
# last words
"##;

    #[test]
    fn settings_and_own_comments_stay() {
        // `updated` itself checks that the values are the same.
        let new = updated(OLD).unwrap();
        for own in [
            "# my touchscreen, the left one\ndevice = \"wch*touch\"\n",
            "# three, two is taken\nfingers = 3             # fingers required",
            "title = \"Desk # 1\"\n",
            "width = 0.5\n",
            "\"#ffffff\", # white\n",
            "# fps = 60                  # upper limit; frames",
            "# the clock\n[[widget]]\n",
            "# 24 h\n                            # not 12 h\n",
            "# [[widget]]\n# type = \"button\"\n# label = \"Not now\"\n# exec = \"true\"\n# col = 1\n# row = 2\n\n[[widget]]\n",
            "# last words\n",
        ] {
            assert_eq!(new.matches(own).count(), 1, "{own}\n---\n{new}");
        }
        // Old explanations are replaced, new ones are there.
        for gone in [
            "glowing strip at the edge",
            "hint when the note",
            "# Buttons and toggles:",
        ] {
            assert!(!new.contains(gone), "{gone}");
        }
        assert!(new.contains("edge_hint = \"glow\"          # as soon as a finger"));
        assert!(new.contains("[switcher]\n# gesture = true "));
        assert!(new.contains("output = \"DP-1\"             # monitor to mirror"));
        // The user's gesture stands behind the examples, not between other sections.
        let at = |s: &str| new.find(s).unwrap();
        assert!(at("dispatch = \"killactive\"") < at("\n[[gestures]]"));
        assert!(at("\n[[gestures]]") < at("# Gallery of the installed apps"));
        assert!(at("# [[apps.folder]]") < at("\n[[apps.folder]]"));
    }

    #[test]
    fn updating_twice_changes_nothing() {
        let once = updated(OLD).unwrap();
        assert_eq!(updated(&once).unwrap(), once);
        assert!(outdated(OLD));
        assert!(!outdated(&once));
    }

    #[test]
    fn everything_is_explained_afterwards() {
        let new = updated(OLD).unwrap();
        let have = explanations(&read(&new));
        let missing: Vec<_> = explanations(&Example::new().items)
            .into_iter()
            .filter(|c| !have.contains(c))
            .collect();
        assert!(missing.is_empty(), "{missing:?}");
    }

    #[test]
    fn the_example_is_up_to_date() {
        assert_eq!(updated(EXAMPLE).unwrap(), EXAMPLE);
        // Neither other values nor switched-on and switched-off options make it outdated.
        let text = EXAMPLE
            .replace("size = 0.45 ", "size = 0.3 ")
            .replace("# output = \"DP-1\"  ", "output = \"DP-2\"  ")
            .replace("\nfling = true ", "\n# fling = true ");
        assert_ne!(text, EXAMPLE);
        assert_eq!(updated(&text).unwrap(), text);
        assert!(!outdated(&text));
    }

    #[test]
    fn only_configs_from_the_example_are_offered_it() {
        assert!(!outdated(""));
        assert!(!outdated("[overlay]\nsize = 0.3 # small\n"));
        assert!(!outdated("this is = not toml ["));
        // By hand it works for those too, or says why not.
        assert!(updated("[overlay]\nsize = 0.3 # small\n").is_ok());
        assert!(updated("this is = not toml [").is_err());
        assert!(updated("overlay.size = 0.3\n").is_err());
    }

    #[test]
    fn unknown_parts_are_kept() {
        let new = updated("[mine]\n# why\na = 1\n[[other]]\nb = 2\n").unwrap();
        assert!(new.contains("\n[mine]\n# why\na = 1\n"));
        assert!(new.contains("\n[[other]]\nb = 2\n"));
    }

    #[test]
    fn the_file_is_replaced_and_the_old_one_kept() {
        let dir = std::env::temp_dir().join(format!("touchveil-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (file, link) = (dir.join("config.toml"), dir.join("link.toml"));
        std::fs::write(&file, OLD).unwrap();
        std::os::unix::fs::symlink(&file, &link).unwrap();
        let old = update_file(&link).unwrap().unwrap();
        assert_eq!(std::fs::read_to_string(old).unwrap(), OLD);
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            updated(OLD).unwrap()
        );
        assert!(link.is_symlink());
        assert_eq!(update_file(&file).unwrap(), None);
        // Offered once, and never if that cannot be remembered.
        let marker = dir.join("new/marker");
        assert!(claim(&marker));
        assert!(!claim(&marker));
        assert!(!claim(&file.join("marker")));
        let _ = std::fs::remove_dir_all(dir);
    }
}
