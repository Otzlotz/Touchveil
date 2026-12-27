//! The overlay's log, for "Show log" in the tray: started from the app menu, its messages
//! would otherwise go nowhere.
//!
//! Everything written to stderr also goes to `~/.local/state/touchveil/overlay.log`, with
//! the time in front; `overlay.old.log` is the run before (what a crash left behind, once
//! the overlay was started again). A process of its own writes the file: it still gets the
//! last lines when the overlay crashes, also those of C libraries and of panics.

use crate::exec::{self, Output};
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// This process is the one that writes the log, which is its stdout.
pub const WRITE_LOG: &str = "--write-log";
/// Only from `restart`: stderr already goes to the log.
pub const LOGGING: &str = "--logging";

const CURRENT: &str = "overlay.log";
const PREVIOUS: &str = "overlay.old.log";
/// What the tray opens. Ends in .txt so that every text editor takes it.
const SHOWN: &str = "touchveil-log.txt";

/// A log that grows beyond this keeps its newer half.
const MAX: u64 = 1024 * 1024;
/// A line longer than this is split.
const MAX_LINE: u64 = 64 * 1024;

const SERVICE_LINES: u32 = 300;
/// For `journalctl`.
const ANSWER: Duration = Duration::from_secs(5);

/// `$XDG_STATE_HOME/touchveil` or `~/.local/state/touchveil`.
fn dir() -> Option<PathBuf> {
    let absolute = |k| {
        std::env::var_os(k)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let base =
        absolute("XDG_STATE_HOME").or_else(|| Some(absolute("HOME")?.join(".local/state")))?;
    Some(base.join("touchveil"))
}

/// From here on stderr also goes to a new log. Only with the instance lock held: the log
/// of an overlay that already runs must stay in place. Without a log the overlay works
/// all the same.
pub fn start(config: Option<&Path>) {
    let Some(dir) = dir() else {
        return eprintln!("Log: neither XDG_STATE_HOME nor HOME is set.");
    };
    if let Err(e) = start_in(&dir, config) {
        eprintln!("Log in {}: {e}", dir.display());
    }
}

fn start_in(dir: &Path, config: Option<&Path>) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    let path = dir.join(CURRENT);
    match fs::rename(&path, dir.join(PREVIOUS)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let mut file = open_log(&path)?;
    let config = config.map_or("none".into(), |p| p.display().to_string());
    writeln!(
        file,
        "{} Touchveil {}, config: {config}",
        now(),
        env!("CARGO_PKG_VERSION")
    )?;
    let mut writer = Command::new("/proc/self/exe")
        .arg(WRITE_LOG)
        .current_dir("/")
        .stdin(Stdio::piped())
        .stdout(file)
        .spawn()?;
    let pipe = writer.stdin.take().expect("stdin is piped");
    // SAFETY: both descriptors are open; only what 2 refers to changes.
    if unsafe { libc::dup2(pipe.as_raw_fd(), libc::STDERR_FILENO) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Only for the user: the log names their commands and files.
fn open_log(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)
}

/// The writing process: passes its input on to stderr and to the log, until the overlay and
/// every program it started have closed it.
pub fn write() -> io::Result<()> {
    // It ends with its input. Ending earlier would lose the overlay's last lines, and break
    // the stderr of the programs that go on without the overlay.
    // SAFETY: ignoring signals and naming the process touch no memory of ours.
    unsafe {
        for signal in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::signal(signal, libc::SIG_IGN);
        }
        libc::prctl(libc::PR_SET_NAME, c"touchveil-log".as_ptr());
    }
    let mut file = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    let mut input = BufReader::new(io::stdin().lock());
    let mut line = Vec::new();
    loop {
        line.clear();
        if input.by_ref().take(MAX_LINE).read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        // A full disk or a closed terminal must not stop the other of the two.
        let _ = append(&mut file, &line, MAX);
        let _ = io::stderr().write_all(&line);
    }
}

fn append(file: &mut File, line: &[u8], max: u64) -> io::Result<()> {
    let mut out = format!("{} ", now()).into_bytes();
    out.extend_from_slice(line);
    if !line.ends_with(b"\n") {
        out.push(b'\n');
    }
    let len = file.metadata()?.len();
    if len + out.len() as u64 > max {
        file.seek(SeekFrom::Start(len.saturating_sub(max / 2)))?;
        let mut kept = Vec::new();
        file.read_to_end(&mut kept)?;
        // From the start of a line.
        let start = kept.iter().position(|&b| b == b'\n').map_or(0, |i| i + 1);
        file.set_len(0)?;
        file.write_all(b"(older lines removed)\n")?;
        file.write_all(&kept[start..])?;
    }
    file.write_all(&out)
}

/// Local time, e.g. `2026-12-27 14:03:11`.
fn now() -> String {
    // SAFETY: a zeroed tm is valid, and both pointers are valid for the calls.
    let t = unsafe {
        let mut t: libc::tm = std::mem::zeroed();
        let secs = libc::time(std::ptr::null_mut());
        libc::localtime_r(&secs, &mut t);
        t
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.tm_year + 1900,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
        t.tm_sec
    )
}

/// Puts the overlay's and the service's log into one file and returns its path. Blocks; not
/// for the event loop.
pub fn collect() -> Result<PathBuf, String> {
    let dir = dir().ok_or("There is no log: neither XDG_STATE_HOME nor HOME is set.")?;
    let service = match exec::output(
        &format!(
            "journalctl --user -u touchveil-daemon -n {SERVICE_LINES} --no-pager -o short-iso 2>&1"
        ),
        ANSWER,
    ) {
        Output::Done(_, text) => text,
        Output::TimedOut => "journalctl did not answer.".into(),
        Output::Failed => "journalctl could not be started.".into(),
    };
    let path = dir.join(SHOWN);
    write_shown(&dir, &path, &service)
        .map_err(|e| format!("The log could not be written to {}: {e}", path.display()))?;
    Ok(path)
}

fn write_shown(dir: &Path, path: &Path, service: &str) -> io::Result<()> {
    let read = |name| match fs::read(dir.join(name)) {
        Ok(text) => String::from_utf8_lossy(&text).into_owned(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => e.to_string(),
    };
    let mut out = format!("Touchveil's log, as of {}\n", now());
    for (title, text) in [
        ("Overlay, since its last start", read(CURRENT)),
        ("Service (touchveil-daemon), last lines", service.into()),
        ("Overlay, the run before", read(PREVIOUS)),
    ] {
        let text = match text.trim_end() {
            "" => "(nothing)",
            text => text,
        };
        let _ = write!(out, "\n===== {title} =====\n\n{text}\n");
    }
    fs::create_dir_all(dir)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(out.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("touchveil-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_long_log_keeps_its_newer_lines() {
        let dir = temp("log-size");
        let path = dir.join(CURRENT);
        let mut file = open_log(&path).unwrap();
        for i in 0..200 {
            append(&mut file, format!("line {i}\n").as_bytes(), 2000).unwrap();
        }
        // The end of the input may come without a line break.
        append(&mut file, b"end", 2000).unwrap();
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.len() <= 2000 + 100, "{}", text.len());
        assert!(text.starts_with("(older lines removed)\n"), "{text}");
        assert!(text.ends_with("end\n"), "{text}");
        assert!(text.contains(" line 199\n") && !text.contains(" line 0\n"));
        // Only whole lines, one marker.
        assert!(text.lines().skip(1).all(|l| l.starts_with("20")), "{text}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn shows_both_runs_and_the_service() {
        let dir = temp("log-shown");
        let path = dir.join(SHOWN);
        fs::write(dir.join(CURRENT), "this run\n").unwrap();
        write_shown(&dir, &path, "service lines").unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let at = |s: &str| text.find(s).unwrap_or_else(|| panic!("{s}: {text}"));
        assert!(at("this run") < at("service lines"));
        assert!(at("service lines") < at("(nothing)"));
        let _ = fs::remove_dir_all(dir);
    }
}
