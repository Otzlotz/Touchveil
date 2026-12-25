//! Why the touchscreen does not work, for the tray's notifications. The daemon knows it too,
//! but it only writes to the journal, or does not run at all.
//!
//! Which touchscreens there are is read from sysfs, because their device files cannot be
//! opened without the permissions that may be missing.

use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::Path;
use touchveil_common::{MIRROR_DEVICE_PREFIX, TOUCHSCREEN_DEVICE_NAME};

/// `INPUT_PROP_DIRECT`: touched directly, not a touchpad.
const PROP_DIRECT: u32 = 1;
/// `ABS_MT_POSITION_X`: multitouch.
const ABS_MT_X: u32 = 0x35;

const NO_PERMISSION: &str = "Run ./install.sh again. If that does not help, your system does \
     not hand out devices through logind (uaccess): give your user access to that file yourself.";

/// The reason, if one can be found.
pub fn problem() -> Option<String> {
    problem_in(Path::new("/sys/class/input"), Path::new("/dev"))
}

fn problem_in(sys: &Path, dev: &Path) -> Option<String> {
    let mut first_denied = None;
    let mut usable = false;
    for entry in fs::read_dir(sys).ok()?.flatten() {
        let node = entry.file_name();
        if !node.to_string_lossy().starts_with("event") {
            continue;
        }
        let read = |file: &str| {
            fs::read_to_string(entry.path().join("device").join(file)).unwrap_or_default()
        };
        let name = read("name").trim().to_string();
        if name == TOUCHSCREEN_DEVICE_NAME
            || name.starts_with(MIRROR_DEVICE_PREFIX)
            || !has_bit(&read("properties"), PROP_DIRECT)
            || !has_bit(&read("capabilities/abs"), ABS_MT_X)
        {
            continue;
        }
        let path = dev.join("input").join(&node);
        if denied(File::open(&path)) {
            first_denied.get_or_insert((name, path));
        } else {
            usable = true;
        }
    }
    if !usable {
        let Some((name, path)) = first_denied else {
            return Some("No multitouch touchscreen is connected.".into());
        };
        return Some(format!(
            "No permission to read the touchscreen {name} ({}). {NO_PERMISSION}",
            path.display()
        ));
    }
    let uinput = dev.join("uinput");
    denied(File::options().write(true).open(&uinput)).then(|| {
        format!(
            "No permission to write {}. {NO_PERMISSION}",
            uinput.display()
        )
    })
}

fn denied(opened: std::io::Result<File>) -> bool {
    opened.is_err_and(|e| e.kind() == ErrorKind::PermissionDenied)
}

/// A bit of a bitmap in sysfs: hexadecimal words of the kernel's `long`, highest first.
fn has_bit(bitmap: &str, bit: u32) -> bool {
    let word = bitmap
        .split_whitespace()
        .rev()
        .nth((bit / usize::BITS) as usize)
        .and_then(|w| u64::from_str_radix(w, 16).ok());
    word.is_some_and(|w| w >> (bit % usize::BITS) & 1 == 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn bits_of_sysfs() {
        assert!(has_bit("2\n", PROP_DIRECT));
        assert!(!has_bit("5\n", PROP_DIRECT));
        assert!(!has_bit("", PROP_DIRECT));
        assert!(has_bit("260800000000000\n", ABS_MT_X));
        assert!(!has_bit("3\n", ABS_MT_X));
        assert!(has_bit("1 0\n", 64));
        assert!(!has_bit("1 0\n", 0));
    }

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn names_the_reason() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("touchveil-input-{}", std::process::id()));
        let (sys, dev) = (root.join("sys"), root.join("dev"));
        fs::create_dir_all(dev.join("input")).unwrap();
        fs::create_dir_all(&sys).unwrap();
        let add = |node: &str, name: &str, prop: &str| {
            let d = sys.join(node).join("device");
            fs::create_dir_all(d.join("capabilities")).unwrap();
            fs::write(d.join("name"), name).unwrap();
            fs::write(d.join("properties"), prop).unwrap();
            fs::write(d.join("capabilities/abs"), "260800000000000\n").unwrap();
            fs::write(dev.join("input").join(node), "").unwrap();
        };
        let mode = |file: &str, mode| {
            fs::set_permissions(dev.join(file), PermissionsExt::from_mode(mode)).unwrap();
        };
        let problem = || problem_in(&sys, &dev);
        fs::write(dev.join("uinput"), "").unwrap();

        // A touchpad and the daemon's own device do not count.
        add("event1", "Touchpad\n", "5\n");
        add("event2", "Touchveil virtual touchscreen\n", "2\n");
        assert!(problem().unwrap().contains("No multitouch touchscreen"));
        add("event3", "ILITEK\n", "2\n");
        assert_eq!(problem(), None);
        // Root may open everything.
        if unsafe { libc::geteuid() } != 0 {
            mode("uinput", 0o000);
            assert!(problem().unwrap().contains("uinput"));
            mode("input/event3", 0o000);
            assert!(problem().unwrap().contains("touchscreen ILITEK"));
        }
        fs::remove_dir_all(&root).unwrap();
    }
}
