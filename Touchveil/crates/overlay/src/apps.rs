//! The installed apps, read from their desktop entries (`applications/*.desktop` in the
//! XDG data directories) the way app launchers do, and the command that starts one.
//!
//! Follows the Desktop Entry Specification: an entry in an earlier data directory hides
//! one with the same id in a later one; `NoDisplay`, `Hidden`, `OnlyShowIn`/`NotShowIn`
//! and `TryExec` leave an app out; names and comments come in the user's language.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// An app as the gallery shows it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct App {
    /// Desktop file id, without `.desktop` (e.g. `org.kde.dolphin`).
    pub id: String,
    pub name: String,
    /// `Comment=`, or `GenericName=` without one.
    pub comment: String,
    pub icon: Option<PathBuf>,
    /// `Exec=` split into arguments, field codes already handled.
    pub exec: Vec<String>,
    /// Runs in a terminal.
    pub terminal: bool,
    /// Working directory (`Path=`).
    pub dir: Option<String>,
    /// Main category (one of [`GROUPS`]), if it has one.
    pub group: Option<&'static str>,
    /// `StartupWMClass=`: the app id of its windows, when that differs from the file id.
    pub wm_class: Option<String>,
}

impl App {
    /// Whether a window with this app id belongs to the app.
    pub fn owns_window(&self, app_id: &str) -> bool {
        if app_id.is_empty() {
            return false;
        }
        let last = self.id.rsplit('.').next().unwrap_or(&self.id);
        app_id.eq_ignore_ascii_case(&self.id)
            || app_id.eq_ignore_ascii_case(last)
            || self
                .wm_class
                .as_deref()
                .is_some_and(|c| app_id.eq_ignore_ascii_case(c))
    }
}

/// Main categories of the spec, as the filter bar names them, in this order.
pub const GROUPS: [(&str, &[&str]); 10] = [
    ("Internet", &["Network"]),
    ("Office", &["Office"]),
    ("Media", &["AudioVideo", "Audio", "Video"]),
    ("Graphics", &["Graphics"]),
    ("Games", &["Game"]),
    ("Development", &["Development"]),
    ("Education", &["Education", "Science"]),
    ("Utilities", &["Utility"]),
    ("Settings", &["Settings"]),
    ("System", &["System"]),
];

fn group_of(categories: &str) -> Option<&'static str> {
    let cats: Vec<&str> = categories.split(';').filter(|c| !c.is_empty()).collect();
    // The first main category the app names decides, in the app's own order.
    cats.iter().find_map(|c| {
        GROUPS
            .iter()
            .find(|(_, names)| names.contains(c))
            .map(|(g, _)| *g)
    })
}

/// What the scan depends on: the `applications` directories and when they last changed.
pub type Stamp = Vec<(PathBuf, Option<SystemTime>)>;

/// The `applications` directories, most important first.
pub fn app_dirs() -> Vec<PathBuf> {
    crate::workspaces::appicon::data_dirs()
        .into_iter()
        .map(|d| d.join("applications"))
        .collect()
}

/// When each directory (and its subdirectories) last changed; a rescan is due when this
/// differs from the last one.
pub fn stamp(dirs: &[PathBuf]) -> Stamp {
    let mut out = Vec::new();
    for d in dirs {
        stamp_dir(d, &mut out, 0);
    }
    out
}

fn stamp_dir(d: &Path, out: &mut Stamp, depth: u32) {
    let modified = std::fs::metadata(d).and_then(|m| m.modified()).ok();
    out.push((d.to_path_buf(), modified));
    if modified.is_none() || depth > 3 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(d) else {
        return;
    };
    let mut subs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    subs.sort();
    for s in subs {
        stamp_dir(&s, out, depth + 1);
    }
}

/// Environment the entries are judged by.
pub struct Env {
    /// Locale keys to try, most specific first (`de_DE`, `de`).
    pub locales: Vec<String>,
    /// `$XDG_CURRENT_DESKTOP`, split.
    pub desktops: Vec<String>,
    /// `$PATH`, for `TryExec`.
    pub path: Vec<PathBuf>,
    /// Data directories, for the icons.
    pub data_dirs: Vec<PathBuf>,
}

impl Env {
    pub fn from_process() -> Self {
        let var = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        let locale = var("LC_ALL")
            .or_else(|| var("LC_MESSAGES"))
            .or_else(|| var("LANG"))
            .unwrap_or_default();
        Self {
            locales: locales(&locale),
            desktops: var("XDG_CURRENT_DESKTOP")
                .unwrap_or_default()
                .split(':')
                .filter(|s| !s.is_empty())
                .map(String::from)
                .collect(),
            path: std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect(),
            data_dirs: crate::workspaces::appicon::data_dirs(),
        }
    }
}

/// `de_DE.UTF-8@euro` -> `de_DE@euro`, `de_DE`, `de@euro`, `de` (the spec's order).
fn locales(locale: &str) -> Vec<String> {
    if locale.is_empty() || locale == "C" || locale == "POSIX" {
        return Vec::new();
    }
    let (rest, modifier) = match locale.split_once('@') {
        Some((r, m)) => (r, Some(m)),
        None => (locale, None),
    };
    let rest = rest.split('.').next().unwrap_or(rest);
    let (lang, country) = match rest.split_once('_') {
        Some((l, c)) => (l, Some(c)),
        None => (rest, None),
    };
    let mut out = Vec::new();
    if let (Some(c), Some(m)) = (country, modifier) {
        out.push(format!("{lang}_{c}@{m}"));
    }
    if let Some(c) = country {
        out.push(format!("{lang}_{c}"));
    }
    if let Some(m) = modifier {
        out.push(format!("{lang}@{m}"));
    }
    out.push(lang.to_string());
    out
}

/// All apps in `dirs` (most important first), sorted by name.
pub fn scan(dirs: &[PathBuf], env: &Env) -> Vec<App> {
    let mut seen: HashMap<String, ()> = HashMap::new();
    let mut apps = Vec::new();
    for d in dirs {
        let mut files = Vec::new();
        collect(d, "", &mut files, 0);
        files.sort();
        for (id, path) in files {
            // The first entry with an id wins, even a hidden one (it hides the others).
            if seen.insert(id.clone(), ()).is_some() {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            if let Some(app) = parse(&id, &path, &text, env) {
                apps.push(app);
            }
        }
    }
    apps.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    apps
}

/// Desktop files below `dir`; files in subdirectories get ids like `kde-foo`.
fn collect(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>, depth: u32) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let path = e.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if path.is_dir() {
            if depth < 3 {
                collect(&path, &format!("{prefix}{name}-"), out, depth + 1);
            }
        } else if let Some(stem) = name.strip_suffix(".desktop") {
            out.push((format!("{prefix}{stem}"), path));
        }
    }
}

/// Keys of the `[Desktop Entry]` group, values unescaped.
fn entry_keys(text: &str) -> HashMap<String, String> {
    let mut keys = HashMap::new();
    let mut in_entry = false;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            keys.entry(k.trim().to_string())
                .or_insert_with(|| unescape(v.trim()));
        }
    }
    keys
}

/// The escapes of string values: `\s \n \t \r \\`.
fn unescape(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut chars = v.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('s') => out.push(' '),
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\\') => out.push('\\'),
            Some(o) => {
                out.push('\\');
                out.push(o);
            }
            None => out.push('\\'),
        }
    }
    out
}

fn localized(keys: &HashMap<String, String>, key: &str, env: &Env) -> Option<String> {
    env.locales
        .iter()
        .find_map(|l| keys.get(&format!("{key}[{l}]")))
        .or_else(|| keys.get(key))
        .filter(|v| !v.is_empty())
        .cloned()
}

fn is_true(keys: &HashMap<String, String>, key: &str) -> bool {
    keys.get(key).is_some_and(|v| v == "true")
}

fn list(v: &str) -> impl Iterator<Item = &str> {
    v.split(';').filter(|s| !s.is_empty())
}

/// One desktop entry; `None` if it is no app to show.
fn parse(id: &str, path: &Path, text: &str, env: &Env) -> Option<App> {
    let keys = entry_keys(text);
    if is_true(&keys, "NoDisplay") {
        return None;
    }
    if let Some(only) = keys.get("OnlyShowIn") {
        if !list(only).any(|d| env.desktops.iter().any(|x| x == d)) {
            return None;
        }
    }
    if let Some(not) = keys.get("NotShowIn") {
        if list(not).any(|d| env.desktops.iter().any(|x| x == d)) {
            return None;
        }
    }
    entry(id, path, &keys, env, None)
}

/// The installed app with the desktop file id `id` (with or without `.desktop`), set up to
/// open `target`. Also finds apps that menus leave out.
pub fn opener(id: &str, dirs: &[PathBuf], env: &Env, target: &Path) -> Option<App> {
    let id = id.strip_suffix(".desktop").unwrap_or(id);
    for d in dirs {
        let mut files = Vec::new();
        collect(d, "", &mut files, 0);
        let Some((_, path)) = files.into_iter().find(|(i, _)| i == id) else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        return entry(id, &path, &entry_keys(&text), env, Some(target))
            .filter(|a| executable(&a.exec[0], &env.path));
    }
    None
}

/// The app of an entry, opening `target` if given.
fn entry(
    id: &str,
    path: &Path,
    keys: &HashMap<String, String>,
    env: &Env,
    target: Option<&Path>,
) -> Option<App> {
    if keys.get("Type").map(String::as_str) != Some("Application") || is_true(keys, "Hidden") {
        return None;
    }
    if let Some(t) = keys.get("TryExec").filter(|t| !t.is_empty()) {
        if !executable(t, &env.path) {
            return None;
        }
    }
    let name = localized(keys, "Name", env)?;
    let icon_name = keys.get("Icon").cloned().unwrap_or_default();
    let exec = split_exec(
        keys.get("Exec")?,
        &ExecCtx {
            icon: &icon_name,
            name: &name,
            file: path,
            target,
        },
    )?;
    if exec.is_empty() {
        return None;
    }
    let comment = localized(keys, "Comment", env)
        .or_else(|| localized(keys, "GenericName", env))
        .unwrap_or_default();
    Some(App {
        id: id.to_string(),
        name,
        comment,
        icon: crate::workspaces::appicon::resolve(&env.data_dirs, &icon_name),
        exec,
        terminal: is_true(keys, "Terminal"),
        dir: keys.get("Path").filter(|p| !p.is_empty()).cloned(),
        group: keys.get("Categories").and_then(|c| group_of(c)),
        wm_class: keys
            .get("StartupWMClass")
            .filter(|c| !c.is_empty())
            .cloned(),
    })
}

fn executable(prog: &str, path: &[PathBuf]) -> bool {
    use std::os::unix::fs::PermissionsExt;
    let ok = |p: &Path| {
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    };
    if prog.contains('/') {
        return ok(Path::new(prog));
    }
    path.iter().any(|d| ok(&d.join(prog)))
}

/// What the field codes `%i %c %k` stand for.
struct ExecCtx<'a> {
    icon: &'a str,
    name: &'a str,
    file: &'a Path,
    /// What the app should open (`%f` `%u` and the like).
    target: Option<&'a Path>,
}

/// Splits an `Exec=` value into arguments: double quotes group, a backslash in quotes
/// escapes `"` `` ` `` `$` `\`. Field codes for files and URLs become the target (added at
/// the end if there is none) or are left out without one, `%i` `%c` `%k` are filled in,
/// `%%` is `%`. `None` if the quotes are broken.
fn split_exec(exec: &str, ctx: &ExecCtx) -> Option<Vec<String>> {
    // Arguments with a flag: was it quoted (field codes only count unquoted).
    let mut raw: Vec<(String, bool)> = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut in_arg = false;
    let mut in_quotes = false;
    let mut chars = exec.chars();
    while let Some(c) = chars.next() {
        if in_quotes {
            match c {
                '"' => in_quotes = false,
                '\\' => match chars.next() {
                    Some(n @ ('"' | '`' | '$' | '\\')) => cur.push(n),
                    Some(n) => {
                        cur.push('\\');
                        cur.push(n);
                    }
                    None => return None,
                },
                _ => cur.push(c),
            }
            continue;
        }
        match c {
            ' ' | '\t' => {
                if in_arg {
                    raw.push((std::mem::take(&mut cur), quoted));
                    in_arg = false;
                    quoted = false;
                }
            }
            '"' => {
                in_quotes = true;
                in_arg = true;
                quoted = true;
            }
            _ => {
                cur.push(c);
                in_arg = true;
            }
        }
    }
    if in_quotes {
        return None;
    }
    if in_arg {
        raw.push((cur, quoted));
    }
    let target = ctx.target.map(|t| t.to_string_lossy().into_owned());
    let mut placed = false;
    let mut out = Vec::new();
    for (arg, quoted) in raw {
        if quoted {
            out.push(arg);
            continue;
        }
        match arg.as_str() {
            "%f" | "%F" | "%u" | "%U" if target.is_some() => {
                out.extend(target.clone());
                placed = true;
            }
            "%f" | "%F" | "%u" | "%U" | "%d" | "%D" | "%n" | "%N" | "%v" | "%m" => {}
            "%i" => {
                if !ctx.icon.is_empty() {
                    out.push("--icon".into());
                    out.push(ctx.icon.into());
                }
            }
            _ => {
                let a = expand_codes(&arg, ctx, &mut placed);
                if !a.is_empty() {
                    out.push(a);
                }
            }
        }
    }
    if !placed && !out.is_empty() {
        out.extend(target);
    }
    Some(out)
}

/// Field codes inside an argument; `placed` is set if the target was one.
fn expand_codes(arg: &str, ctx: &ExecCtx, placed: &mut bool) -> String {
    let mut out = String::new();
    let mut chars = arg.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('%') => out.push('%'),
            Some('c') => out.push_str(ctx.name),
            Some('k') => out.push_str(&ctx.file.to_string_lossy()),
            Some('f' | 'F' | 'u' | 'U') if ctx.target.is_some() => {
                out.extend(ctx.target.map(|t| t.to_string_lossy()));
                *placed = true;
            }
            // Files, URLs, the deprecated ones and unknown codes: left out.
            Some(_) | None => {}
        }
    }
    out
}

/// Quotes an argument for `sh`.
pub fn sh_quote(a: &str) -> String {
    let safe = !a.is_empty()
        && a.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:,+@%".contains(c));
    if safe {
        a.to_string()
    } else {
        format!("'{}'", a.replace('\'', "'\\''"))
    }
}

/// How apps are started (from `[apps]`).
pub struct Launch<'a> {
    /// Runs a command in a terminal; the app's command is appended.
    pub terminal: &'a str,
    /// Put in front of every command (e.g. `uwsm app --`).
    pub prefix: &'a str,
}

impl Launch<'_> {
    /// The shell command that starts `app`.
    pub fn command(&self, app: &App) -> String {
        let args: Vec<String> = app.exec.iter().map(|a| sh_quote(a)).collect();
        let mut cmd = args.join(" ");
        if app.terminal {
            cmd = format!("{} {cmd}", self.terminal_cmd());
        }
        cmd = self.prefixed(cmd);
        if let Some(d) = &app.dir {
            cmd = format!("cd {} && {cmd}", sh_quote(d));
        }
        cmd
    }

    /// The shell command that runs `cmd` (a shell command too) in a terminal.
    pub fn in_terminal(&self, cmd: &str) -> String {
        self.prefixed(format!("{} {cmd}", self.terminal_cmd()))
    }

    fn prefixed(&self, cmd: String) -> String {
        let prefix = self.prefix.trim();
        if prefix.is_empty() {
            cmd
        } else {
            format!("{prefix} {cmd}")
        }
    }

    fn terminal_cmd(&self) -> String {
        let t = self.terminal.trim();
        if !t.is_empty() {
            return t.to_string();
        }
        let path: Vec<PathBuf> =
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect();
        if executable("xdg-terminal-exec", &path) {
            return "xdg-terminal-exec".into();
        }
        match std::env::var("TERMINAL") {
            Ok(t) if !t.is_empty() => format!("{} -e", sh_quote(&t)),
            _ => installed_terminal(&path).into(),
        }
    }
}

/// Terminals and how they take a command, tried in this order.
const TERMINALS: [&str; 10] = [
    "foot",
    "kitty",
    "alacritty -e",
    "ghostty -e",
    "wezterm start --",
    "konsole -e",
    "ptyxis --",
    "kgx --",
    "gnome-terminal --",
    "xterm -e",
];

/// The first installed one of [`TERMINALS`].
fn installed_terminal(path: &[PathBuf]) -> &'static str {
    TERMINALS
        .into_iter()
        .find(|t| executable(t.split(' ').next().unwrap_or(t), path))
        .unwrap_or(TERMINALS[0])
}

/// Hyprland's name for a workspace in a `workspace` rule: numbers as they are, special
/// workspaces with their prefix, named ones with `name:`.
pub fn workspace_rule(name: &str) -> String {
    if name.starts_with("special:")
        || (!name.is_empty() && name.bytes().all(|b| b.is_ascii_digit()))
    {
        name.to_string()
    } else {
        format!("name:{name}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> Env {
        Env {
            locales: locales("de_DE.UTF-8"),
            desktops: vec!["Hyprland".into()],
            path: vec![],
            data_dirs: vec![],
        }
    }

    fn ctx() -> ExecCtx<'static> {
        ExecCtx {
            icon: "web",
            name: "Web",
            file: Path::new("/a/web.desktop"),
            target: None,
        }
    }

    #[test]
    fn locale_keys() {
        assert_eq!(
            locales("de_DE.UTF-8@euro"),
            ["de_DE@euro", "de_DE", "de@euro", "de"]
        );
        assert_eq!(locales("fr"), ["fr"]);
        assert!(locales("C").is_empty());
    }

    #[test]
    fn exec_is_split_like_the_spec_says() {
        let s = |e: &str| split_exec(e, &ctx());
        assert_eq!(s("firefox %u").unwrap(), ["firefox"]);
        assert_eq!(
            s(r#"sh -c "echo \"a b\" \$HOME" %F"#).unwrap(),
            ["sh", "-c", r#"echo "a b" $HOME"#]
        );
        assert_eq!(
            s("app %i --title=%c %%x").unwrap(),
            ["app", "--icon", "web", "--title=Web", "%x"]
        );
        assert_eq!(s("app  --file=%f").unwrap(), ["app", "--file="]);
        assert_eq!(s(r#"app "%u""#).unwrap(), ["app", "%u"]);
        assert_eq!(s("ed %k").unwrap(), ["ed", "/a/web.desktop"]);
        assert!(s(r#"app "open"#).is_none());
    }

    #[test]
    fn exec_opens_a_file() {
        let ctx = ExecCtx {
            target: Some(Path::new("/my dir/c.toml")),
            ..ctx()
        };
        let s = |e: &str| split_exec(e, &ctx).unwrap();
        assert_eq!(s("micro %F"), ["micro", "/my dir/c.toml"]);
        assert_eq!(s("ed --new %U -x"), ["ed", "--new", "/my dir/c.toml", "-x"]);
        assert_eq!(s("ed --file=%f"), ["ed", "--file=/my dir/c.toml"]);
        assert_eq!(s("ed"), ["ed", "/my dir/c.toml"]);
    }

    #[test]
    fn openers_are_found_by_id() {
        let dir = std::env::temp_dir().join(format!("touchveil-opener-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let write = |n: &str, exec: &str| {
            let text = format!(
                "[Desktop Entry]\nType=Application\nName=E\nExec={exec} %f\n\
                 Terminal=true\nNoDisplay=true\n"
            );
            std::fs::write(dir.join(n), text).unwrap();
        };
        write("ed.desktop", "sh");
        write("gone.desktop", "touchveil-no-such-editor");
        let env = Env {
            path: vec!["/bin".into(), "/usr/bin".into()],
            ..env()
        };
        let dirs = [dir.clone()];
        let find = |id: &str| opener(id, &dirs, &env, Path::new("/c.toml"));
        let app = find("ed.desktop").unwrap();
        assert!(app.terminal);
        assert_eq!(app.exec, ["sh", "/c.toml"]);
        assert!(find("gone.desktop").is_none());
        assert!(find("other.desktop").is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn commands_are_quoted_for_the_shell() {
        let app = App {
            id: "t".into(),
            name: "T".into(),
            comment: String::new(),
            icon: None,
            exec: vec!["htop".into(), "it's".into()],
            terminal: true,
            dir: Some("/my dir".into()),
            group: None,
            wm_class: None,
        };
        let l = Launch {
            terminal: "kitty",
            prefix: "uwsm app --",
        };
        assert_eq!(
            l.command(&app),
            r#"cd '/my dir' && uwsm app -- kitty htop 'it'\''s'"#
        );
    }

    #[test]
    fn workspace_rules() {
        assert_eq!(workspace_rule("3"), "3");
        assert_eq!(workspace_rule("chat"), "name:chat");
        assert_eq!(workspace_rule("special:term"), "special:term");
    }

    #[test]
    fn scans_filters_and_localizes() {
        let tmp = std::env::temp_dir().join(format!("touchveil-apps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let local = tmp.join("local/applications");
        let sys = tmp.join("sys/applications");
        std::fs::create_dir_all(local.join("kde")).unwrap();
        std::fs::create_dir_all(&sys).unwrap();
        let write = |dir: &Path, f: &str, body: &str| {
            std::fs::write(
                dir.join(f),
                format!("[Desktop Entry]\nType=Application\n{body}"),
            )
            .unwrap()
        };
        write(&sys, "web.desktop", "Name=Web\nName[de]=Localized web\nComment=Browse\nExec=web %u\nCategories=Network;WebBrowser;\n[Desktop Action new]\nName=New\nExec=web --new\n");
        write(&sys, "editor.desktop", "Name=Editor\nGenericName=Text editor\nExec=ed\nStartupWMClass=EdWin\nCategories=Utility;Development;\n");
        // Hidden locally: hides the system one.
        write(&sys, "gone.desktop", "Name=Gone\nExec=gone\n");
        write(
            &local,
            "gone.desktop",
            "Name=Gone\nExec=gone\nHidden=true\n",
        );
        write(&sys, "nodisp.desktop", "Name=No\nExec=no\nNoDisplay=true\n");
        write(
            &sys,
            "gnome.desktop",
            "Name=Gnome only\nExec=g\nOnlyShowIn=GNOME;\n",
        );
        write(
            &sys,
            "try.desktop",
            "Name=Try\nExec=t\nTryExec=/does/not/exist\n",
        );
        std::fs::write(
            sys.join("link.desktop"),
            "[Desktop Entry]\nType=Link\nName=L\n",
        )
        .unwrap();
        write(
            &local.join("kde"),
            "term.desktop",
            "Name=Term\nExec=term\nTerminal=true\n",
        );
        let apps = scan(&[local, sys], &env());
        let ids: Vec<&str> = apps.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["editor", "web", "kde-term"]);
        let web = &apps[1];
        assert_eq!(web.name, "Localized web");
        assert_eq!(web.comment, "Browse");
        assert_eq!(web.exec, ["web"]);
        assert_eq!(web.group, Some("Internet"));
        assert_eq!(apps[0].comment, "Text editor");
        assert_eq!(apps[0].group, Some("Utilities"));
        assert!(apps[0].owns_window("edwin"));
        assert!(apps[2].terminal);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn windows_belong_to_apps() {
        let mut app = App {
            id: "org.mozilla.firefox".into(),
            name: "Firefox".into(),
            comment: String::new(),
            icon: None,
            exec: vec!["firefox".into()],
            terminal: false,
            dir: None,
            group: None,
            wm_class: None,
        };
        assert!(app.owns_window("firefox"));
        assert!(app.owns_window("org.mozilla.firefox"));
        assert!(!app.owns_window("thunderbird"));
        app.wm_class = Some("Navigator".into());
        assert!(app.owns_window("navigator"));
        assert!(!app.owns_window(""));
    }
}
