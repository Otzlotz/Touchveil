//! The layout editor's sheet over the grid: "Add widget" (the types and ready-made
//! templates) and a widget's properties (a form made from `widget_form`). Text fields
//! take the real keyboard while one is tapped, like the scratchpad's text boxes. One
//! finger scrolls the sheet; a tap uses what is under it.

use super::view::{color, num};
use super::{Msg, Overlay};
use crate::config::Color;
use crate::layout::Rect;
use crate::scratchpad::edit::{Action, Editor as TextEditor};
use crate::widget_form::{self as form, Field, FieldKind, FieldRef};
use layer_shika::slint::{ModelRc, VecModel};
use layer_shika::slint_interpreter::{Struct, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use toml::Table;

/// A finger that moves less than this is a tap.
const TAP: f32 = 12.0;
/// How long ▶ Test waits for a command.
const TEST_TIMEOUT: Duration = Duration::from_secs(5);
/// Number of the last ▶ Test, so that an old answer is not shown.
static TESTS: AtomicU64 = AtomicU64::new(0);

/// Slint's codes of keys that do nothing in a one-line field.
const UP: char = '\u{F700}';
const DOWN: char = '\u{F701}';

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum SheetKind {
    /// Pick a type or template; `cell`: where the new widget goes.
    Add { cell: Option<(u32, u32)> },
    /// Properties of widget `i`.
    Form { i: usize },
}

/// What a tap on an element of the sheet does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Act {
    Close,
    /// A new widget of `form::TYPES[k]`.
    Type(usize),
    /// A new widget from `form::TEMPLATES[k]`.
    Template(usize),
    /// Type into a text field.
    Focus(FieldRef),
    Toggle(FieldRef),
    /// − / + of a number.
    Step(FieldRef, i64),
    /// Back to unset (automatic, default).
    Unset(FieldRef),
    /// A yes/no/unset field: 0 unset, 1 yes, 2 no.
    Tri(FieldRef, u8),
    /// A color of the palette (`None`: unset).
    Color(FieldRef, Option<usize>),
    /// A suggested value of a text field.
    Suggest(FieldRef, usize),
    ItemAdd,
    ItemRemove(usize),
    ItemUp(usize),
    Test,
    TextEditor,
}

struct Focus {
    r: FieldRef,
    ed: TextEditor,
}

struct SheetTouch {
    start: (f32, f32),
    scroll: f32,
    moved: bool,
    pressed: Option<Act>,
}

pub(super) struct Sheet {
    pub(super) kind: SheetKind,
    scroll: f32,
    focus: Option<Focus>,
    /// What ▶ Test printed, or a note (no room for a new widget).
    note: Option<String>,
    test: u64,
    touch: Option<SheetTouch>,
}

impl Sheet {
    fn new(kind: SheetKind) -> Self {
        Self {
            kind,
            scroll: 0.0,
            focus: None,
            note: None,
            test: 0,
            touch: None,
        }
    }
}

/// Offered once a widget has an icon.
const ICON_COLOR: Field = Field {
    key: "icon_color",
    label: "Icon color",
    kind: FieldKind::Color,
    required: false,
    suggest: &[],
    hint: "",
};

/// Element kinds, as overlay.slint draws them.
mod k {
    pub const HEADING: i32 = 0;
    pub const LABEL: i32 = 1;
    pub const HINT: i32 = 2;
    pub const TEXT: i32 = 3;
    pub const COMMAND: i32 = 4;
    pub const BUTTON: i32 = 5;
    pub const SWITCH: i32 = 6;
    pub const CHIP: i32 = 7;
    pub const SWATCH: i32 = 8;
    pub const VALUE: i32 = 9;
    pub const ERROR: i32 = 10;
    pub const TILE: i32 = 11;
    pub const FRAME: i32 = 12;
    /// Something to know that is no error.
    pub const NOTE: i32 = 13;
}

#[derive(Clone, Debug)]
struct Elem {
    r: Rect,
    kind: i32,
    text: String,
    sub: String,
    on: bool,
    enabled: bool,
    color: Option<Color>,
    act: Option<Act>,
}

fn elem(r: Rect, kind: i32, text: impl Into<String>) -> Elem {
    Elem {
        r,
        kind,
        text: text.into(),
        sub: String::new(),
        on: false,
        enabled: true,
        color: None,
        act: None,
    }
}

impl Elem {
    fn act(mut self, a: Act) -> Self {
        self.act = Some(a);
        self
    }
    fn on(mut self, on: bool) -> Self {
        self.on = on;
        self
    }
    fn enabled(mut self, e: bool) -> Self {
        self.enabled = e;
        self
    }
    fn sub(mut self, s: impl Into<String>) -> Self {
        self.sub = s.into();
        self
    }
}

/// The sheet's elements: fixed ones (header, footer; panel coordinates) and the scrolled
/// content (relative to `content`, not yet scrolled), and how tall the content is.
struct Built {
    fixed: Vec<Elem>,
    scrolled: Vec<Elem>,
    content: Rect,
    height: f32,
}

/// Lays out elements top down, wrapping chips.
struct Flow {
    y: f32,
    w: f32,
    gap: f32,
    out: Vec<Elem>,
}

impl Flow {
    fn row(&mut self, h: f32) -> f32 {
        let y = self.y;
        self.y += h + self.gap;
        y
    }

    /// Chips (or swatches) of the given widths from `x0`, wrapping; returns their rects.
    fn wrap(&mut self, x0: f32, widths: &[f32], h: f32) -> Vec<Rect> {
        let mut out = Vec::new();
        let (mut x, mut y) = (x0, self.y);
        for &w in widths {
            let w = w.min(self.w - x0);
            if x > x0 && x + w > self.w {
                x = x0;
                y += h + self.gap * 0.75;
            }
            out.push(Rect { x, y, w, h });
            x += w + self.gap * 0.75;
        }
        if !widths.is_empty() {
            self.y = y + h + self.gap;
        }
        out
    }
}

impl Overlay {
    fn fs(&self) -> f32 {
        self.cfg.theme.font_size
    }

    fn row_h(&self) -> f32 {
        (self.fs() * 2.0).max(44.0)
    }

    /// The sheet covers the grid (panel coordinates).
    pub(super) fn sheet_rect(&self) -> Rect {
        self.layout.area
    }

    fn sheet(&self) -> Option<&Sheet> {
        self.edit.as_ref()?.sheet.as_ref()
    }

    fn sheet_mut(&mut self) -> Option<&mut Sheet> {
        self.edit.as_mut()?.sheet.as_mut()
    }

    /// Colors to pick: the theme's accent, the scratchpad's colors and a few more.
    fn palette(&self, f: &Field) -> Vec<Color> {
        let mut out = vec![self.cfg.theme.accent];
        // An icon mostly gets the color of the labels.
        if f.key == ICON_COLOR.key {
            out.insert(0, self.cfg.theme.text);
        }
        for c in self
            .cfg
            .scratchpad
            .colors
            .iter()
            .copied()
            .chain(["#e5534b", "#ff9f43", "#06d6a0"].map(|s| Color::parse(s).unwrap()))
        {
            if !out.iter().any(|o| o.0[..3] == c.0[..3]) {
                out.push(c);
            }
        }
        out.truncate(10);
        out
    }

    // ---------- Opening and closing ----------

    pub(super) fn sheet_open_add(&mut self, cell: Option<(u32, u32)>) {
        self.sheet_commit();
        if let Some(ev) = &mut self.edit {
            ev.sheet = Some(Sheet::new(SheetKind::Add { cell }));
        }
        self.edit_render();
    }

    pub(super) fn sheet_open_form(&mut self, i: usize) {
        self.sheet_commit();
        if let Some(ev) = &mut self.edit {
            ev.sheet = Some(Sheet::new(SheetKind::Form { i }));
        }
        self.edit_render();
    }

    pub(super) fn sheet_close(&mut self) {
        self.sheet_commit();
        if let Some(ev) = &mut self.edit {
            ev.sheet = None;
        }
        self.edit_render();
    }

    /// After undo: a form of a widget that is gone closes.
    pub(super) fn sheet_check(&mut self) {
        let gone = self.edit.as_ref().is_some_and(|ev| match ev.sheet {
            Some(Sheet {
                kind: SheetKind::Form { i },
                ..
            }) => ev.ed().state().places.get(i).is_none_or(Option::is_none),
            _ => false,
        });
        if gone {
            if let Some(ev) = &mut self.edit {
                ev.sheet = None;
            }
        }
    }

    /// A text field is being typed into.
    pub(super) fn sheet_typing(&self) -> bool {
        self.sheet().is_some_and(|s| s.focus.is_some())
    }

    /// Ends typing without keeping the text.
    pub(super) fn sheet_drop_focus(&mut self) {
        let had = self.sheet_mut().is_some_and(|s| s.focus.take().is_some());
        if had {
            self.pad_keyboard(false);
        }
    }

    /// Ends typing: the text goes into the widget.
    pub(super) fn sheet_commit(&mut self) {
        let Some(f) = self.sheet_mut().and_then(|s| s.focus.take()) else {
            return;
        };
        self.pad_keyboard(false);
        self.sheet_edit(|t| form::set_text(t, &f.r, &f.ed.text));
    }

    /// Changes the table of the widget in the form; one undo step.
    fn sheet_edit(&mut self, f: impl FnOnce(&mut Table)) {
        let Some(ev) = &mut self.edit else {
            return;
        };
        let Some(Sheet {
            kind: SheetKind::Form { i },
            ..
        }) = ev.sheet
        else {
            return;
        };
        let Some(mut t) = ev.table(i) else {
            return;
        };
        f(&mut t);
        if ev.ed_mut().set_data(i, t) {
            self.edit_apply();
        }
    }

    // ---------- Keys ----------

    pub(super) fn sheet_key(&mut self, key: &str, ctrl: bool) {
        let Some(f) = self.sheet_mut().and_then(|s| s.focus.as_mut()) else {
            return;
        };
        let c = key.chars().next();
        match c {
            // Enter or Tab ends the field.
            Some('\r' | '\n' | '\t') if key.chars().count() == 1 => {
                self.sheet_commit();
                self.edit_render();
                return;
            }
            Some(UP | DOWN) => return,
            _ => {}
        }
        match f.ed.key(key, ctrl) {
            Action::Done => self.sheet_commit(),
            Action::None | Action::Paste => return,
            Action::Changed => {}
        }
        self.edit_render();
    }

    // ---------- Test ----------

    fn sheet_test(&mut self) {
        let Some(ev) = &self.edit else {
            return;
        };
        let Some(Sheet {
            kind: SheetKind::Form { i },
            ..
        }) = ev.sheet
        else {
            return;
        };
        let Some(cmd) = ev.table(i).as_ref().and_then(form::test_command) else {
            return;
        };
        let seq = TESTS.fetch_add(1, Ordering::Relaxed) + 1;
        if let Some(s) = self.sheet_mut() {
            s.test = seq;
            s.note = Some(format!("▶ {cmd} …"));
        }
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let text = match crate::exec::output(&cmd, TEST_TIMEOUT) {
                crate::exec::Output::Done(ok, out) => {
                    let mark = if ok { "✓" } else { "✗ (exit status not 0)" };
                    let out: String = out.lines().take(3).collect::<Vec<_>>().join("\n");
                    let out: String = out.chars().take(300).collect();
                    if out.is_empty() {
                        format!("{mark} no output")
                    } else {
                        format!("{mark} {out}")
                    }
                }
                crate::exec::Output::TimedOut => "✗ still running after 5 s".into(),
                crate::exec::Output::Failed => "✗ could not start sh".into(),
            };
            let _ = tx.send(Msg::EditTested(seq, text));
        });
        self.edit_render();
    }

    pub(super) fn sheet_tested(&mut self, seq: u64, text: String) {
        if let Some(s) = self.sheet_mut() {
            if s.test == seq {
                s.note = Some(text);
            }
        }
        self.edit_render();
    }

    // ---------- Building the sheet ----------

    /// The form's fields: label, the type's own, then icon, font size, color, confirm and timeout.
    fn form_fields(info: Option<&form::TypeInfo>) -> Vec<Field> {
        let mut out = vec![Field {
            key: "label",
            label: "Label",
            kind: FieldKind::Text,
            required: false,
            suggest: &[],
            hint: "",
        }];
        let Some(info) = info else {
            return out;
        };
        out.extend_from_slice(info.fields);
        if info.picture {
            let (min, max) = crate::config::WIDGET_FONT;
            out.push(Field {
                key: "icon",
                label: "Icon",
                kind: FieldKind::Text,
                required: false,
                suggest: &[],
                hint: "a name like firefox, or the path of a PNG or SVG",
            });
            out.push(Field {
                key: "font_size",
                label: "Font size",
                kind: FieldKind::Int {
                    min: min as i64,
                    max: max as i64,
                    step: 2,
                    seed: 22,
                },
                required: false,
                suggest: &[],
                hint: "unset: [theme] font_size",
            });
        }
        out.push(Field {
            key: "accent",
            label: "Color",
            kind: FieldKind::Color,
            required: false,
            suggest: &[],
            hint: "",
        });
        if info.confirm {
            out.push(Field {
                key: "confirm",
                label: "Ask again (second tap)",
                kind: FieldKind::Bool { default: false },
                required: false,
                suggest: &[],
                hint: "",
            });
        }
        if info.timeout {
            out.push(Field {
                key: "timeout_ms",
                label: "Timeout (ms)",
                kind: FieldKind::Int {
                    min: 100,
                    max: 600_000,
                    step: 500,
                    seed: 2000,
                },
                required: false,
                suggest: &[],
                hint: "unset: 2 s for reading, 5 s for displays and toggles",
            });
        }
        out
    }

    fn sheet_build(&self) -> Option<Built> {
        let ev = self.edit.as_ref()?;
        let sheet = ev.sheet.as_ref()?;
        let fs = self.fs();
        let row = self.row_h();
        let gap = 8.0;
        let p = 14.0;
        let r = self.sheet_rect();
        let mut fixed = Vec::new();
        let header = Rect {
            x: r.x + p,
            y: r.y + p,
            w: r.w - 2.0 * p,
            h: row,
        };
        let close_w = (fs * 4.0).max(row * 1.6);
        let title = match sheet.kind {
            SheetKind::Add { .. } => "Add widget".to_string(),
            SheetKind::Form { i } => {
                let t = ev.table(i).unwrap_or_default();
                let ty = form::info(form::type_of(&t)).map_or("Widget", |t| t.title);
                match t.get("label").and_then(|v| v.as_str()) {
                    Some(l) if !l.is_empty() && l != ty => format!("{ty} · {l}"),
                    _ => ty.to_string(),
                }
            }
        };
        fixed.push(elem(
            Rect {
                w: header.w - close_w - gap,
                ..header
            },
            k::HEADING,
            title,
        ));
        fixed.push(
            elem(
                Rect {
                    x: header.x + header.w - close_w,
                    w: close_w,
                    ..header
                },
                k::BUTTON,
                "Close",
            )
            .act(Act::Close),
        );
        let mut bottom = r.y + r.h - p;
        if let SheetKind::Form { i } = sheet.kind {
            let t = ev.table(i).unwrap_or_default();
            let y = bottom - row;
            let w = (header.w - gap) / 2.0;
            fixed.push(
                elem(
                    Rect {
                        x: header.x,
                        y,
                        w,
                        h: row,
                    },
                    k::BUTTON,
                    "▶ Test",
                )
                .act(Act::Test)
                .enabled(form::test_command(&t).is_some()),
            );
            fixed.push(
                elem(
                    Rect {
                        x: header.x + w + gap,
                        y,
                        w,
                        h: row,
                    },
                    k::BUTTON,
                    "Text editor",
                )
                .act(Act::TextEditor)
                .enabled(self.watched.path.is_some()),
            );
            bottom = y - gap;
        }
        let content = Rect {
            x: header.x,
            y: header.y + row + gap,
            w: header.w,
            h: (bottom - header.y - row - gap).max(0.0),
        };
        let mut flow = Flow {
            y: 0.0,
            w: content.w,
            gap,
            out: Vec::new(),
        };
        let small = fs * 0.7;
        // Rough width of a text, for chips and wrapping.
        let width = |s: &str, size: f32| s.chars().count() as f32 * size * 0.58 + 28.0;
        let lines = |s: &str, size: f32, w: f32| {
            let per = (w / (size * 0.55)).max(8.0) as usize;
            s.lines()
                .map(|l| l.chars().count().div_ceil(per).max(1))
                .sum::<usize>()
                .max(1) as f32
        };
        let note = |flow: &mut Flow, kind: i32, text: &str| {
            let h = lines(text, small, flow.w) * small * 1.45;
            let y = flow.row(h);
            flow.out.push(elem(
                Rect {
                    x: 0.0,
                    y,
                    w: flow.w,
                    h,
                },
                kind,
                text,
            ));
        };
        match sheet.kind {
            SheetKind::Add { .. } => {
                if let Some(n) = &sheet.note {
                    note(&mut flow, k::ERROR, n);
                }
                let cols = if content.w > fs * 22.0 { 4 } else { 3 };
                let tw = (content.w - gap * (cols as f32 - 1.0)) / cols as f32;
                let th = row * 1.5;
                for (n, t) in form::TYPES.iter().enumerate() {
                    let (c, rr) = (n % cols, n / cols);
                    flow.out.push(
                        elem(
                            Rect {
                                x: c as f32 * (tw + gap),
                                y: rr as f32 * (th + gap),
                                w: tw,
                                h: th,
                            },
                            k::TILE,
                            t.icon,
                        )
                        .sub(t.title)
                        .act(Act::Type(n)),
                    );
                }
                let rows = form::TYPES.len().div_ceil(cols) as f32;
                flow.y = rows * (th + gap) + gap;
                let y = flow.row(small * 1.6);
                flow.out.push(elem(
                    Rect {
                        x: 0.0,
                        y,
                        w: content.w,
                        h: small * 1.6,
                    },
                    k::LABEL,
                    "Ready-made",
                ));
                let widths: Vec<f32> = form::TEMPLATES
                    .iter()
                    .map(|(n, _)| width(n, fs * 0.8))
                    .collect();
                for (n, rc) in flow.wrap(0.0, &widths, row * 0.85).into_iter().enumerate() {
                    flow.out
                        .push(elem(rc, k::CHIP, form::TEMPLATES[n].0).act(Act::Template(n)));
                }
            }
            SheetKind::Form { i } => {
                let t = ev.table(i).unwrap_or_default();
                let info = form::info(form::type_of(&t));
                if let Some(e) = ev.errors.get(i).cloned().flatten() {
                    note(&mut flow, k::ERROR, &format!("⚠ {e}"));
                }
                if let Some(n) = &sheet.note {
                    note(&mut flow, k::HINT, n);
                }
                for f in Self::form_fields(info) {
                    self.push_field(
                        &mut flow,
                        &t,
                        sheet,
                        FieldRef {
                            item: None,
                            field: f,
                        },
                        0.0,
                    );
                    if f.key == "icon" {
                        self.icon_fields(&mut flow, &t, sheet, &note);
                    }
                }
                if let Some(list) = info.and_then(|i| i.list) {
                    let n = form::items(&t);
                    let y = flow.row(fs * 1.4);
                    flow.out.push(elem(
                        Rect {
                            x: 0.0,
                            y,
                            w: content.w,
                            h: fs * 1.4,
                        },
                        k::HEADING,
                        format!("{}s ({n})", list.item),
                    ));
                    for item in 0..n {
                        let frame_at = flow.out.len();
                        let top = flow.y;
                        flow.out.push(elem(Rect::default(), k::FRAME, ""));
                        flow.y += gap;
                        let y = flow.row(row * 0.85);
                        let bw = row * 0.85;
                        flow.out.push(elem(
                            Rect {
                                x: 12.0,
                                y,
                                w: content.w - 3.0 * bw,
                                h: bw,
                            },
                            k::LABEL,
                            format!("{} {}", list.item, item + 1),
                        ));
                        flow.out.push(
                            elem(
                                Rect {
                                    x: content.w - 12.0 - 2.0 * bw - gap,
                                    y,
                                    w: bw,
                                    h: bw,
                                },
                                k::BUTTON,
                                "↑",
                            )
                            .act(Act::ItemUp(item))
                            .enabled(item > 0),
                        );
                        flow.out.push(
                            elem(
                                Rect {
                                    x: content.w - 12.0 - bw,
                                    y,
                                    w: bw,
                                    h: bw,
                                },
                                k::BUTTON,
                                "✕",
                            )
                            .act(Act::ItemRemove(item))
                            .enabled(n > list.min),
                        );
                        let w0 = flow.w;
                        flow.w = w0 - 12.0;
                        for f in list.fields {
                            self.push_field(
                                &mut flow,
                                &t,
                                sheet,
                                FieldRef {
                                    item: Some(item),
                                    field: *f,
                                },
                                12.0,
                            );
                        }
                        flow.w = w0;
                        flow.out[frame_at].r = Rect {
                            x: 0.0,
                            y: top,
                            w: content.w,
                            h: flow.y - top,
                        };
                        flow.y += gap;
                    }
                    let y = flow.row(row);
                    flow.out.push(
                        elem(
                            Rect {
                                x: 0.0,
                                y,
                                w: (content.w * 0.45).max(fs * 6.0).min(content.w),
                                h: row,
                            },
                            k::BUTTON,
                            format!("+ {}", list.item),
                        )
                        .act(Act::ItemAdd)
                        .enabled(n < list.max),
                    );
                }
            }
        }
        let height = flow.y;
        Some(Built {
            fixed,
            scrolled: flow.out,
            content,
            height,
        })
    }

    /// Below a set icon: a note if it is hard to see on its tile (nothing is enforced),
    /// and its color.
    fn icon_fields(
        &self,
        flow: &mut Flow,
        t: &Table,
        sheet: &Sheet,
        note: &dyn Fn(&mut Flow, i32, &str),
    ) {
        let Some(icon) = t.get("icon").and_then(|v| v.as_str()) else {
            return;
        };
        let tint = t
            .get(ICON_COLOR.key)
            .and_then(|v| v.as_str())
            .and_then(|s| Color::parse(s).ok());
        if let Some(c) = self.low_contrast(icon, tint) {
            let text = format!(
                "Low contrast ({c:.1} : 1): the icon is hard to see on this tile. \
                 Another icon color helps."
            );
            note(flow, k::NOTE, &text);
        }
        let r = FieldRef {
            item: None,
            field: ICON_COLOR,
        };
        self.push_field(flow, t, sheet, r, 0.0);
    }

    /// The elements of one field, from `x0` (indent) to the flow's width.
    fn push_field(&self, flow: &mut Flow, t: &Table, sheet: &Sheet, r: FieldRef, x0: f32) {
        let fs = self.fs();
        let row = self.row_h();
        let small = fs * 0.7;
        let w = flow.w - x0;
        let f = r.field;
        let label_row = |flow: &mut Flow, text: &str| {
            let y = flow.row(small * 1.3);
            flow.out.push(elem(
                Rect {
                    x: x0,
                    y,
                    w,
                    h: small * 1.3,
                },
                k::LABEL,
                text,
            ));
        };
        // A label on the left and controls on the right, in one row.
        let side_row = |flow: &mut Flow, controls: &[(f32, Elem)]| {
            let y = flow.row(row);
            let right: f32 = controls.iter().map(|(cw, _)| cw + flow.gap).sum();
            flow.out.push(elem(
                Rect {
                    x: x0,
                    y,
                    w: (w - right).max(0.0),
                    h: row,
                },
                k::LABEL,
                f.label,
            ));
            let mut x = x0 + w - right + flow.gap;
            for (cw, e) in controls {
                let mut e = e.clone();
                e.r = Rect {
                    x,
                    y: y + (row - e.r.h.max(1.0).min(row)) / 2.0,
                    w: *cw,
                    h: e.r.h.max(1.0).min(row),
                };
                flow.out.push(e);
                x += cw + flow.gap;
            }
        };
        let h_full = |kind| {
            elem(
                Rect {
                    h: row,
                    ..Rect::default()
                },
                kind,
                "",
            )
        };
        match f.kind {
            FieldKind::Text | FieldKind::Command => {
                label_row(flow, f.label);
                let focused = sheet.focus.as_ref().filter(|x| x.r == r);
                let value = match focused {
                    Some(fo) => {
                        let (a, b) = fo.ed.text.split_at(fo.ed.cursor);
                        // Keep the cursor in view: the end of a long line.
                        let cap = ((w - 24.0) / (fs * 0.55)).max(8.0) as usize
                            * if f.kind == FieldKind::Command { 2 } else { 1 };
                        let n = a.chars().count();
                        let a: String = if n + 1 > cap {
                            let skip = n + 1 - cap + 1;
                            format!("…{}", a.chars().skip(skip).collect::<String>())
                        } else {
                            a.to_string()
                        };
                        format!("{a}▏{b}")
                    }
                    None => form::text(t, &r),
                };
                let h = if f.kind == FieldKind::Command {
                    row * 1.5
                } else {
                    row
                };
                let y = flow.row(h);
                let placeholder = if f.required { "required" } else { "empty" };
                flow.out.push(
                    elem(
                        Rect { x: x0, y, w, h },
                        if f.kind == FieldKind::Command {
                            k::COMMAND
                        } else {
                            k::TEXT
                        },
                        value,
                    )
                    .sub(placeholder)
                    .on(focused.is_some())
                    .act(Act::Focus(r)),
                );
                if !f.suggest.is_empty() {
                    let now = form::text(t, &r);
                    let widths: Vec<f32> = f
                        .suggest
                        .iter()
                        .map(|s| s.chars().count() as f32 * small * 0.62 + 24.0)
                        .collect();
                    for (n, rc) in flow.wrap(x0, &widths, row * 0.75).into_iter().enumerate() {
                        flow.out.push(
                            elem(rc, k::CHIP, f.suggest[n])
                                .on(now == f.suggest[n])
                                .act(Act::Suggest(r, n)),
                        );
                    }
                }
            }
            FieldKind::Int { .. } | FieldKind::Float { .. } => {
                let set = form::number(t, &r).is_some();
                let mut controls = Vec::new();
                if !f.required {
                    controls.push((
                        row * 1.4,
                        h_full(k::CHIP).on(!set).act(Act::Unset(r)).sub("auto"),
                    ));
                }
                controls.push((row, h_full(k::BUTTON).act(Act::Step(r, -1))));
                controls.push((row * 1.7, h_full(k::VALUE)));
                controls.push((row, h_full(k::BUTTON).act(Act::Step(r, 1))));
                let value = if set {
                    form::number_text(t, &r)
                } else {
                    "–".to_string()
                };
                for (_, e) in &mut controls {
                    match e.act {
                        Some(Act::Step(_, -1)) => e.text = "−".into(),
                        Some(Act::Step(..)) => e.text = "+".into(),
                        Some(Act::Unset(_)) => e.text = "auto".into(),
                        _ => e.text = value.clone(),
                    }
                }
                side_row(flow, &controls);
            }
            FieldKind::Bool { .. } => {
                let on = form::flag(t, &r).unwrap_or(false);
                side_row(
                    flow,
                    &[(
                        row * 1.3,
                        elem(
                            Rect {
                                h: row * 0.6,
                                ..Rect::default()
                            },
                            k::SWITCH,
                            "",
                        )
                        .on(on)
                        .act(Act::Toggle(r)),
                    )],
                );
            }
            FieldKind::Tri => {
                let now = form::get(t, &r).and_then(|v| v.as_bool());
                let chips: Vec<(f32, Elem)> = [
                    ("auto", 0u8, None),
                    ("yes", 1, Some(true)),
                    ("no", 2, Some(false)),
                ]
                .into_iter()
                .map(|(label, n, v)| {
                    (
                        row * 1.4,
                        elem(
                            Rect {
                                h: row * 0.8,
                                ..Rect::default()
                            },
                            k::CHIP,
                            label,
                        )
                        .on(now == v)
                        .act(Act::Tri(r, n)),
                    )
                })
                .collect();
                side_row(flow, &chips);
            }
            FieldKind::Color => {
                label_row(flow, f.label);
                let now = form::get(t, &r)
                    .and_then(|v| v.as_str())
                    .and_then(|s| Color::parse(s).ok());
                let palette = self.palette(&f);
                let s = row * 0.8;
                let widths = vec![s; palette.len() + 1];
                let rects = flow.wrap(x0, &widths, s);
                flow.out.push(
                    elem(rects[0], k::SWATCH, "∅")
                        .on(now.is_none())
                        .act(Act::Color(r, None)),
                );
                for (n, c) in palette.iter().enumerate() {
                    let mut e = elem(rects[n + 1], k::SWATCH, "")
                        .on(now.is_some_and(|x| x.0[..3] == c.0[..3]))
                        .act(Act::Color(r, Some(n)));
                    e.color = Some(*c);
                    flow.out.push(e);
                }
            }
        }
        if !f.hint.is_empty() {
            let per = (w / (small * 0.85 * 0.55)).max(8.0) as usize;
            let n = f.hint.chars().count().div_ceil(per).max(1) as f32;
            let h = n * small * 0.85 * 1.4;
            let y = flow.y - flow.gap * 0.5;
            flow.y = y + h + flow.gap;
            flow.out
                .push(elem(Rect { x: x0, y, w, h }, k::HINT, f.hint));
        }
    }

    // ---------- Touch ----------

    fn sheet_hit(&self, b: &Built, scroll: f32, px: f32, py: f32) -> Option<Act> {
        if let Some(e) = b.fixed.iter().rev().find(|e| e.r.contains(px, py)) {
            return e.act.filter(|_| e.enabled);
        }
        if !b.content.contains(px, py) {
            return None;
        }
        let (cx, cy) = (px - b.content.x, py - b.content.y + scroll);
        b.scrolled
            .iter()
            .rev()
            .find(|e| e.act.is_some() && e.r.contains(cx, cy))
            .and_then(|e| e.act.filter(|_| e.enabled))
    }

    pub(super) fn sheet_down(&mut self, x: f32, y: f32) {
        let (px, py) = self.layout.to_panel(x, y);
        let Some(b) = self.sheet_build() else {
            return;
        };
        let scroll = self.sheet().map_or(0.0, |s| s.scroll);
        let pressed = self.sheet_hit(&b, scroll, px, py);
        if let Some(s) = self.sheet_mut() {
            s.touch = Some(SheetTouch {
                start: (px, py),
                scroll,
                moved: false,
                pressed,
            });
        }
        self.sheet_render();
    }

    pub(super) fn sheet_move(&mut self, x: f32, y: f32) {
        let (px, py) = self.layout.to_panel(x, y);
        let Some(b) = self.sheet_build() else {
            return;
        };
        let max = (b.height - b.content.h).max(0.0);
        let Some(s) = self.sheet_mut() else {
            return;
        };
        let Some(t) = &mut s.touch else {
            return;
        };
        let d = (px - t.start.0).hypot(py - t.start.1);
        if !t.moved && d < TAP {
            return;
        }
        t.moved = true;
        t.pressed = None;
        s.scroll = (t.scroll - (py - t.start.1)).clamp(0.0, max);
        self.sheet_render();
    }

    pub(super) fn sheet_up(&mut self, x: f32, y: f32) {
        let (px, py) = self.layout.to_panel(x, y);
        let Some(b) = self.sheet_build() else {
            return;
        };
        let Some(s) = self.sheet_mut() else {
            return;
        };
        let Some(t) = s.touch.take() else {
            return;
        };
        let scroll = s.scroll;
        if t.moved {
            self.sheet_render();
            return;
        }
        let act = self.sheet_hit(&b, scroll, px, py);
        if act.is_none() || act != t.pressed {
            // A tap on nothing ends typing.
            if act.is_none() {
                self.sheet_commit();
            }
            self.edit_render();
            return;
        }
        let act = act.unwrap();
        // Typing ends with any other tap.
        if !matches!(act, Act::Focus(r) if self.sheet().and_then(|s| s.focus.as_ref()).is_some_and(|f| f.r == r))
        {
            self.sheet_commit();
        }
        self.sheet_act(act);
        self.edit_render();
    }

    fn sheet_act(&mut self, act: Act) {
        match act {
            Act::Close => self.sheet_close(),
            Act::Type(n) => {
                if let Some(new) = form::new_widget(form::TYPES[n].name) {
                    self.sheet_add(new);
                }
            }
            Act::Template(n) => {
                if let Some(new) = form::template(n) {
                    self.sheet_add(new);
                }
            }
            Act::Focus(r) => {
                let already = self
                    .sheet()
                    .and_then(|s| s.focus.as_ref())
                    .is_some_and(|f| f.r == r);
                if already {
                    return;
                }
                let Some(text) = self.sheet_table().map(|t| form::text(&t, &r)) else {
                    return;
                };
                let size = self.fs();
                if let Some(s) = self.sheet_mut() {
                    let len = text.len();
                    s.focus = Some(Focus {
                        r,
                        ed: TextEditor::new(text, len, size),
                    });
                }
                self.pad_keyboard(true);
            }
            Act::Toggle(r) => self.sheet_edit(|t| form::toggle(t, &r)),
            Act::Step(r, d) => self.sheet_edit(|t| form::step(t, &r, d)),
            Act::Unset(r) => self.sheet_edit(|t| form::set(t, &r, None)),
            Act::Tri(r, n) => self.sheet_edit(|t| {
                form::set(
                    t,
                    &r,
                    [None, Some(true), Some(false)][n as usize].map(toml::Value::Boolean),
                )
            }),
            Act::Color(r, n) => {
                let c = n.and_then(|n| self.palette(&r.field).get(n).copied());
                self.sheet_edit(|t| {
                    let v = c.map(|c| {
                        let [r, g, b, _] = c.0;
                        toml::Value::String(format!("#{r:02x}{g:02x}{b:02x}"))
                    });
                    form::set(t, &r, v)
                })
            }
            Act::Suggest(r, n) => {
                let v = r.field.suggest[n];
                self.sheet_edit(|t| form::set_text(t, &r, v))
            }
            Act::ItemAdd => self.sheet_edit(|t| {
                form::edit_list(t, |a, l| {
                    if a.len() < l.max {
                        a.push(toml::Value::Table(form::new_item(l)));
                    }
                })
            }),
            Act::ItemRemove(k) => self.sheet_edit(|t| {
                form::edit_list(t, |a, l| {
                    if a.len() > l.min && k < a.len() {
                        a.remove(k);
                    }
                })
            }),
            Act::ItemUp(k) => self.sheet_edit(|t| {
                form::edit_list(t, |a, _| {
                    if k > 0 && k < a.len() {
                        a.swap(k - 1, k);
                    }
                })
            }),
            Act::Test => self.sheet_test(),
            Act::TextEditor => {
                if let Some(p) = &self.watched.path {
                    crate::exec::spawn_args("xdg-open", &[p.as_os_str()]);
                }
            }
        }
    }

    /// The table of the widget in the form.
    fn sheet_table(&self) -> Option<Table> {
        let ev = self.edit.as_ref()?;
        match ev.sheet.as_ref()?.kind {
            SheetKind::Form { i } => ev.table(i),
            SheetKind::Add { .. } => None,
        }
    }

    /// Puts a new widget into the grid (at the tapped cell or the first free place) and
    /// opens its properties.
    fn sheet_add(&mut self, (table, size): (Table, (u32, u32))) {
        let Some(ev) = &mut self.edit else {
            return;
        };
        let cell = match ev.sheet.as_ref().map(|s| s.kind) {
            Some(SheetKind::Add { cell }) => cell,
            _ => None,
        };
        let place = ev.ed().free_place(cell, size);
        let added = place.and_then(|p| ev.ed_mut().add(p, table));
        match added {
            Some(i) => {
                self.edit_apply();
                self.sheet_open_form(i);
            }
            None => {
                if let Some(s) = self.sheet_mut() {
                    s.note = Some(
                        "No room left in the grid: make room, or add columns or rows with ▦."
                            .into(),
                    );
                }
            }
        }
    }

    // ---------- Drawing ----------

    pub(super) fn sheet_render(&self) {
        let built = self.sheet_build();
        self.set("edit-sheet-on", Value::Bool(built.is_some()));
        let Some(b) = built else {
            return;
        };
        let sheet = self.sheet_rect();
        let scroll = self.sheet().map_or(0.0, |s| s.scroll);
        let pressed = self
            .sheet()
            .and_then(|s| s.touch.as_ref())
            .and_then(|t| t.pressed);
        let accent = self.cfg.theme.accent;
        let model = |list: &[Elem], dy: f32| -> Value {
            let rows: Vec<Value> = list
                .iter()
                .map(|e| {
                    Value::Struct(Struct::from_iter(
                        [
                            ("x", num(e.r.x)),
                            ("y", num(e.r.y - dy)),
                            ("w", num(e.r.w)),
                            ("h", num(e.r.h)),
                            ("kind", Value::Number(e.kind as f64)),
                            ("text", Value::String(e.text.as_str().into())),
                            ("sub", Value::String(e.sub.as_str().into())),
                            ("on", Value::Bool(e.on)),
                            ("pressed", Value::Bool(e.act.is_some() && e.act == pressed)),
                            ("enabled", Value::Bool(e.enabled)),
                            ("color", color(e.color.unwrap_or(accent))),
                            ("has-color", Value::Bool(e.color.is_some())),
                        ]
                        .into_iter()
                        .map(|(k, v)| (k.to_string(), v)),
                    ))
                })
                .collect();
            Value::Model(ModelRc::new(VecModel::from(rows)))
        };
        self.set("edit-fixed", model(&b.fixed, 0.0));
        self.set("edit-scrolled", model(&b.scrolled, scroll));
        for (name, v) in [
            ("edit-sheet-x", sheet.x),
            ("edit-sheet-y", sheet.y),
            ("edit-sheet-w", sheet.w),
            ("edit-sheet-h", sheet.h),
            ("edit-content-x", b.content.x),
            ("edit-content-y", b.content.y),
            ("edit-content-w", b.content.w),
            ("edit-content-h", b.content.h),
        ] {
            self.set(name, num(v));
        }
        // A thin bar shows where the content is scrolled to.
        let over = b.height > b.content.h + 1.0;
        self.set("edit-scrollbar-on", Value::Bool(over));
        if over {
            let h = b.content.h * b.content.h / b.height;
            let y = scroll / (b.height - b.content.h) * (b.content.h - h);
            self.set("edit-scrollbar-y", num(y));
            self.set("edit-scrollbar-h", num(h));
        }
    }
}
