//! The icon of an app, from its app id: the `.desktop` file names the icon, the icon
//! theme (the GTK one, then hicolor and a few common ones) has the picture.

use std::path::{Path, PathBuf};

/// Data directories: `$XDG_DATA_HOME`, then `$XDG_DATA_DIRS`.
pub fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let mut dirs: Vec<PathBuf> = Vec::new();
    match std::env::var_os("XDG_DATA_HOME") {
        Some(d) if !d.is_empty() => dirs.push(d.into()),
        _ => dirs.extend(home.map(|h| h.join(".local/share"))),
    }
    let sys = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    dirs.extend(sys.split(':').filter(|s| !s.is_empty()).map(PathBuf::from));
    dirs
}

/// Path of the app's icon, if one can be found.
pub fn lookup(app_id: &str) -> Option<PathBuf> {
    if app_id.is_empty() || app_id.contains('/') {
        return None;
    }
    let dirs = data_dirs();
    let name = desktop_icon(&dirs, app_id).unwrap_or_else(|| app_id.to_lowercase());
    resolve(&dirs, &name)
}

/// Path of the picture an `Icon=` value names: an absolute path, or a name in the themes.
pub fn resolve(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    let p = Path::new(name);
    if p.is_absolute() {
        return p.is_file().then(|| p.to_path_buf());
    }
    if name.is_empty() || name.contains('/') {
        return None;
    }
    find_icon(dirs, name)
}

/// Path of a widget's `icon`: a path (`~/` is the home directory), or a name in the
/// themes, of an app or else of an action, a device or a status (`media-playback-start`).
pub fn widget_icon(dirs: &[PathBuf], spec: &str) -> Option<PathBuf> {
    if let Some(rest) = spec.strip_prefix("~/") {
        let p = PathBuf::from(std::env::var_os("HOME")?).join(rest);
        return p.is_file().then_some(p);
    }
    resolve(dirs, spec).or_else(|| {
        (!spec.is_empty() && !spec.contains('/'))
            .then(|| find_symbol(dirs, spec))
            .flatten()
    })
}

/// `Icon=` of the app's desktop file: `<app_id>.desktop` (also lowercase), or one whose
/// `StartupWMClass` is the app id.
fn desktop_icon(dirs: &[PathBuf], app_id: &str) -> Option<String> {
    let apps: Vec<PathBuf> = dirs.iter().map(|d| d.join("applications")).collect();
    for dir in &apps {
        for file in [
            format!("{app_id}.desktop"),
            format!("{}.desktop", app_id.to_lowercase()),
        ] {
            if let Some(icon) = read_entry(&dir.join(file), None) {
                return Some(icon);
            }
        }
    }
    for dir in &apps {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            if path.extension().is_some_and(|x| x == "desktop") {
                if let Some(icon) = read_entry(&path, Some(app_id)) {
                    return Some(icon);
                }
            }
        }
    }
    None
}

/// `Icon=` of the `[Desktop Entry]` group; with `wm_class`, only if `StartupWMClass` matches.
fn read_entry(path: &Path, wm_class: Option<&str>) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut in_entry = false;
    let (mut icon, mut class) = (None, None);
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_entry {
            continue;
        }
        if let Some(v) = line.strip_prefix("Icon=") {
            icon = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("StartupWMClass=") {
            class = Some(v.trim().to_string());
        }
    }
    if let Some(want) = wm_class {
        if !class.is_some_and(|c| c.eq_ignore_ascii_case(want)) {
            return None;
        }
    }
    icon.filter(|i| !i.is_empty())
}

/// The GTK icon theme (`gtk-icon-theme-name` in `~/.config/gtk-3.0/settings.ini`).
fn gtk_theme() -> Option<String> {
    let config = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(d) if !d.is_empty() => PathBuf::from(d),
        _ => PathBuf::from(std::env::var_os("HOME")?).join(".config"),
    };
    for v in ["gtk-4.0", "gtk-3.0"] {
        let Ok(text) = std::fs::read_to_string(config.join(v).join("settings.ini")) else {
            continue;
        };
        for line in text.lines() {
            if let Some((k, v)) = line.split_once('=') {
                if k.trim() == "gtk-icon-theme-name" {
                    return Some(v.trim().trim_matches('"').to_string());
                }
            }
        }
    }
    None
}

/// The directories of the icon themes, the user's theme first.
fn theme_dirs(dirs: &[PathBuf]) -> Vec<PathBuf> {
    let mut themes: Vec<String> = gtk_theme().into_iter().collect();
    for t in ["hicolor", "Adwaita", "breeze", "Papirus"] {
        if !themes.iter().any(|x| x == t) {
            themes.push(t.into());
        }
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        roots.push(PathBuf::from(home).join(".icons"));
    }
    roots.extend(dirs.iter().map(|d| d.join("icons")));
    themes
        .iter()
        .flat_map(|t| roots.iter().map(move |r| r.join(t)))
        .filter(|d| d.is_dir())
        .collect()
}

/// Largest fitting picture of `name` in the themes, then in `pixmaps`.
fn find_icon(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    const SIZES: [&str; 7] = [
        "scalable", "128x128", "256x256", "96x96", "64x64", "512x512", "48x48",
    ];
    for base in theme_dirs(dirs) {
        for size in SIZES {
            for ext in ["svg", "png"] {
                let p = base.join(size).join("apps").join(format!("{name}.{ext}"));
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    for d in dirs {
        for ext in ["svg", "png"] {
            let p = d.join("pixmaps").join(format!("{name}.{ext}"));
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// A picture of `name` in the themes that is not an app's. Themes sort by size and then
/// kind (`48x48/actions`) or the other way round (Breeze: `actions/22`).
fn find_symbol(dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    const SIZES: [&str; 10] = [
        "scalable", "128", "96", "64", "48", "32", "24", "22", "16", "symbolic",
    ];
    for base in theme_dirs(dirs) {
        for size in SIZES {
            let by_size = if size.starts_with(|c: char| c.is_ascii_digit()) {
                format!("{size}x{size}")
            } else {
                size.to_string()
            };
            for kind in ["actions", "devices", "status"] {
                for dir in [base.join(&by_size).join(kind), base.join(kind).join(size)] {
                    for ext in ["svg", "png"] {
                        let p = dir.join(format!("{name}.{ext}"));
                        if p.is_file() {
                            return Some(p);
                        }
                    }
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_icons_through_desktop_files_and_themes() {
        let dir = std::env::temp_dir().join(format!("touchveil-icons-{}", std::process::id()));
        let apps = dir.join("applications");
        let icons = dir.join("icons/hicolor/48x48/apps");
        let scalable = dir.join("icons/hicolor/scalable/apps");
        for d in [&apps, &icons, &scalable] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(
            apps.join("org.example.Editor.desktop"),
            "[Desktop Entry]\nName=Editor\nIcon=example-editor\n[Desktop Action new]\nIcon=no\n",
        )
        .unwrap();
        std::fs::write(
            apps.join("browser.desktop"),
            "[Desktop Entry]\nIcon=web-browser\nStartupWMClass=Browsy\n",
        )
        .unwrap();
        std::fs::write(icons.join("example-editor.png"), b"png").unwrap();
        std::fs::write(icons.join("web-browser.png"), b"png").unwrap();
        std::fs::write(scalable.join("web-browser.svg"), b"svg").unwrap();
        std::fs::write(icons.join("foot.png"), b"png").unwrap();

        let dirs = vec![dir.clone()];
        assert_eq!(
            desktop_icon(&dirs, "org.example.Editor").as_deref(),
            Some("example-editor")
        );
        assert_eq!(
            desktop_icon(&dirs, "browsy").as_deref(),
            Some("web-browser")
        );
        assert_eq!(desktop_icon(&dirs, "foot"), None);
        // Scalable comes first.
        assert_eq!(
            find_icon(&dirs, "web-browser"),
            Some(scalable.join("web-browser.svg"))
        );
        assert_eq!(find_icon(&dirs, "foot"), Some(icons.join("foot.png")));
        assert_eq!(find_icon(&dirs, "nothing"), None);

        // Widgets: a path, an app's icon, or one of the other kinds in either layout.
        let play = dir.join("icons/hicolor/24x24/actions");
        let lamp = dir.join("icons/breeze/devices/22");
        for d in [&play, &lamp] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(play.join("test-play.svg"), b"svg").unwrap();
        std::fs::write(lamp.join("test-lamp.svg"), b"svg").unwrap();
        let foot = icons.join("foot.png");
        for (spec, want) in [
            ("foot", Some(foot.clone())),
            (foot.to_str().unwrap(), Some(foot.clone())),
            ("test-play", Some(play.join("test-play.svg"))),
            ("test-lamp", Some(lamp.join("test-lamp.svg"))),
            ("nothing", None),
            ("", None),
            ("sub/foot.png", None),
            ("/nowhere/foot.png", None),
            ("~/touchveil-no-such-icon.png", None),
        ] {
            assert_eq!(widget_icon(&dirs, spec), want, "{spec}");
        }
        // Apps do not get such icons.
        assert_eq!(resolve(&dirs, "test-play"), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
