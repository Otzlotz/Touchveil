//! Graph widgets: samples their lines in the background and turns the recent values into
//! paths for Slint.
//!
//! Every line has its own thread that samples it every `interval_ms`. Built-in sources
//! (see `sensors`) always run, so a graph shows the last minute as soon as the overlay
//! opens; commands only run while it is open, unless the line says `always = true`.

use crate::config::{Config, Kind, Purpose};
use crate::exec;
use crate::sensors::{Probe, Source};
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Recent samples of one line.
#[derive(Default)]
pub struct History {
    /// Oldest first; `None`: no value at that time (gap).
    pub samples: VecDeque<(Instant, Option<f64>)>,
    /// Why the line has no values, after several samples without one.
    pub error: Option<String>,
}

/// One line of a graph widget.
pub struct Line {
    /// Index of the widget in the config.
    pub widget: usize,
    pub data: Arc<Mutex<History>>,
}

/// The sampling threads of all graph widgets of one config.
pub struct Graphs {
    pub lines: Vec<Line>,
    /// Counts new samples; the overlay redraws when it changed.
    version: Arc<AtomicU64>,
    open: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
}

/// Samples in a row without a value before the line reports an error.
const ERROR_AFTER: u32 = 3;

/// Longest a sleeping line waits before it looks at `open` and `stop` again.
const NAP: Duration = Duration::from_millis(200);

impl Graphs {
    /// No graphs (before the first config).
    pub fn none() -> Self {
        Self {
            lines: Vec::new(),
            version: Arc::default(),
            open: Arc::default(),
            stop: Arc::new(AtomicBool::new(true)),
        }
    }

    /// Starts sampling the graph widgets of `cfg`.
    pub fn start(cfg: &Config, open: bool) -> Self {
        let mut g = Self {
            lines: Vec::new(),
            version: Arc::default(),
            open: Arc::new(AtomicBool::new(open)),
            stop: Arc::default(),
        };
        for (i, w) in cfg.all_widgets() {
            let Kind::Graph {
                series,
                interval_ms,
                history,
                ..
            } = &w.kind
            else {
                continue;
            };
            let every = Duration::from_millis(*interval_ms);
            let keep = Duration::from_secs(*history as u64) + every * 2;
            for s in series {
                let data = Arc::new(Mutex::new(History::default()));
                let mut sampler = match (&s.source, &s.exec) {
                    (Some(src), _) => match Source::parse(src) {
                        Ok(src) => Sampler::Probe(Probe::new(src)),
                        Err(_) => continue, // the config check rejects it
                    },
                    (None, Some(cmd)) => Sampler::Exec {
                        cmd: cmd.clone(),
                        field: s.field.max(1) as usize,
                        timeout: w.timeout(Purpose::Display),
                        always: s.always,
                    },
                    (None, None) => continue,
                };
                let (d, version, open, stop) = (
                    data.clone(),
                    g.version.clone(),
                    g.open.clone(),
                    g.stop.clone(),
                );
                std::thread::spawn(move || {
                    let mut was_active = false;
                    let mut next = Instant::now();
                    let mut misses = 0;
                    while !stop.load(Ordering::Relaxed) {
                        let active = sampler.always() || open.load(Ordering::Relaxed);
                        let now = Instant::now();
                        // A command starts at once when the overlay opens.
                        if active && (now >= next || !was_active) {
                            let (value, err) = sampler.sample(now);
                            misses = if value.is_some() { 0 } else { misses + 1 };
                            let mut h = d.lock().unwrap();
                            h.samples.push_back((now, value));
                            while h
                                .samples
                                .front()
                                .is_some_and(|(t, _)| now.duration_since(*t) > keep)
                            {
                                h.samples.pop_front();
                            }
                            h.error = (misses >= ERROR_AFTER).then(|| err.unwrap_or_default());
                            drop(h);
                            version.fetch_add(1, Ordering::Relaxed);
                            next = now + every;
                        }
                        was_active = active;
                        let wait = next.saturating_duration_since(Instant::now());
                        std::thread::sleep(wait.clamp(Duration::from_millis(1), NAP));
                    }
                });
                g.lines.push(Line { widget: i, data });
            }
        }
        g
    }

    /// The overlay opened or closed: commands sample only while it is open.
    pub fn set_open(&self, open: bool) {
        self.open.store(open, Ordering::Relaxed);
    }

    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Relaxed)
    }
}

impl Drop for Graphs {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

enum Sampler {
    Probe(Probe),
    Exec {
        cmd: String,
        field: usize,
        timeout: Duration,
        always: bool,
    },
}

impl Sampler {
    fn always(&self) -> bool {
        match self {
            Sampler::Probe(_) => true,
            Sampler::Exec { always, .. } => *always,
        }
    }

    /// The value now, or why there is none.
    fn sample(&mut self, now: Instant) -> (Option<f64>, Option<String>) {
        match self {
            Sampler::Probe(p) => {
                let v = p.sample(now);
                (v, v.is_none().then(|| "cannot be read here".into()))
            }
            Sampler::Exec {
                cmd,
                field,
                timeout,
                ..
            } => match exec::output(cmd, *timeout) {
                exec::Output::Done(ok, out) => match nth_number(&out, *field) {
                    Some(v) => (Some(v), None),
                    None if !ok => (None, Some("fails".into())),
                    None => (None, Some(format!("prints no number {field}"))),
                },
                exec::Output::TimedOut => (None, Some("timed out".into())),
                exec::Output::Failed => (None, Some("could not be started".into())),
            },
        }
    }
}

/// The `n`-th number (from 1) in a command's output, e.g. 2 in "load 1.5 0.8" -> 0.8.
pub fn nth_number(out: &str, n: usize) -> Option<f64> {
    let mut rest = out;
    let mut found = 0;
    loop {
        let start = rest.find(|c: char| c.is_ascii_digit() || c == '-' || c == '.')?;
        let r = &rest[start..];
        let end = r
            .char_indices()
            .skip(1)
            .find(|&(_, c)| !(c.is_ascii_digit() || c == '.'))
            .map_or(r.len(), |(i, _)| i);
        rest = &r[end..];
        // A lone "-" or "." is no number.
        let Some(v) = r[..end].parse::<f64>().ok().filter(|v| v.is_finite()) else {
            continue;
        };
        found += 1;
        if found == n {
            return Some(v);
        }
    }
}

/// Scale of a graph: `min` to `max`, or to a round number above the largest value.
pub fn scale_top(
    min: f64,
    max: Option<f64>,
    percent: bool,
    values: impl Iterator<Item = f64>,
) -> f64 {
    if let Some(m) = max {
        return m;
    }
    if percent {
        return 100.0f64.max(min + 1.0);
    }
    let top = values.fold(f64::NAN, f64::max);
    if !top.is_finite() || top <= min {
        return min + 1.0;
    }
    nice(top - min) + min
}

/// The next of 1, 2, 2.5, 5 times a power of ten at or above `v` (> 0).
fn nice(v: f64) -> f64 {
    let p = 10f64.powf(v.log10().floor());
    [1.0, 2.0, 2.5, 5.0, 10.0]
        .iter()
        .map(|f| f * p)
        .find(|&x| x >= v * 1.0001)
        .unwrap_or(10.0 * p)
}

/// SVG path commands of a line and of the area below it, in a plot of `w` x `h` pixels.
/// `points`: age in seconds (0 = newest, at the right edge) and value, oldest first;
/// gaps split the line. Values are clamped to the scale.
pub fn paths(
    points: &[(f64, Option<f64>)],
    history: f64,
    lo: f64,
    hi: f64,
    w: f32,
    h: f32,
) -> (String, String) {
    let (mut line, mut fill) = (String::new(), String::new());
    let mut run: Vec<(f32, f32)> = Vec::new();
    let span = (hi - lo).max(1e-9);
    let mut flush = |run: &mut Vec<(f32, f32)>| {
        if run.is_empty() {
            return;
        }
        for (k, (x, y)) in run.iter().enumerate() {
            let _ = write!(line, "{}{x:.1} {y:.1} ", if k == 0 { "M " } else { "L " });
        }
        // A single point still shows, as a short dash.
        if run.len() == 1 {
            let (x, y) = run[0];
            let _ = write!(line, "L {:.1} {y:.1} ", (x + 2.0).min(w));
        }
        let (x0, _) = run[0];
        let (x1, _) = run[run.len() - 1];
        let _ = write!(fill, "M {x0:.1} {h:.1} ");
        for (x, y) in run.iter() {
            let _ = write!(fill, "L {x:.1} {y:.1} ");
        }
        let _ = write!(fill, "L {x1:.1} {h:.1} Z ");
        run.clear();
    };
    for &(age, v) in points {
        if age > history {
            continue;
        }
        match v {
            Some(v) => {
                let x = w * (1.0 - (age / history) as f32);
                let f = ((v - lo) / span).clamp(0.0, 1.0) as f32;
                run.push((x, h * (1.0 - f)));
            }
            None => flush(&mut run),
        }
    }
    flush(&mut run);
    (line.trim_end().to_string(), fill.trim_end().to_string())
}

/// A value for the header: no decimals from 10 on, one below.
pub fn format_value(v: Option<f64>, unit: &str) -> String {
    let Some(v) = v else {
        return "–".into();
    };
    let sep = if unit.is_empty() || unit == "%" {
        ""
    } else {
        " "
    };
    if v.abs() >= 10.0 {
        format!("{v:.0}{sep}{unit}")
    } else {
        format!("{v:.1}{sep}{unit}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_from_command_output() {
        assert_eq!(nth_number("42\n", 1), Some(42.0));
        assert_eq!(nth_number("GPU 37 %, 61.5 C", 2), Some(61.5));
        assert_eq!(nth_number("load: 0.52 0.48 0.40", 3), Some(0.40));
        assert_eq!(nth_number("temp -3.5", 1), Some(-3.5));
        assert_eq!(nth_number("a - b 7", 1), Some(7.0));
        assert_eq!(nth_number("1 2", 3), None);
        assert_eq!(nth_number("nothing", 1), None);
    }

    #[test]
    fn scales() {
        assert_eq!(scale_top(0.0, Some(80.0), true, [5.0].into_iter()), 80.0);
        assert_eq!(scale_top(0.0, None, true, [5.0].into_iter()), 100.0);
        assert_eq!(scale_top(0.0, None, false, [3.2, 1.0].into_iter()), 5.0);
        assert_eq!(scale_top(0.0, None, false, [21.0].into_iter()), 25.0);
        assert_eq!(scale_top(0.0, None, false, [100.0].into_iter()), 200.0);
        assert_eq!(scale_top(20.0, None, false, [60.0].into_iter()), 70.0);
        assert_eq!(scale_top(0.0, None, false, std::iter::empty()), 1.0);
    }

    #[test]
    fn paths_put_the_newest_value_at_the_right() {
        let pts = [(60.0, Some(0.0)), (30.0, Some(50.0)), (0.0, Some(100.0))];
        let (line, fill) = paths(&pts, 60.0, 0.0, 100.0, 200.0, 100.0);
        assert_eq!(line, "M 0.0 100.0 L 100.0 50.0 L 200.0 0.0");
        assert_eq!(
            fill,
            "M 0.0 100.0 L 0.0 100.0 L 100.0 50.0 L 200.0 0.0 L 200.0 100.0 Z"
        );
    }

    #[test]
    fn gaps_split_and_old_values_drop_out() {
        let pts = [
            (90.0, Some(10.0)), // older than the history
            (40.0, Some(10.0)),
            (20.0, None),
            (10.0, Some(200.0)), // clamped to the top
            (0.0, Some(-5.0)),   // clamped to the bottom
        ];
        let (line, _) = paths(&pts, 60.0, 0.0, 100.0, 60.0, 10.0);
        assert_eq!(line, "M 20.0 9.0 L 22.0 9.0 M 50.0 0.0 L 60.0 10.0");
        assert_eq!(
            paths(&[], 60.0, 0.0, 1.0, 10.0, 10.0),
            (String::new(), String::new())
        );
    }

    #[test]
    fn values_for_the_header() {
        assert_eq!(format_value(Some(42.4), "%"), "42%");
        assert_eq!(format_value(Some(3.24), "MB/s"), "3.2 MB/s");
        assert_eq!(format_value(Some(61.0), "°C"), "61 °C");
        assert_eq!(format_value(None, "%"), "–");
    }
}
