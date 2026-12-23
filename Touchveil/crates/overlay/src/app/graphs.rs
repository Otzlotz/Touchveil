//! Graph widgets in the panel: lines from the sampling threads (`crate::graphs`) as
//! Slint paths, the newest values in the header.

use super::view::color;
use super::Overlay;
use crate::config::{Color, Kind};
use crate::graphs::{format_value, paths, scale_top, Graphs};
use crate::layout::Rect;
use crate::sensors::Source;
use layer_shika::slint::{ModelRc, VecModel};
use layer_shika::slint_interpreter::{Struct, Value};
use std::time::Instant;

/// Colors of the lines after the first (which takes the widget's accent).
const PALETTE: [[u8; 4]; 5] = [
    [0xff, 0x9f, 0x43, 0xff],
    [0x2e, 0xcc, 0x71, 0xff],
    [0xe0, 0x56, 0xfd, 0xff],
    [0xfe, 0xca, 0x57, 0xff],
    [0x48, 0xdb, 0xfb, 0xff],
];

/// Inner padding of a graph tile.
const PAD: f32 = 14.0;

impl Overlay {
    /// A new config: restart sampling only if a graph changed, so that the history
    /// survives other edits.
    pub(super) fn graphs_config(&mut self) {
        let key: Vec<_> = self
            .cfg
            .all_widgets()
            .filter(|(_, w)| matches!(w.kind, Kind::Graph { .. }))
            .map(|(i, w)| (i, w.kind.clone(), w.timeout_ms))
            .collect();
        if key != self.graph_key {
            self.graphs = Graphs::start(&self.cfg, self.open);
            for id in self.graph_errors.drain(..).flatten().map(|(id, _)| id) {
                self.warnings.clear(&id);
            }
            self.graph_errors = vec![None; self.graphs.lines.len()];
            self.graph_key = key;
            self.graph_seen = u64::MAX;
        }
    }

    /// Clock tick while open: redraw graphs with new samples, report lines that fail.
    pub(super) fn graphs_tick(&mut self) {
        let v = self.graphs.version();
        if v == self.graph_seen {
            return;
        }
        self.graph_seen = v;
        let mut widgets: Vec<usize> = self.graphs.lines.iter().map(|l| l.widget).collect();
        widgets.dedup();
        for i in widgets {
            self.sync(i);
        }
        for k in 0..self.graphs.lines.len() {
            let l = &self.graphs.lines[k];
            let err = l.data.lock().unwrap().error.clone();
            let w = &self.widget(l.widget);
            let id = format!("graph-{}-{k}", l.widget);
            let had = self.graph_errors[k].as_ref().map(|(_, e)| e.clone());
            if err == had {
                continue;
            }
            match &err {
                Some(e) => {
                    let name = if w.label.is_empty() {
                        format!("Graph {}", l.widget % crate::config::OVERLAY_WIDGETS + 1)
                    } else {
                        format!("\"{}\"", w.label)
                    };
                    let what =
                        series_name(&self.widget(l.widget).kind, k_in_widget(&self.graphs, k));
                    self.warn(&id, &format!("{name}: {what} {e}"));
                }
                None => self.unwarn(&id),
            }
            self.graph_errors[k] = err.map(|e| (id, e));
        }
    }

    /// Area of the lines inside a graph tile of size `w` x `h` (relative to the tile).
    fn graph_plot(&self, w: f32, h: f32) -> Rect {
        let head = self.cfg.theme.font_size * 1.15;
        let top = PAD + head + 6.0;
        Rect {
            x: PAD,
            y: top,
            w: (w - 2.0 * PAD).max(1.0),
            h: (h - top - PAD).max(1.0),
        }
    }

    /// Lines of graph widget `i` for Slint, and the area they are drawn in.
    pub(super) fn graph_lines(&self, i: usize, tile: Rect) -> (Value, Rect) {
        let Kind::Graph {
            series,
            history,
            min,
            max,
            unit,
            ..
        } = &self.widget(i).kind
        else {
            return (empty_lines(), Rect::default());
        };
        let plot = self.graph_plot(tile.w, tile.h);
        let now = Instant::now();
        let sources: Vec<Option<Source>> = series
            .iter()
            .map(|s| s.source.as_deref().and_then(|s| Source::parse(s).ok()))
            .collect();
        let percent = sources
            .iter()
            .all(|s| s.as_ref().is_some_and(Source::is_percent));
        // Points of each line: age in seconds and value.
        let points: Vec<Vec<(f64, Option<f64>)>> = self
            .graphs
            .lines
            .iter()
            .filter(|l| l.widget == i)
            .map(|l| {
                let h = l.data.lock().unwrap();
                h.samples
                    .iter()
                    .map(|(t, v)| (now.saturating_duration_since(*t).as_secs_f64(), *v))
                    .collect()
            })
            .collect();
        let hist = *history as f64;
        // The newest sample is at the right edge: ages count from it.
        let newest = points
            .iter()
            .filter_map(|p| p.last().map(|(a, _)| *a))
            .fold(f64::INFINITY, f64::min);
        let newest = if newest.is_finite() { newest } else { 0.0 };
        let visible = points.iter().flatten().filter(|(a, _)| *a - newest <= hist);
        let top = scale_top(*min, *max, percent, visible.filter_map(|(_, v)| *v));
        let accent = self.widget(i).accent.unwrap_or(self.cfg.theme.accent);
        let rows: Vec<Value> = series
            .iter()
            .zip(&points)
            .enumerate()
            .map(|(k, (s, pts))| {
                let shifted: Vec<_> = pts.iter().map(|(a, v)| (a - newest, *v)).collect();
                let (line, fill) = paths(&shifted, hist, *min, top, plot.w, plot.h);
                let c = s.color.unwrap_or(if k == 0 {
                    accent
                } else {
                    Color(PALETTE[(k - 1) % PALETTE.len()])
                });
                let unit = if unit.is_empty() {
                    sources[k].as_ref().map_or("", Source::unit)
                } else {
                    unit.as_str()
                };
                let last = pts.last().and_then(|(_, v)| *v);
                Value::Struct(Struct::from_iter([
                    ("line".to_string(), Value::String(line.into())),
                    ("fill".into(), Value::String(fill.into())),
                    ("color".into(), color(c)),
                    ("label".into(), Value::String(s.label.as_str().into())),
                    (
                        "value".into(),
                        Value::String(format_value(last, unit).into()),
                    ),
                ]))
            })
            .collect();
        (Value::Model(ModelRc::new(VecModel::from(rows))), plot)
    }
}

pub(super) fn empty_lines() -> Value {
    Value::Model(ModelRc::new(VecModel::<Value>::default()))
}

/// Position of line `k` (of all graphs) within its widget.
fn k_in_widget(g: &Graphs, k: usize) -> usize {
    let w = g.lines[k].widget;
    g.lines[..k].iter().filter(|l| l.widget == w).count()
}

/// How a line is called in a warning.
fn series_name(kind: &Kind, j: usize) -> String {
    let Kind::Graph { series, .. } = kind else {
        return String::new();
    };
    let Some(s) = series.get(j) else {
        return String::new();
    };
    match (&s.source, &s.exec, s.label.is_empty()) {
        (_, _, false) => format!("line \"{}\"", s.label),
        (Some(src), _, true) => format!("source \"{src}\""),
        (_, Some(c), true) => format!("command \"{c}\""),
        _ => format!("line {}", j + 1),
    }
}
