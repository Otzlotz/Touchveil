//! Scratchpad view: one note that always stays, fullscreen instead of the panel.
//!
//! A toolbar at the top (pen, marker, eraser, lasso, shapes, text, picture, undo, redo,
//! export, clear) and ✕. The eraser has two sides: pink rubs out what it touches, blue
//! removes whole elements; tapping it again turns it over. The lasso selects what it
//! encloses (or the element tapped), which can then be dragged, scaled, copied or deleted.
//! Text boxes are typed with the real keyboard (`media.rs`), pictures come from a file or
//! the clipboard and can be traced into vector shapes.
//! Tapping the active tool again opens a popup with large fields for its options (color,
//! line width, kind of shape), so that nothing needs millimeter work. One finger draws with
//! the tool, two fingers move and zoom the canvas. Every change is saved right away; the
//! export button opens a popup to pick the formats (Markdown, SVG, PDF, PNG) of a snapshot
//! for the export folder, or to copy the note as a picture to the clipboard.

mod crop;
mod media;
mod pages;
mod shot;

use super::view::{color, num};
use super::{Msg, Overlay, Target};
use crate::config::Format;
use crate::layout::Rect;
use crate::scratchpad::clip;
use crate::scratchpad::edit::Editor;
use crate::scratchpad::export::{self, Issue};
use crate::scratchpad::files::{Entry, Pick};
use crate::scratchpad::render::Quality;
use crate::scratchpad::{ink, render, store, BookRef, Element, Pad, ShapeKind, View};
use crate::scratchpad::{MAX_SCALE, MIN_SCALE};
use layer_shika::slint::{
    ComponentHandle, Image, ModelRc, Rgba8Pixel, SharedPixelBuffer, VecModel,
};
use layer_shika::slint_interpreter::{Struct, Value};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};
use tiny_skia::Pixmap;

/// Line widths to pick from (logical pixels on the screen when drawing).
const PEN_WIDTHS: [f32; 5] = [2.0, 4.0, 7.0, 12.0, 20.0];
const MARKER_WIDTHS: [f32; 5] = [12.0, 20.0, 30.0, 44.0, 60.0];
/// Radius of the eraser on the screen.
const ERASER_RADIUS: f32 = 16.0;
/// A finger moves less than this (screen pixels) while it holds still.
const STILL: f32 = 4.0;
/// Holding still this long at the end of a line turns it into a shape (checked on the
/// clock tick, so up to one tick later).
const HOLD: Duration = Duration::from_millis(450);
/// A second finger within this time after the first one zooms instead of drawing.
const LATE_SECOND: Duration = Duration::from_millis(250);
/// How long a message (exported, error) stays.
const TOAST: Duration = Duration::from_secs(5);
/// The view the scratchpad's warnings belong to (only shown while it is open).
pub(super) const PAD_VIEW: &str = "scratchpad";
/// Warning: the note gets hard to read as Markdown.
const MD_WARNING: &str = "scratchpad-markdown";
/// Warning: something failed (reading the note, export, clipboard, pictures).
const PAD_ERROR: &str = "scratchpad-error";
/// Smallest size of a button or popup field (logical pixels).
const MIN_FIELD: f32 = 56.0;
/// The two sides of the eraser (the icon uses the same colors).
const PINK: [u8; 3] = [244, 143, 177];
const BLUE: [u8; 3] = [100, 181, 246];
/// How far two fingers can scale a selection in one go.
const MIN_FIT: f32 = 0.05;
const MAX_FIT: f32 = 20.0;
/// Space between the selection and its dashed frame (screen pixels).
const SELECT_MARGIN: f32 = 8.0;
/// Font sizes of text boxes (screen pixels when written), shown as S, M, L, XL.
const TEXT_SIZES: [f32; 4] = [18.0, 28.0, 44.0, 68.0];
/// A finger that moves less than this (screen pixels) taps.
const TAP: f32 = 12.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tool {
    Pen,
    Marker,
    Eraser,
    Lasso,
    Shape,
    Text,
    Image,
}

impl Tool {
    /// Index of its style (pen, marker, shapes, text); eraser, lasso and pictures have none.
    fn style(self) -> Option<usize> {
        match self {
            Tool::Pen => Some(0),
            Tool::Marker => Some(1),
            Tool::Shape => Some(2),
            Tool::Text => Some(3),
            Tool::Eraser | Tool::Lasso | Tool::Image => None,
        }
    }

    fn widths(self) -> &'static [f32; 5] {
        match self {
            Tool::Marker => &MARKER_WIDTHS,
            _ => &PEN_WIDTHS,
        }
    }
}

/// What the export writes: one choice, Markdown (with its picture as SVG), PDF or PNG.
const EXPORT_CHOICES: [(&str, &[Format]); 3] = [
    ("Markdown + SVG", &[Format::Md, Format::Svg]),
    ("PDF", &[Format::Pdf]),
    ("PNG", &[Format::Png]),
];

/// The choice that formats from the config or an older pick stand for: the first one.
fn choice_of(formats: &[Format]) -> usize {
    match formats.first() {
        Some(Format::Pdf) => 1,
        Some(Format::Png) => 2,
        _ => 0,
    }
}

/// At most this many pages are previewed in the export popup.
const MAX_PREVIEWS: usize = 4;

/// Buttons of the toolbar, left to right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Btn {
    Tool(Tool),
    Undo,
    Redo,
    Export,
    Clear,
    /// The page bar at the bottom: page before, all pages, next page (or a new one).
    PrevPage,
    Pages,
    NextPage,
}

/// The page bar's buttons, after the toolbar's in `PadView::buttons`.
const PAGE_BUTTONS: [Btn; 3] = [Btn::PrevPage, Btn::Pages, Btn::NextPage];

/// Button `i` of `PadView::buttons`.
fn btn(i: usize) -> Option<Btn> {
    BUTTONS.iter().chain(&PAGE_BUTTONS).nth(i).copied()
}

const BUTTONS: [Btn; 11] = [
    Btn::Tool(Tool::Pen),
    Btn::Tool(Tool::Marker),
    Btn::Tool(Tool::Eraser),
    Btn::Tool(Tool::Lasso),
    Btn::Tool(Tool::Shape),
    Btn::Tool(Tool::Text),
    Btn::Tool(Tool::Image),
    Btn::Undo,
    Btn::Redo,
    Btn::Export,
    Btn::Clear,
];

/// What a field of a popup does.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Item {
    Color(usize),
    Width(usize),
    Kind(ShapeKind),
    Fill,
    ConfirmClear,
    Duplicate,
    Delete,
    /// Font size of text boxes.
    Size(usize),
    /// Insert a text or picture from a file (opens the picker).
    FromFile,
    /// Insert a text or picture from the clipboard.
    FromClip,
    /// Trace the selected picture into vector shapes.
    Vectorize,
    /// Close the file picker.
    Cancel,
    /// One of the export's choices (`EXPORT_CHOICES`).
    Choice(usize),
    /// Preview of what the export writes: the page shown, or page `n` of all.
    Preview(usize),
    /// Write the picked formats to the export folder.
    Export,
    /// The note as PNG on the clipboard.
    CopyPicture,
    /// Export all pages instead of the one shown.
    AllPages,
    /// A page in the pages popup (shows it).
    Page(usize),
    NewPage,
    DeletePage,
    ConfirmDeletePage,
    /// A screenshot onto a new page.
    Screenshot,
    /// Crop the selected picture.
    Crop,
    CropDone,
    CropReset,
    CropCancel,
    /// Pin the selected picture as the page's background, or loosen it.
    Pin,
    Unpin,
    /// Text only.
    Label,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Popup {
    Tool(Tool),
    Clear,
    /// Formats of the export, export, copy as picture.
    Export,
    /// Actions for the elements caught by the lasso.
    Selection,
    /// The file picker (large, below the toolbar).
    Files(Pick),
    /// Previews of all pages, new page, delete page.
    Pages,
    /// Asks before the page shown is deleted.
    DeletePage,
    /// Cropping a picture: done, whole picture, cancel.
    Crop,
}

#[derive(Clone, Copy, Debug, Default)]
struct Style {
    color: usize,
    width: usize,
}

/// What the finger on the canvas is doing.
enum Live {
    Ink {
        slot: u32,
        points: Vec<[f32; 2]>,
        started: Instant,
        /// Last time the finger really moved, and where (screen).
        moved: Instant,
        at: (f32, f32),
        /// Held still long enough: the clean shape it becomes when lifted.
        snapped: Option<(ShapeKind, [f32; 2], [f32; 2])>,
    },
    Shape {
        slot: u32,
        from: [f32; 2],
        to: [f32; 2],
        started: Instant,
    },
    Erase {
        slot: u32,
        /// Elements touched so far; removed as one step when the finger lifts.
        hidden: Vec<usize>,
        at: (f32, f32),
        started: Instant,
    },
    /// The pink side: rubs out only what it passes over.
    Rub {
        slot: u32,
        /// Where it went (world), close enough together to leave no gaps.
        path: Vec<[f32; 2]>,
        /// Touched elements and what is left of them; replaced when the finger lifts.
        hits: Vec<(usize, Vec<Element>)>,
        at: (f32, f32),
        started: Instant,
    },
    Lasso {
        slot: u32,
        points: Vec<[f32; 2]>,
        started: Instant,
    },
    /// Moving the selection.
    Drag {
        slot: u32,
        from: [f32; 2],
        d: [f32; 2],
        started: Instant,
    },
    /// A finger of the text or picture tool: a tap places or picks something.
    Tap {
        slot: u32,
        /// Where it came down (screen).
        at: (f32, f32),
        moved: bool,
        started: Instant,
    },
    /// Two fingers on the selection: it follows their midpoint and grows or shrinks with
    /// their distance.
    Scale {
        a: u32,
        b: u32,
        fit: Fit,
        /// Distance of the fingers when the second came down (screen).
        dist: f32,
        started: Instant,
    },
}

/// Where the selection goes while it is dragged or scaled (world coordinates):
/// `p -> m + (p + d - anchor) * s`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Fit {
    d: [f32; 2],
    anchor: [f32; 2],
    s: f32,
    m: [f32; 2],
}

impl Fit {
    fn moved(d: [f32; 2]) -> Self {
        Fit {
            d,
            anchor: [0.0, 0.0],
            s: 1.0,
            m: [0.0, 0.0],
        }
    }

    fn apply(&self, p: [f32; 2]) -> [f32; 2] {
        [
            self.m[0] + (p[0] + self.d[0] - self.anchor[0]) * self.s,
            self.m[1] + (p[1] + self.d[1] - self.anchor[1]) * self.s,
        ]
    }

    fn element(&self, e: &Element) -> Element {
        e.mapped(|p| self.apply(p), self.s)
    }
}

impl Live {
    fn slot(&self) -> u32 {
        match self {
            Live::Ink { slot, .. }
            | Live::Shape { slot, .. }
            | Live::Erase { slot, .. }
            | Live::Rub { slot, .. }
            | Live::Lasso { slot, .. }
            | Live::Drag { slot, .. }
            | Live::Tap { slot, .. }
            | Live::Scale { a: slot, .. } => *slot,
        }
    }

    fn started(&self) -> Instant {
        match self {
            Live::Ink { started, .. }
            | Live::Shape { started, .. }
            | Live::Erase { started, .. }
            | Live::Rub { started, .. }
            | Live::Lasso { started, .. }
            | Live::Drag { started, .. }
            | Live::Tap { started, .. }
            | Live::Scale { started, .. } => *started,
        }
    }
}

/// Two fingers move and zoom the canvas.
struct Pinch {
    a: u32,
    b: u32,
    /// World point under the fingers' midpoint when they came down.
    world: [f32; 2],
    dist: f32,
    scale: f32,
    /// The view when they came down (a third finger turns pages instead).
    start_view: View,
}

/// Three (or more) fingers turn pages: the canvas follows them sideways.
struct Swipe {
    slots: Vec<u32>,
    /// Mean x of the fingers when it started (screen).
    x0: f32,
    /// The view before, restored when they lift.
    view: View,
}

/// A text box being typed into.
struct Editing {
    /// The text element it came from; `None` for a new one.
    index: Option<usize>,
    /// Top left corner (world).
    at: [f32; 2],
    color: crate::scratchpad::Rgba,
    ed: Editor,
}

impl Editing {
    fn element(&self) -> Element {
        Element::text(self.at, self.ed.text.clone(), self.ed.size, self.color)
    }
}

/// The file picker: pictures or texts from `pick_dirs` as large tiles.
struct Picker {
    entries: Vec<Entry>,
    /// Previews of pictures, or the first lines of texts.
    thumbs: Vec<Option<Image>>,
    snippets: Vec<String>,
    /// Area of the tiles (screen) and the tiles in it, not scrolled.
    area: Rect,
    tiles: Vec<Rect>,
    scroll: f32,
    /// The finger scrolling it: slot, start y, scroll then, moved past a tap.
    drag: Option<(u32, f32, f32, bool)>,
    pressed: Option<usize>,
    /// Number of this picker, so that previews of an older one are dropped.
    gen: u64,
}

pub(super) struct PadView {
    pub on: bool,
    /// Opened by its gesture or the tray: ✕ closes the overlay (otherwise back to the panel).
    pub direct: bool,
    /// The page shown, loaded when first opened.
    pad: Option<Pad>,
    /// All pages; the one shown is taken out into `pad` (an empty stand-in is left here).
    pages: Vec<Pad>,
    /// Index of the page shown.
    page: usize,
    path: PathBuf,
    saver: Option<store::Saver>,
    tool: Tool,
    shape: ShapeKind,
    fill: bool,
    styles: [Style; 4],
    /// The eraser's pink side is down (rubs out parts); blue removes whole elements.
    rub: bool,
    /// Elements caught by the lasso.
    selection: Vec<usize>,
    /// The text box being typed into (the overlay has the keyboard meanwhile).
    editing: Option<Editing>,
    /// Keyboard focus requested from the compositor.
    pub(super) keyboard: bool,
    picker: Option<Picker>,
    /// Number of the newest picker; its preview thread stops when this changes.
    picker_gen: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// The hint on how to type was shown.
    typing_hint_shown: bool,
    /// Tracing a picture is running.
    vectorizing: bool,
    /// A clipboard read or picture insert is running.
    loading: bool,
    popup: Option<Popup>,
    live: Option<Live>,
    pinch: Option<Pinch>,
    swipe: Option<Swipe>,
    /// A picture being cropped.
    crop: Option<crop::Crop>,
    /// A screenshot is being taken.
    shooting: bool,
    /// The export writes all pages (ticked in the export popup).
    all_pages: bool,
    /// Previews of the pages while the pages popup is open.
    thumbs: Vec<Image>,
    /// Larger previews of the pages while the export popup is open.
    previews: Vec<Image>,
    /// Background and finished elements; `frame` adds the line being drawn.
    base: Option<Pixmap>,
    frame: Option<Pixmap>,
    base_ok: bool,
    /// `base` as Slint shows it in `pad-image`, while that shows the base alone (the line
    /// being drawn is then a small picture of its own on top, see `pad_draw_live`). A new
    /// full-screen image costs a copy and an upload to the GPU, so it is only set when
    /// the base changed.
    base_image: Option<Image>,
    /// `pad-live` shows something.
    live_shown: bool,
    buttons: Vec<Rect>,
    items: Vec<(Item, Rect)>,
    popup_rect: Rect,
    pressed: Option<Target>,
    toast_until: Option<Instant>,
    exporting: bool,
    /// The note is being put on the clipboard as a picture.
    copying: bool,
    /// Formats picked in the export popup (kept next to the note); `None` until something
    /// was picked, then the config's `export` counts.
    formats: Option<Vec<Format>>,
    /// A `Msg::PadRender` is on its way.
    render_queued: bool,
    buttons_model: Rc<VecModel<Value>>,
    items_model: Rc<VecModel<Value>>,
    files_model: Rc<VecModel<Value>>,
}

impl PadView {
    pub fn new() -> Self {
        Self {
            on: false,
            direct: false,
            pad: None,
            pages: Vec::new(),
            page: 0,
            path: store::path(),
            saver: None,
            tool: Tool::Pen,
            shape: ShapeKind::Rect,
            fill: false,
            styles: [
                Style { color: 0, width: 1 },
                Style { color: 2, width: 1 },
                Style { color: 4, width: 1 },
                // Text: the size index.
                Style { color: 0, width: 1 },
            ],
            rub: true,
            selection: Vec::new(),
            editing: None,
            keyboard: false,
            picker: None,
            picker_gen: Default::default(),
            typing_hint_shown: false,
            vectorizing: false,
            loading: false,
            popup: None,
            live: None,
            pinch: None,
            swipe: None,
            crop: None,
            shooting: false,
            all_pages: false,
            thumbs: Vec::new(),
            previews: Vec::new(),
            base: None,
            frame: None,
            base_ok: false,
            base_image: None,
            live_shown: false,
            buttons: Vec::new(),
            items: Vec::new(),
            popup_rect: Rect::default(),
            pressed: None,
            toast_until: None,
            exporting: false,
            copying: false,
            formats: store::load_formats(&store::formats_path(&store::path())),
            render_queued: false,
            buttons_model: Rc::new(VecModel::default()),
            items_model: Rc::new(VecModel::default()),
            files_model: Rc::new(VecModel::default()),
        }
    }

    pub fn install(
        &self,
        ui: &layer_shika::slint_interpreter::ComponentInstance,
        tx: layer_shika::calloop::channel::Sender<Msg>,
    ) {
        // Keys while a text box is typed into (the FocusScope in the UI).
        let tx_up = tx.clone();
        let r = ui.set_callback("pad-key", move |args| {
            let key = match args.first() {
                Some(Value::String(s)) => s.to_string(),
                _ => String::new(),
            };
            let ctrl = matches!(args.get(1), Some(Value::Bool(true)));
            let _ = tx.send(Msg::PadKey(key, ctrl));
            Value::Void
        });
        if let Err(e) = r {
            eprintln!("Callback pad-key: {e:?}");
        }
        let r = ui.set_callback("pad-key-up", move |args| {
            if let Some(Value::String(s)) = args.first() {
                let _ = tx_up.send(Msg::PadKeyUp(s.to_string()));
            }
            Value::Void
        });
        if let Err(e) = r {
            eprintln!("Callback pad-key-up: {e:?}");
        }
        for (name, m) in [
            ("pad-buttons", &self.buttons_model),
            ("pad-items", &self.items_model),
            ("pad-files", &self.files_model),
        ] {
            if let Err(e) = ui.set_property(name, Value::Model(ModelRc::from(m.clone()))) {
                eprintln!("Property {name}: {e:?}");
            }
        }
    }

    fn view(&self) -> View {
        self.pad.as_ref().map(|p| p.doc.view).unwrap_or_default()
    }

    /// Where the selection is going while fingers move it.
    fn fit(&self) -> Option<Fit> {
        match &self.live {
            Some(Live::Drag { d, .. }) => Some(Fit::moved(*d)),
            Some(Live::Scale { fit, .. }) => Some(*fit),
            _ => None,
        }
    }

    /// The selection on the screen (where it is going while fingers move it).
    fn selection_rect(&self) -> Option<Rect> {
        let pad = self.pad.as_ref()?;
        let fit = self.fit().unwrap_or(Fit::moved([0.0, 0.0]));
        let b = self
            .selection
            .iter()
            .filter_map(|&i| pad.doc.elements.get(i))
            .map(|e| fit.element(e).bounds())
            .reduce(crate::scratchpad::Bounds::union)?;
        let v = pad.doc.view;
        Some(Rect {
            x: b.x0 * v.scale + v.x,
            y: b.y0 * v.scale + v.y,
            w: b.w() * v.scale,
            h: b.h() * v.scale,
        })
    }

    /// The pages as saved, the shown one in its place.
    fn book(&self) -> Option<BookRef<'_>> {
        let cur = self.pad.as_ref()?;
        let docs = self
            .pages
            .iter()
            .enumerate()
            .map(|(i, p)| if i == self.page { &cur.doc } else { &p.doc })
            .collect();
        Some(BookRef::new(docs, self.page))
    }

    /// Saves the note right away (before the overlay restarts).
    pub fn save_now(&self) {
        if let Some(b) = self.book() {
            store::save_now(&self.path, &b);
        }
    }
}

fn label(b: Btn, tool: Tool, shape: ShapeKind) -> String {
    match b {
        // Drawn as vector icons instead (see `icon`).
        Btn::Tool(Tool::Pen | Tool::Marker | Tool::Eraser | Tool::Lasso | Tool::Image) => {
            String::new()
        }
        Btn::Tool(Tool::Text) => "T".into(),
        Btn::Tool(Tool::Shape) => {
            let _ = tool;
            shape.symbol().into()
        }
        Btn::Undo => "↶".into(),
        Btn::Redo => "↷".into(),
        Btn::Export => "Export".into(),
        Btn::Clear => "Clear".into(),
        Btn::PrevPage => "‹".into(),
        Btn::NextPage => "›".into(),
        // Set by `pad_sync` (needs the page numbers).
        Btn::Pages => String::new(),
    }
}

/// Vector icon of a button, drawn by the UI instead of its text ("" = none).
fn icon(b: Btn) -> &'static str {
    match b {
        Btn::Tool(Tool::Pen) => "pen",
        Btn::Tool(Tool::Marker) => "marker",
        Btn::Tool(Tool::Eraser) => "eraser",
        Btn::Tool(Tool::Lasso) => "lasso",
        Btn::Tool(Tool::Image) => "image",
        _ => "",
    }
}

impl Overlay {
    // ---------- Opening and closing ----------

    /// `direct`: opened by its gesture or the tray instead of from the panel.
    pub(super) fn open_pad(&mut self, direct: bool) {
        self.close_overview();
        self.close_streams();
        self.close_volume();
        self.close_mirror();
        // Over the screen the switcher is no part of the mirror view: a screenshot of
        // another monitor can open the scratchpad while it is shown.
        self.sw_leave();
        self.release_all();
        self.disarm_all();
        self.pad_load();
        self.pad.on = true;
        self.warn_view(Some(PAD_VIEW));
        self.pad.direct = direct;
        self.pad.popup = None;
        self.pad.base_ok = false;
        self.set("pad-on", Value::Bool(true));
        // The clock checks for lines held still (shapes) and hides messages.
        self.ticker.start();
        self.pad_issues();
        self.pad_layout();
        self.pad_render();
    }

    /// Loads the note the first time it is needed (opening, or a screenshot).
    pub(super) fn pad_load(&mut self) {
        let v = &mut self.pad;
        if v.pad.is_none() {
            crate::scratchpad::text::set_family(&self.cfg.scratchpad.font);
            // Reading the font list takes a moment: not on the first keystroke.
            std::thread::spawn(|| {
                crate::scratchpad::text::fonts();
            });
            crate::scratchpad::images::set_dir(&v.path);
            let (book, err) = store::load(&v.path);
            eprintln!(
                "Scratchpad: {} pages, {} elements from {}",
                book.pages.len(),
                book.pages.iter().map(|d| d.elements.len()).sum::<usize>(),
                v.path.display()
            );
            if err.is_none() {
                crate::scratchpad::images::clean_up(&book.pages);
            }
            v.page = book.page;
            v.pages = book.pages.into_iter().map(Pad::new).collect();
            v.pad = Some(std::mem::take(&mut v.pages[v.page]));
            if let Some(e) = err {
                eprintln!("Scratchpad: {e}");
                self.pad_error(e);
            }
        }
        if self.pad.saver.is_none() {
            self.pad.saver = Some(store::Saver::spawn());
        }
    }

    /// Back to the panel (or nothing). Does nothing if the scratchpad is not shown.
    pub(super) fn close_pad(&mut self) {
        if !self.pad.on {
            return;
        }
        self.pad_release();
        self.pad_end_edit();
        self.pad_close_picker();
        self.pad.on = false;
        self.warn_view(None);
        self.pad.popup = None;
        self.pad.selection.clear();
        self.pad_save();
        // The pictures take a few MB; they are drawn again on the next open.
        self.pad.base = None;
        self.pad.frame = None;
        self.pad.base_image = None;
        self.set("pad-on", Value::Bool(false));
        self.set("pad-image", Value::Image(Image::default()));
        self.pad_live_off();
    }

    /// Fingers are gone (closing, switching views): drop what they were doing.
    pub(super) fn pad_release(&mut self) {
        // A pinch drew the pictures quickly: draw them smoothly again.
        if self.pad.live.take().is_some() | self.pad.pinch.take().is_some() {
            self.pad.base_ok = false;
        }
        self.pad.pressed = None;
        if let Some(p) = &mut self.pad.picker {
            p.drag = None;
            p.pressed = None;
        }
        if self.pad.on {
            self.pad_layout();
            self.pad_render();
        }
    }

    fn pad_save(&self) {
        if let (Some(b), Some(s)) = (self.pad.book(), &self.pad.saver) {
            s.save(&self.pad.path, &b);
        }
    }

    /// The note changed: save it, check Markdown, draw again.
    fn pad_changed(&mut self) {
        self.pad.base_ok = false;
        self.pad_save();
        self.pad_issues();
        self.pad_layout();
        self.pad_render();
    }

    /// Warns when the note is hard to read in the picked format: Markdown has every
    /// issue, a PDF only the size ones; SVG and PNG are plain pictures and never warn.
    fn pad_issues(&mut self) {
        let c = &self.cfg.scratchpad;
        let formats = self.pad_formats();
        let md = formats.contains(&Format::Md);
        let pdf = !md && formats.contains(&Format::Pdf);
        // Only when a format that can suffer is picked, and the screen size is known.
        let check = c.md_warning && (md || pdf) && self.size.0 >= 1.0;
        let issues: Vec<Issue> = match &self.pad.pad {
            Some(p) if check => export::md_issues(&p.doc, self.size)
                .into_iter()
                .filter(|i| md || i.affects_pdf())
                .collect(),
            _ => Vec::new(),
        };
        if issues.is_empty() {
            self.unwarn(MD_WARNING);
            return;
        }
        // The kinds of issues make it the same warning: numbers that change while drawing
        // do not bring a warning that was put away back, a new kind of issue does.
        let mut key: Vec<&str> = issues.iter().map(Issue::kind).collect();
        if pdf {
            key.insert(0, "pdf");
        }
        let lines: Vec<String> = issues
            .iter()
            .map(|i| format!("• {}", i.describe(pdf)))
            .collect();
        let what = if pdf { "a PDF" } else { "Markdown" };
        let text = format!("Hard to read as {what}:\n{}", lines.join("\n"));
        self.warn_in(MD_WARNING, Some(PAD_VIEW), &key.join("+"), &text);
    }

    // ---------- Layout ----------

    /// Toolbar and popup; also after a size change.
    pub(super) fn pad_layout(&mut self) {
        if !self.pad.on {
            return;
        }
        let t = &self.cfg.theme;
        let pad = t.padding.max(0.0);
        let gap = t.gap.max(0.0);
        let close = self.layout.mirror_close;
        let h = close.h;
        // Glyph buttons and the two with words; shrunk if the screen is narrow.
        let wants: Vec<f32> = BUTTONS
            .iter()
            .map(|b| match b {
                Btn::Export | Btn::Clear => h * 2.0,
                _ => h * 1.2,
            })
            .collect();
        let room = (close.x - gap - pad - gap * (BUTTONS.len() as f32 - 1.0)).max(0.0);
        let total: f32 = wants.iter().sum();
        let k = if total > room { room / total } else { 1.0 };
        let mut x = pad;
        self.pad.buttons = wants
            .iter()
            .map(|w| {
                let r = Rect {
                    x,
                    y: close.y,
                    w: w * k,
                    h,
                };
                x += w * k + gap;
                r
            })
            .collect();

        // The page bar, centered at the bottom.
        let (bw, lw) = (h * 1.3, h * 2.6);
        let total = 2.0 * bw + lw + 2.0 * gap;
        let mut x = ((self.size.0 - total) / 2.0).max(pad);
        let y = self.size.1 - pad - h;
        for w in [bw, lw, bw] {
            self.pad.buttons.push(Rect { x, y, w, h });
            x += w + gap;
        }
        self.set("pad-bar-h", num(h + gap));

        self.pad_popup_layout();
        self.pad_sync();
    }

    fn pad_popup_layout(&mut self) {
        let t = &self.cfg.theme;
        let gap = t.gap.max(0.0).max(8.0);
        let inner = gap * 1.5;
        let s = (self.layout.mirror_close.h * 0.9).max(MIN_FIELD);
        let colors = self.cfg.scratchpad.colors.len();
        let mut rows: Vec<Vec<(Item, f32, f32)>> = Vec::new();
        let anchor: Rect;
        match self.pad.popup {
            None => {
                self.pad.items.clear();
                return;
            }
            Some(Popup::Tool(tool)) => {
                let i = BUTTONS
                    .iter()
                    .position(|b| *b == Btn::Tool(tool))
                    .unwrap_or(0);
                anchor = self.pad.buttons.get(i).copied().unwrap_or_default();
                if tool == Tool::Shape {
                    rows.push(
                        ShapeKind::ALL
                            .iter()
                            .map(|k| (Item::Kind(*k), s, s))
                            .collect(),
                    );
                }
                match tool {
                    Tool::Image => {}
                    Tool::Text => {
                        rows.push(
                            (0..TEXT_SIZES.len())
                                .map(|i| (Item::Size(i), s * 1.4, s))
                                .collect(),
                        );
                        rows.push((0..colors).map(|c| (Item::Color(c), s, s)).collect());
                    }
                    _ => {
                        rows.push((0..colors).map(|c| (Item::Color(c), s, s)).collect());
                        rows.push((0..5).map(|w| (Item::Width(w), s * 1.4, s)).collect());
                    }
                }
                if tool == Tool::Shape && self.pad.shape.can_fill() {
                    rows.push(vec![(Item::Fill, s * 3.2, s)]);
                }
                if matches!(tool, Tool::Text | Tool::Image) {
                    rows.push(vec![
                        (Item::FromFile, s * 4.0, s),
                        (Item::FromClip, s * 4.0, s),
                    ]);
                }
                if tool == Tool::Image && self.cfg.scratchpad.screenshot_button {
                    rows.push(vec![(Item::Screenshot, s * 8.0 + gap, s)]);
                }
            }
            Some(Popup::Files(_)) => {
                self.pad_picker_layout(s, gap);
                return;
            }
            Some(Popup::Export) => {
                let i = BUTTONS.iter().position(|b| *b == Btn::Export).unwrap_or(0);
                anchor = self.pad.buttons.get(i).copied().unwrap_or_default();
                // Previews: the page shown, or the first pages of all (smaller).
                let all = self.pad.all_pages && self.pad_page_count() > 1;
                let n = if all {
                    self.pad.previews.len().min(MAX_PREVIEWS)
                } else {
                    1
                };
                let aspect = (self.size.0.max(1.0) / self.size.1.max(1.0)).clamp(1.0, 3.0);
                // The same height either way, so that the fields below stay in place.
                let ph = (s * 6.6 / aspect).clamp(s * 1.2, s * 3.0);
                let pw = if all { ph * aspect * 0.55 } else { s * 6.6 };
                rows.push((0..n).map(|i| (Item::Preview(i), pw, ph)).collect());
                rows.push(
                    (0..EXPORT_CHOICES.len())
                        .map(|c| (Item::Choice(c), s * if c == 0 { 4.6 } else { 2.4 }, s))
                        .collect(),
                );
                if self.pad_page_count() > 1 {
                    rows.push(vec![(Item::AllPages, s * 5.4, s)]);
                }
                rows.push(vec![
                    (Item::Export, s * 4.0, s),
                    (Item::CopyPicture, s * 5.0, s),
                ]);
            }
            Some(Popup::Crop) => {
                anchor = self.pad_bar_anchor();
                rows.push(vec![
                    (Item::CropDone, s * 3.0, s),
                    (Item::CropReset, s * 3.4, s),
                    (Item::CropCancel, s * 3.0, s),
                ]);
            }
            Some(Popup::Pages) => {
                anchor = self.pad_bar_anchor();
                let n = self.pad.thumbs.len();
                let per_row = ((self.size.0 * 0.9 / (s * 3.4 + gap)).floor() as usize).clamp(1, 6);
                let mut i = 0;
                while i < n {
                    let end = (i + per_row).min(n);
                    rows.push(
                        (i..end)
                            .map(|p| (Item::Page(p), s * 3.4, s * 2.4))
                            .collect(),
                    );
                    i = end;
                }
                rows.push(vec![
                    (Item::NewPage, s * 4.0, s),
                    (Item::DeletePage, s * 4.0, s),
                ]);
            }
            Some(Popup::DeletePage) => {
                anchor = self.pad_bar_anchor();
                rows.push(vec![(Item::Label, s * 7.0, s)]);
                rows.push(vec![(Item::ConfirmDeletePage, s * 3.6, s)]);
            }
            Some(Popup::Clear) => {
                let i = BUTTONS.iter().position(|b| *b == Btn::Clear).unwrap_or(0);
                anchor = self.pad.buttons.get(i).copied().unwrap_or_default();
                rows.push(vec![(Item::Label, s * 7.0, s)]);
                rows.push(vec![(Item::ConfirmClear, s * 3.0, s)]);
            }
            Some(Popup::Selection) => {
                anchor = self.pad.selection_rect().unwrap_or_default();
                let background = self.pad_selection_has_background();
                let mut row = Vec::new();
                if !background {
                    row.push((Item::Duplicate, s * 3.0, s));
                }
                row.push((Item::Delete, s * 3.0, s));
                let picture = self.pad_selected_image().is_some();
                if picture && !background {
                    row.push((Item::Vectorize, s * 3.4, s));
                }
                rows.push(row);
                if picture {
                    rows.push(vec![
                        (Item::Crop, s * 3.0, s),
                        if background {
                            (Item::Unpin, s * 3.4, s)
                        } else {
                            (Item::Pin, s * 5.4, s)
                        },
                    ]);
                }
            }
        }
        let width = rows
            .iter()
            .map(|r| r.iter().map(|i| i.1).sum::<f32>() + gap * (r.len() as f32 - 1.0))
            .fold(0.0, f32::max)
            + 2.0 * inner;
        let height = rows
            .iter()
            .map(|r| r.iter().map(|i| i.2).fold(0.0, f32::max))
            .sum::<f32>()
            + gap * (rows.len() as f32 - 1.0)
            + 2.0 * inner;
        let mut x = anchor.x.min(self.size.0 - width - 8.0).max(8.0);
        let mut y = anchor.y + anchor.h + gap;
        if matches!(
            self.pad.popup,
            Some(Popup::Pages | Popup::DeletePage | Popup::Crop)
        ) {
            // Above the page bar, centered.
            x = ((self.size.0 - width) / 2.0).max(8.0);
            y = (anchor.y - gap - height).max(8.0);
        }
        if self.pad.popup == Some(Popup::Selection) {
            // Below the selection, else above it, else at the bottom of the screen.
            let top = self.layout.mirror_close.y + self.layout.mirror_close.h + gap;
            if y + height > self.size.1 - 8.0 {
                y = anchor.y - gap - height;
            }
            if y < top {
                y = self.size.1 - 8.0 - height;
            }
        }
        self.pad.popup_rect = Rect {
            x,
            y,
            w: width,
            h: height,
        };
        self.pad.items.clear();
        let mut cy = y + inner;
        for row in rows {
            let mut cx = x + inner;
            let rh = row.iter().map(|i| i.2).fold(0.0, f32::max);
            for (item, w, h) in row {
                self.pad.items.push((item, Rect { x: cx, y: cy, w, h }));
                cx += w + gap;
            }
            cy += rh + gap;
        }
    }

    /// Writes toolbar, popup and hint into the Slint properties.
    fn pad_sync(&self) {
        let v = &self.pad;
        let colors = &self.cfg.scratchpad.colors;
        let can = |b: Btn| match (b, &v.pad) {
            (Btn::Undo, Some(p)) => p.can_undo(),
            (Btn::Redo, Some(p)) => p.can_redo(),
            (Btn::Export, Some(p)) => !v.exporting && !p.doc.elements.is_empty(),
            (Btn::Clear, Some(p)) => !p.doc.elements.is_empty(),
            (Btn::PrevPage, _) => v.page > 0,
            (Btn::NextPage, _) => !self.pad_on_last_page() || !self.pad_page_empty(),
            _ => true,
        };
        let text = |b: Btn| match b {
            Btn::Pages => self.pad_page_label(),
            Btn::NextPage if self.pad_on_last_page() => "+".into(),
            _ => label(b, v.tool, v.shape),
        };
        let rows: Vec<Value> = BUTTONS
            .iter()
            .chain(&PAGE_BUTTONS)
            .zip(&v.buttons)
            .enumerate()
            .map(|(i, (b, r))| {
                let swatch = match b {
                    Btn::Tool(t) => t
                        .style()
                        .and_then(|s| colors.get(v.styles[s].color.min(colors.len() - 1))),
                    _ => None,
                };
                Value::Struct(Struct::from_iter([
                    ("x".to_string(), num(r.x)),
                    ("y".into(), num(r.y)),
                    ("w".into(), num(r.w)),
                    ("h".into(), num(r.h)),
                    ("text".into(), Value::String(text(*b).into())),
                    ("icon".into(), Value::String(icon(*b).into())),
                    // The eraser turned to its blue side.
                    (
                        "flipped".into(),
                        Value::Bool(*b == Btn::Tool(Tool::Eraser) && !v.rub),
                    ),
                    ("active".into(), Value::Bool(*b == Btn::Tool(v.tool))),
                    (
                        "pressed".into(),
                        Value::Bool(v.pressed == Some(Target::PadButton(i))),
                    ),
                    ("enabled".into(), Value::Bool(can(*b))),
                    ("has-swatch".into(), Value::Bool(swatch.is_some())),
                    (
                        "swatch".into(),
                        color(swatch.copied().unwrap_or(self.cfg.theme.text)),
                    ),
                ]))
            })
            .collect();
        v.buttons_model.set_vec(rows);

        let style = v.tool.style().map(|s| v.styles[s]).unwrap_or_default();
        let cur = colors[style.color.min(colors.len() - 1)];
        let text_kind = |t: &str| (2, cur, 0.0, t.to_string(), false, false);
        let formats = self.pad_formats();
        let items: Vec<Value> = v
            .items
            .iter()
            .enumerate()
            .map(|(i, (item, r))| {
                let (kind, col, value, text, selected, danger) = match *item {
                    Item::Color(c) => (0, colors[c], 0.0, String::new(), c == style.color, false),
                    Item::Width(w) => (
                        1,
                        cur,
                        v.tool.widths()[w].min(r.h * 0.6),
                        String::new(),
                        w == style.width,
                        false,
                    ),
                    Item::Kind(k) => (2, cur, 0.0, k.symbol().into(), k == v.shape, false),
                    Item::Fill => (2, cur, 0.0, "■ Filled".into(), v.fill, false),
                    Item::ConfirmClear => (2, cur, 0.0, "Clear".into(), false, true),
                    Item::Duplicate => (2, cur, 0.0, "Duplicate".into(), false, false),
                    Item::Delete => (2, cur, 0.0, "Delete".into(), false, true),
                    Item::Size(i) => (
                        2,
                        cur,
                        0.0,
                        ["S", "M", "L", "XL"][i.min(3)].into(),
                        i == style.width,
                        false,
                    ),
                    Item::FromFile => text_kind("From file"),
                    Item::FromClip => text_kind(if v.loading {
                        "Loading…"
                    } else {
                        "From clipboard"
                    }),
                    Item::Vectorize => text_kind(if v.vectorizing {
                        "Tracing…"
                    } else {
                        "Vectorize"
                    }),
                    Item::Cancel => text_kind("Cancel"),
                    Item::Page(p) => (4, cur, 0.0, format!("{}", p + 1), p == v.page, false),
                    Item::NewPage => text_kind("New page"),
                    Item::Crop => text_kind("Crop"),
                    Item::Screenshot => text_kind(if v.shooting {
                        "Taking screenshot…"
                    } else {
                        "Screenshot (new page)"
                    }),
                    Item::CropDone => (2, cur, 0.0, "Done".into(), true, false),
                    Item::CropReset => text_kind("Whole"),
                    Item::CropCancel => text_kind("Cancel"),
                    Item::Pin => text_kind("Pin as background"),
                    Item::Unpin => text_kind("Loosen"),
                    Item::DeletePage => (2, cur, 0.0, "Delete page".into(), false, true),
                    Item::ConfirmDeletePage => (2, cur, 0.0, "Delete".into(), false, true),
                    Item::Choice(c) => {
                        let on = choice_of(&formats) == c;
                        (2, cur, 0.0, EXPORT_CHOICES[c].0.into(), on, false)
                    }
                    Item::Preview(i) => {
                        let text = if v.all_pages && self.pad_page_count() > 1 {
                            let n = self.pad_page_count();
                            if i + 1 == MAX_PREVIEWS && n > MAX_PREVIEWS {
                                format!("{} … {n}", i + 1)
                            } else {
                                format!("{}", i + 1)
                            }
                        } else {
                            format!("{}", v.page + 1)
                        };
                        (4, cur, 0.0, text, false, false)
                    }
                    Item::Export => text_kind(if v.exporting {
                        "Exporting…"
                    } else {
                        "Export"
                    }),
                    Item::AllPages => {
                        let n = self.pad_page_count();
                        let text = if v.all_pages {
                            format!("✓ All {n} pages")
                        } else {
                            format!("All {n} pages")
                        };
                        (2, cur, 0.0, text, v.all_pages, false)
                    }
                    Item::CopyPicture => text_kind(if v.copying {
                        "Copying…"
                    } else {
                        "Copy as picture"
                    }),
                    Item::Label => {
                        let text = match v.popup {
                            Some(Popup::Files(pick)) => {
                                media::picker_title(pick, v.picker.as_ref())
                            }
                            Some(Popup::DeletePage) => {
                                format!("Delete page {}? This cannot be undone.", v.page + 1)
                            }
                            _ => "Clear the whole scratchpad? ↶ brings it back.".into(),
                        };
                        (3, cur, 0.0, text, false, false)
                    }
                };
                Value::Struct(Struct::from_iter([
                    ("x".to_string(), num(r.x)),
                    ("y".into(), num(r.y)),
                    ("w".into(), num(r.w)),
                    ("h".into(), num(r.h)),
                    ("kind".into(), Value::Number(kind as f64)),
                    ("color".into(), color(col)),
                    ("value".into(), num(value)),
                    ("text".into(), Value::String(text.into())),
                    ("selected".into(), Value::Bool(selected)),
                    ("danger".into(), Value::Bool(danger)),
                    (
                        "image".into(),
                        Value::Image(match *item {
                            Item::Page(p) => v.thumbs.get(p).cloned().unwrap_or_default(),
                            Item::Preview(i) if v.all_pages && self.pad_page_count() > 1 => {
                                v.previews.get(i).cloned().unwrap_or_default()
                            }
                            Item::Preview(_) => v.previews.get(v.page).cloned().unwrap_or_default(),
                            _ => Image::default(),
                        }),
                    ),
                    (
                        "pressed".into(),
                        Value::Bool(v.pressed == Some(Target::PadItem(i))),
                    ),
                ]))
            })
            .collect();
        v.items_model.set_vec(items);
        self.pad_sync_files();
        let p = v.popup_rect;
        self.set("pad-pop-on", Value::Bool(v.popup.is_some()));
        for (name, x) in [
            ("pad-pop-x", p.x),
            ("pad-pop-y", p.y),
            ("pad-pop-w", p.w),
            ("pad-pop-h", p.h),
        ] {
            self.set(name, num(x));
        }
    }

    // ---------- Drawing ----------

    /// Asks for the canvas to be drawn. The drawing waits until the messages already queued
    /// (finger moves) are handled, so that a burst of moves is drawn once, and a slow
    /// screen never makes the touches pile up.
    pub(super) fn pad_render(&mut self) {
        if !self.pad.render_queued {
            self.pad.render_queued = true;
            let _ = self.tx.send(Msg::PadRender);
        }
    }

    /// Draws the canvas (and the line under the finger) and hands it to Slint.
    pub(super) fn pad_draw(&mut self) {
        self.pad.render_queued = false;
        if !self.pad.on || self.size.0 < 1.0 {
            return;
        }
        let k = self.ui.window().scale_factor();
        let (w, h) = (
            (self.size.0 * k).round().max(1.0) as u32,
            (self.size.1 * k).round().max(1.0) as u32,
        );
        let fits = |p: &Option<Pixmap>| {
            p.as_ref()
                .is_some_and(|p| p.width() == w && p.height() == h)
        };
        if !fits(&self.pad.base) || !fits(&self.pad.frame) {
            self.pad.base = Pixmap::new(w, h);
            self.pad.frame = Pixmap::new(w, h);
            self.pad.base_ok = false;
        }
        let view = self.pad.view();
        let cfg = &self.cfg.scratchpad;
        let v = &mut self.pad;
        let moving = v.fit();
        // The dashed frame around the selection.
        let framed = match v.live {
            Some(Live::Lasso { .. }) => None,
            _ if v.crop.is_some() => None,
            _ if v.tool == Tool::Lasso => v.selection_rect(),
            _ => None,
        };
        let (Some(base), Some(frame), Some(pad)) = (&mut v.base, &mut v.frame, &v.pad) else {
            return;
        };
        // While zooming the pictures are scaled quickly, the smooth scaling comes after.
        let quality = if v.pinch.is_some() {
            Quality::Moving
        } else {
            Quality::Screen
        };
        if !v.base_ok {
            let rubbed: Vec<usize>;
            let hidden: &[usize] = match &v.live {
                Some(Live::Erase { hidden, .. }) => hidden,
                Some(Live::Rub { hits, .. }) => {
                    rubbed = hits.iter().map(|h| h.0).collect();
                    &rubbed
                }
                Some(Live::Drag { .. } | Live::Scale { .. }) => &v.selection,
                _ if v.crop.is_some() => {
                    rubbed = v.crop.iter().map(|c| c.index).collect();
                    &rubbed
                }
                _ => match v.editing.as_ref().and_then(|e| e.index) {
                    Some(i) => {
                        rubbed = vec![i];
                        &rubbed
                    }
                    None => &[],
                },
            };
            render::background(base, cfg.background.0, cfg.pattern, view, k);
            render::elements(base, &pad.doc.elements, hidden, view, k, quality);
            if let Some(Live::Rub { hits, .. }) = &v.live {
                let left: Vec<Element> = hits.iter().flat_map(|h| h.1.clone()).collect();
                render::elements(base, &left, &[], view, k, quality);
            }
            v.base_ok = true;
            v.base_image = None;
        }
        let ts = render::transform(view, k);
        // The line or shape under the finger alone: it gets a picture of its own, only as
        // large as itself, over the unchanged base. Copying the whole screen and handing it
        // to the GPU on every finger move made drawing slow (above all on large screens).
        let lone = v.editing.is_none() && v.crop.is_none() && framed.is_none();
        let live = match &v.live {
            Some(Live::Ink {
                points, snapped, ..
            }) if lone => {
                let s = v.styles[v.tool.style().unwrap_or(0)];
                let color = cfg.colors[s.color.min(cfg.colors.len() - 1)].0;
                let width = v.tool.widths()[s.width] / view.scale;
                Some(match snapped {
                    Some((kind, from, to)) => Element::Shape {
                        kind: *kind,
                        from: *from,
                        to: *to,
                        color,
                        width,
                        fill: false,
                    },
                    None => Element::Stroke {
                        points: points.clone(),
                        color,
                        width,
                        marker: v.tool == Tool::Marker,
                    },
                })
            }
            Some(Live::Shape { from, to, .. }) if lone => {
                let s = v.styles[2];
                Some(Element::Shape {
                    kind: v.shape,
                    from: *from,
                    to: *to,
                    color: cfg.colors[s.color.min(cfg.colors.len() - 1)].0,
                    width: PEN_WIDTHS[s.width] / view.scale,
                    fill: v.fill,
                })
            }
            _ => None,
        };
        if let Some(e) = live {
            // Only when the base changed: Slint keeps the GPU copy of the image it shows.
            if v.base_image.is_none() {
                let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(base.data(), w, h);
                let image = Image::from_rgba8(buf);
                v.base_image = Some(image.clone());
                self.set("pad-image", Value::Image(image));
            }
            self.pad_draw_live(&e, ts, k, (w, h));
            return;
        }
        v.base_image = None;
        frame.data_mut().copy_from_slice(base.data());
        let style = |s: usize| v.styles[s];
        let colors = &cfg.colors;
        let pick = |s: Style| colors[s.color.min(colors.len() - 1)].0;
        match &v.live {
            Some(Live::Ink {
                points, snapped, ..
            }) => {
                let s = style(v.tool.style().unwrap_or(0));
                let width = v.tool.widths()[s.width] / view.scale;
                let e = match snapped {
                    Some((kind, from, to)) => Element::Shape {
                        kind: *kind,
                        from: *from,
                        to: *to,
                        color: pick(s),
                        width,
                        fill: false,
                    },
                    None => Element::Stroke {
                        points: points.clone(),
                        color: pick(s),
                        width,
                        marker: v.tool == Tool::Marker,
                    },
                };
                render::draw_element(frame, &e, ts, Quality::Screen);
            }
            Some(Live::Shape { from, to, .. }) => {
                let s = style(2);
                let e = Element::Shape {
                    kind: v.shape,
                    from: *from,
                    to: *to,
                    color: pick(s),
                    width: PEN_WIDTHS[s.width] / view.scale,
                    fill: v.fill,
                };
                render::draw_element(frame, &e, ts, Quality::Screen);
            }
            Some(Live::Erase { at, .. } | Live::Rub { at, .. }) => {
                // The eraser's circle under the finger, in the color of its side.
                if let Some(c) =
                    tiny_skia::PathBuilder::from_circle(at.0 * k, at.1 * k, ERASER_RADIUS * k)
                {
                    let mut p = tiny_skia::Paint::default();
                    let [r, g, b] = if v.rub { PINK } else { BLUE };
                    p.set_color_rgba8(r, g, b, 220);
                    let s = tiny_skia::Stroke {
                        width: 2.0 * k,
                        ..Default::default()
                    };
                    frame.stroke_path(&c, &p, &s, tiny_skia::Transform::identity(), None);
                }
            }
            Some(Live::Lasso { points, .. }) => {
                let mut pb = tiny_skia::PathBuilder::new();
                for (i, p) in points.iter().enumerate() {
                    let (x, y) = (p[0] * view.scale + view.x, p[1] * view.scale + view.y);
                    if i == 0 {
                        pb.move_to(x * k, y * k);
                    } else {
                        pb.line_to(x * k, y * k);
                    }
                }
                if points.len() > 2 {
                    pb.close();
                }
                if let Some(path) = pb.finish() {
                    dashed(frame, &path, k);
                }
            }
            Some(l @ (Live::Drag { .. } | Live::Scale { .. })) => {
                let fit = moving.unwrap_or(Fit::moved([0.0, 0.0]));
                let quality = if matches!(l, Live::Scale { .. }) {
                    Quality::Moving
                } else {
                    Quality::Screen
                };
                for e in v.selection.iter().filter_map(|&i| pad.doc.elements.get(i)) {
                    render::draw_element(frame, &fit.element(e), ts, quality);
                }
            }
            Some(Live::Tap { .. }) | None => {}
        }
        if let Some(ed) = &v.editing {
            media::draw_editing(frame, ed, view, k);
        }
        if let Some(c) = &v.crop {
            // The whole picture under the frame, the parts cut off darkened.
            if let Some(whole) = pad.doc.elements.get(c.index).and_then(|e| c.whole(e)) {
                render::draw_element(frame, &whole, ts, Quality::Screen);
            }
            c.draw(frame, view, k);
        }
        if let Some(r) = framed.map(|r| r.inflate(SELECT_MARGIN)) {
            if let Some(rect) = tiny_skia::Rect::from_xywh(r.x * k, r.y * k, r.w * k, r.h * k) {
                dashed(frame, &tiny_skia::PathBuilder::from_rect(rect), k);
            }
        }
        // Opaque (the background is), so premultiplied and straight RGBA are the same.
        let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(frame.data(), w, h);
        self.set("pad-image", Value::Image(Image::from_rgba8(buf)));
        self.pad_live_off();
    }

    /// Draws `e` (the line or shape under the finger) as a picture just covering it, over
    /// `pad-image`. `ts`: document to device pixels, `k`: device pixels per logical one,
    /// `size`: the canvas in device pixels.
    fn pad_draw_live(&mut self, e: &Element, ts: tiny_skia::Transform, k: f32, size: (u32, u32)) {
        let Some((x, y, w, h)) = live_box(e, ts, size) else {
            self.pad_live_off();
            return;
        };
        let Some(mut pix) = Pixmap::new(w, h) else {
            self.pad_live_off();
            return;
        };
        let ts = ts.post_translate(-(x as f32), -(y as f32));
        render::draw_element(&mut pix, e, ts, Quality::Screen);
        // tiny-skia's pixels are premultiplied, and here mostly transparent.
        let buf = SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(pix.data(), w, h);
        self.set(
            "pad-live",
            Value::Image(Image::from_rgba8_premultiplied(buf)),
        );
        for (name, v) in [
            ("pad-live-x", x as f32 / k),
            ("pad-live-y", y as f32 / k),
            ("pad-live-w", w as f32 / k),
            ("pad-live-h", h as f32 / k),
        ] {
            self.set(name, num(v));
        }
        if !self.pad.live_shown {
            self.pad.live_shown = true;
            self.set("pad-live-on", Value::Bool(true));
        }
    }

    /// Nothing over `pad-image` any more.
    fn pad_live_off(&mut self) {
        if self.pad.live_shown {
            self.pad.live_shown = false;
            self.set("pad-live-on", Value::Bool(false));
            self.set("pad-live", Value::Image(Image::default()));
        }
    }

    // ---------- Touch ----------

    pub(super) fn pad_target(&self, x: f32, y: f32) -> Target {
        let v = &self.pad;
        if self.layout.mirror_close.contains(x, y) {
            return Target::MirrorClose;
        }
        if v.popup.is_some() {
            if let Some(i) = v.items.iter().position(|(_, r)| r.contains(x, y)) {
                return Target::PadItem(i);
            }
            if v.picker.as_ref().is_some_and(|p| p.area.contains(x, y)) {
                return Target::PadPick;
            }
            if v.popup_rect.contains(x, y) {
                return Target::None;
            }
        }
        if let Some(i) = v.buttons.iter().position(|r| r.contains(x, y)) {
            return Target::PadButton(i);
        }
        Target::PadCanvas
    }

    fn pad_press(&mut self, t: Option<Target>) {
        if self.pad.pressed != t {
            self.pad.pressed = t;
            self.pad_sync();
        }
    }

    /// Whether a pinned background is among the selection.
    fn pad_selection_has_background(&self) -> bool {
        let Some(p) = &self.pad.pad else {
            return false;
        };
        self.pad
            .selection
            .iter()
            .any(|&i| p.doc.elements.get(i).is_some_and(Element::is_background))
    }

    /// The page button of the page bar (popups about pages open above it).
    fn pad_bar_anchor(&self) -> Rect {
        let i = BUTTONS.len() + 1;
        self.pad.buttons.get(i).copied().unwrap_or_default()
    }

    fn pad_target_rect(&self, t: Target) -> Option<Rect> {
        match t {
            Target::PadButton(i) => self.pad.buttons.get(i).copied(),
            Target::PadItem(i) => self.pad.items.get(i).map(|x| x.1),
            _ => None,
        }
    }

    /// A finger came down on the scratchpad. Returns its target (canvas fingers that do
    /// nothing become `None`).
    pub(super) fn pad_down(&mut self, slot: u32, x: f32, y: f32, target: Target) -> Target {
        match target {
            Target::PadButton(_) | Target::PadItem(_) => {
                self.pad_press(Some(target));
                return target;
            }
            Target::PadPick => {
                self.pad_pick_down(slot, x, y);
                return target;
            }
            Target::PadCanvas => {}
            t => return t,
        }
        if self.pad.crop.is_some() {
            self.pad_crop_down(slot, x, y);
            return target;
        }
        // Drawing closes a popup (the picker stays until it is closed).
        if matches!(self.pad.popup, Some(Popup::Files(_))) {
            return Target::None;
        }
        if self.pad.popup.take().is_some() {
            self.pad_layout();
        }
        if self.pad.swipe.is_some() {
            return Target::None;
        }
        if self.pad_swipe_start(slot, x) {
            self.pad_render();
            return target;
        }
        if self.pad.pinch.is_some() {
            return Target::None;
        }
        let now = Instant::now();
        // A second finger while the first drags the selection: both scale it.
        if let Some(Live::Drag { slot: first, d, .. }) = &self.pad.live {
            if let Some(t) = self.touches.get(first) {
                let (ax, ay) = (t.x, t.y);
                let view = self.pad.view();
                let mid = view.to_world((ax + x) / 2.0, (ay + y) / 2.0);
                self.pad.live = Some(Live::Scale {
                    a: *first,
                    b: slot,
                    fit: Fit {
                        d: *d,
                        anchor: mid,
                        s: 1.0,
                        m: mid,
                    },
                    dist: (ax - x).hypot(ay - y).max(48.0),
                    started: now,
                });
                return target;
            }
        }
        if let Some(l) = &self.pad.live {
            // A second finger right after the first: both move and zoom.
            if now.duration_since(l.started()) < LATE_SECOND {
                let other = l.slot();
                self.pad.live = None;
                self.pad.base_ok = false;
                self.pad_pinch_start(other, slot, x, y);
                self.pad_render();
                return target;
            }
            return Target::None;
        }
        let view = self.pad.view();
        let p = view.to_world(x, y);
        self.pad.live = Some(match self.pad.tool {
            Tool::Pen | Tool::Marker => Live::Ink {
                slot,
                points: vec![p],
                started: now,
                moved: now,
                at: (x, y),
                snapped: None,
            },
            Tool::Shape => Live::Shape {
                slot,
                from: p,
                to: p,
                started: now,
            },
            Tool::Text | Tool::Image => Live::Tap {
                slot,
                at: (x, y),
                moved: false,
                started: now,
            },
            Tool::Eraser if self.pad.rub => Live::Rub {
                slot,
                path: Vec::new(),
                hits: Vec::new(),
                at: (x, y),
                started: now,
            },
            Tool::Eraser => Live::Erase {
                slot,
                hidden: Vec::new(),
                at: (x, y),
                started: now,
            },
            Tool::Lasso => {
                // A background stays where it is (its popup can loosen it).
                let on_selection = !self.pad_selection_has_background()
                    && self
                        .pad
                        .selection_rect()
                        .is_some_and(|r| r.inflate(SELECT_MARGIN * 2.0).contains(x, y));
                if on_selection {
                    // Hidden in the picture below, drawn moving on top.
                    self.pad.base_ok = false;
                    Live::Drag {
                        slot,
                        from: p,
                        d: [0.0, 0.0],
                        started: now,
                    }
                } else {
                    // The old selection stays until the lasso is lifted (two fingers
                    // zoom instead).
                    Live::Lasso {
                        slot,
                        points: vec![p],
                        started: now,
                    }
                }
            }
        });
        self.pad_erase_at(x, y);
        self.pad_render();
        target
    }

    fn pad_pinch_start(&mut self, a: u32, b: u32, bx: f32, by: f32) {
        let Some(ta) = self.touches.get(&a) else {
            return;
        };
        let (ax, ay) = (ta.x, ta.y);
        let mid = ((ax + bx) / 2.0, (ay + by) / 2.0);
        let view = self.pad.view();
        self.pad.pinch = Some(Pinch {
            a,
            b,
            world: view.to_world(mid.0, mid.1),
            dist: ((ax - bx).hypot(ay - by)).max(48.0),
            scale: view.scale,
            start_view: view,
        });
    }

    /// The eraser moved to (x, y): hides what it touches on the way there (a quick swipe
    /// reports only a few points).
    fn pad_erase_at(&mut self, x: f32, y: f32) {
        let view = self.pad.view();
        let r = ERASER_RADIUS / view.scale;
        let Some(pad) = &self.pad.pad else {
            return;
        };
        let (from, spacing) = match &mut self.pad.live {
            Some(Live::Erase { at, .. }) => (std::mem::replace(at, (x, y)), ERASER_RADIUS),
            // Rubbing cuts along the path, so its points lie closer together.
            Some(Live::Rub { at, path, .. }) => {
                let from = if path.is_empty() { (x, y) } else { *at };
                (from, ERASER_RADIUS / 3.0)
            }
            _ => return,
        };
        let steps = ((x - from.0).hypot(y - from.1) / spacing).ceil().max(1.0) as usize;
        let points: Vec<[f32; 2]> = (0..=steps)
            .map(|k| {
                let t = k as f32 / steps as f32;
                view.to_world(from.0 + (x - from.0) * t, from.1 + (y - from.1) * t)
            })
            .collect();
        // Backgrounds are never erased (their popup can delete them).
        let touched = |i: usize, e: &Element| {
            (!e.is_background() && points.iter().any(|p| e.hit(*p, r))).then_some(i)
        };
        let mut more = false;
        match &mut self.pad.live {
            Some(Live::Erase { hidden, .. }) => {
                for (i, e) in pad.doc.elements.iter().enumerate() {
                    if !hidden.contains(&i) && touched(i, e).is_some() {
                        hidden.push(i);
                        more = true;
                    }
                }
            }
            Some(Live::Rub { path, hits, at, .. }) => {
                *at = (x, y);
                path.extend(points.iter().copied());
                // Everything touched so far is cut again along the whole path.
                let mut idx: Vec<usize> = hits.iter().map(|h| h.0).collect();
                idx.extend(
                    pad.doc
                        .elements
                        .iter()
                        .enumerate()
                        .filter_map(|(i, e)| touched(i, e)),
                );
                idx.sort_unstable();
                idx.dedup();
                *hits = idx
                    .into_iter()
                    .filter_map(|i| Some((i, pad.doc.elements[i].rub(path, r)?)))
                    .collect();
                more = true;
            }
            _ => {}
        }
        if more {
            self.pad.base_ok = false;
        }
    }

    pub(super) fn pad_move(&mut self, slot: u32, x: f32, y: f32, target: Target) {
        if let Some(r) = self.pad_target_rect(target) {
            self.pad_press(r.contains(x, y).then_some(target));
            return;
        }
        if target == Target::PadPick {
            self.pad_pick_move(slot, y);
            return;
        }
        if target != Target::PadCanvas {
            return;
        }
        if self.pad.crop.is_some() {
            self.pad_crop_move(slot, x, y);
            return;
        }
        if self.pad.swipe.is_some() {
            self.pad_swipe_move();
            return;
        }
        if let Some(p) = &self.pad.pinch {
            if slot != p.a && slot != p.b {
                return;
            }
            let (Some(a), Some(b)) = (self.touches.get(&p.a), self.touches.get(&p.b)) else {
                return;
            };
            let mid = ((a.x + b.x) / 2.0, (a.y + b.y) / 2.0);
            let dist = (a.x - b.x).hypot(a.y - b.y).max(48.0);
            let scale = (p.scale * dist / p.dist).clamp(MIN_SCALE, MAX_SCALE);
            let world = p.world;
            if let Some(pad) = &mut self.pad.pad {
                pad.doc.view = View {
                    x: mid.0 - world[0] * scale,
                    y: mid.1 - world[1] * scale,
                    scale,
                };
            }
            self.pad.base_ok = false;
            self.pad_render();
            return;
        }
        let view = self.pad.view();
        let now = Instant::now();
        let world = view.to_world(x, y);
        match &mut self.pad.live {
            Some(Live::Ink {
                slot: s,
                points,
                moved,
                at,
                snapped,
                ..
            }) if *s == slot => {
                let step = (x - at.0).hypot(y - at.1);
                if step >= STILL {
                    *moved = now;
                    *at = (x, y);
                    // Moving on after the shape appeared: a line again.
                    *snapped = None;
                }
                let last = points.last().copied().unwrap_or(world);
                if ((world[0] - last[0]).hypot(world[1] - last[1])) * view.scale >= 1.5 {
                    points.push(world);
                }
            }
            Some(Live::Shape { slot: s, to, .. }) if *s == slot => *to = world,
            Some(Live::Tap {
                slot: s, at, moved, ..
            }) if *s == slot => {
                if (x - at.0).hypot(y - at.1) > TAP {
                    *moved = true;
                }
                return;
            }
            Some(Live::Erase { slot: s, .. } | Live::Rub { slot: s, .. }) if *s == slot => {
                self.pad_erase_at(x, y)
            }
            Some(Live::Lasso {
                slot: s, points, ..
            }) if *s == slot => {
                let last = points.last().copied().unwrap_or(world);
                if ((world[0] - last[0]).hypot(world[1] - last[1])) * view.scale >= 3.0 {
                    points.push(world);
                }
            }
            Some(Live::Drag {
                slot: s, from, d, ..
            }) if *s == slot => *d = [world[0] - from[0], world[1] - from[1]],
            Some(Live::Scale {
                a, b, fit, dist, ..
            }) if slot == *a || slot == *b => {
                let (Some(ta), Some(tb)) = (self.touches.get(a), self.touches.get(b)) else {
                    return;
                };
                let now_dist = (ta.x - tb.x).hypot(ta.y - tb.y).max(48.0);
                fit.s = (now_dist / *dist).clamp(MIN_FIT, MAX_FIT);
                fit.m = view.to_world((ta.x + tb.x) / 2.0, (ta.y + tb.y) / 2.0);
            }
            _ => return,
        }
        self.pad_render();
    }

    pub(super) fn pad_up(&mut self, slot: u32, x: f32, y: f32, target: Target) {
        if let Some(r) = self.pad_target_rect(target) {
            self.pad_press(None);
            if r.contains(x, y) {
                match target {
                    Target::PadButton(i) => self.pad_button(i),
                    Target::PadItem(i) => self.pad_item(i),
                    _ => {}
                }
            }
            return;
        }
        if target == Target::PadPick {
            self.pad_pick_up(slot, x, y);
            return;
        }
        if target != Target::PadCanvas {
            return;
        }
        if self.pad.crop.is_some() {
            self.pad_crop_up(slot);
            return;
        }
        if self
            .pad
            .swipe
            .as_ref()
            .is_some_and(|s| s.slots.contains(&slot))
        {
            self.pad_swipe_end(x);
            return;
        }
        if let Some(p) = &self.pad.pinch {
            if slot == p.a || slot == p.b {
                self.pad.pinch = None;
                self.pad_save();
                self.pad_issues();
                self.pad_layout();
                // Pictures were scaled quickly while zooming: now smoothly.
                self.pad.base_ok = false;
                self.pad_render();
            }
            return;
        }
        let mine = match &self.pad.live {
            Some(Live::Scale { a, b, .. }) => slot == *a || slot == *b,
            Some(l) => l.slot() == slot,
            None => false,
        };
        if !mine {
            return;
        }
        let Some(live) = self.pad.live.take() else {
            return;
        };
        let view = self.pad.view();
        let colors = &self.cfg.scratchpad.colors;
        let pick = |s: Style| colors[s.color.min(colors.len() - 1)].0;
        let element = match live {
            Live::Ink {
                points, snapped, ..
            } => {
                let s = self.pad.styles[self.pad.tool.style().unwrap_or(0)];
                let width = self.pad.tool.widths()[s.width] / view.scale;
                Some(match snapped {
                    Some((kind, from, to)) => Element::Shape {
                        kind,
                        from,
                        to,
                        color: pick(s),
                        width,
                        fill: false,
                    },
                    None => Element::Stroke {
                        points,
                        color: pick(s),
                        width,
                        marker: self.pad.tool == Tool::Marker,
                    },
                })
            }
            Live::Shape { from, to, .. } => {
                let s = self.pad.styles[2];
                let big = (to[0] - from[0]).hypot(to[1] - from[1]) * view.scale >= 6.0;
                big.then(|| Element::Shape {
                    kind: self.pad.shape,
                    from,
                    to,
                    color: pick(s),
                    width: PEN_WIDTHS[s.width] / view.scale,
                    fill: self.pad.fill && self.pad.shape.can_fill(),
                })
            }
            Live::Erase { hidden, .. } => {
                if let Some(p) = &mut self.pad.pad {
                    p.remove(&hidden);
                }
                None
            }
            Live::Rub { hits, .. } => {
                if let Some(p) = &mut self.pad.pad {
                    p.replace(hits);
                }
                None
            }
            Live::Tap { at, moved, .. } => {
                if !moved {
                    self.pad_tap(at.0, at.1);
                }
                return;
            }
            Live::Lasso { points, .. } => {
                let small = crate::scratchpad::Bounds::of_points(&points)
                    .is_some_and(|b| b.w().max(b.h()) * view.scale < TAP);
                if let Some(p) = &self.pad.pad {
                    self.pad.selection = if small {
                        // A tap: the topmost element under the finger.
                        let w = view.to_world(x, y);
                        let r = TAP / view.scale;
                        (0..p.doc.elements.len())
                            .rev()
                            .find(|&i| p.doc.elements[i].hit(w, r))
                            .into_iter()
                            .collect()
                    } else {
                        (0..p.doc.elements.len())
                            .filter(|&i| p.doc.elements[i].in_lasso(&points))
                            .collect()
                    };
                }
                self.pad_select_done();
                return;
            }
            Live::Drag { d, .. } => {
                if let Some(p) = &mut self.pad.pad {
                    p.translate(&self.pad.selection, d);
                }
                self.pad.popup = Some(Popup::Selection);
                None
            }
            Live::Scale { fit, .. } => {
                // Lifting one finger ends it; the other one does nothing more.
                if let Some(p) = &mut self.pad.pad {
                    let with = self
                        .pad
                        .selection
                        .iter()
                        .filter_map(|&i| Some((i, vec![fit.element(p.doc.elements.get(i)?)])))
                        .collect();
                    p.replace(with);
                }
                self.pad.popup = Some(Popup::Selection);
                None
            }
        };
        if let (Some(e), Some(p)) = (element, &mut self.pad.pad) {
            p.add(e);
        }
        self.pad_changed();
    }

    /// The lasso was lifted: show what it caught and what can be done with it.
    fn pad_select_done(&mut self) {
        self.pad.popup = (!self.pad.selection.is_empty()).then_some(Popup::Selection);
        self.pad.base_ok = false;
        self.pad_layout();
        self.pad_render();
    }

    // ---------- Buttons and popups ----------

    fn pad_toggle_popup(&mut self, p: Popup) {
        self.pad.popup = if self.pad.popup == Some(p) {
            None
        } else {
            Some(p)
        };
        self.pad_layout();
    }

    fn pad_button(&mut self, i: usize) {
        let Some(b) = btn(i) else {
            return;
        };
        // Any button ends cropping without keeping it.
        if self.pad.crop.take().is_some() {
            self.pad.popup = None;
            self.pad.base_ok = false;
        }
        match b {
            // Tapped again: the eraser turns over, the lasso has no options.
            Btn::Tool(Tool::Eraser) if self.pad.tool == Tool::Eraser => {
                self.pad.rub = !self.pad.rub;
                self.pad_sync();
            }
            Btn::Tool(Tool::Lasso) if self.pad.tool == Tool::Lasso => {}
            Btn::Tool(t)
                if t == self.pad.tool && !matches!(self.pad.popup, Some(Popup::Files(_))) =>
            {
                self.pad_toggle_popup(Popup::Tool(t))
            }
            Btn::Tool(t) => {
                self.pad_end_edit();
                self.pad_close_picker();
                self.pad.tool = t;
                // Pictures have nothing to draw: their popup is the tool.
                self.pad.popup = (t == Tool::Image).then_some(Popup::Tool(t));
                self.pad.selection.clear();
                self.pad_layout();
                self.pad_render();
            }
            Btn::Undo | Btn::Redo => {
                self.pad_end_edit();
                let done = match &mut self.pad.pad {
                    Some(p) if b == Btn::Undo => p.undo(),
                    Some(p) => p.redo(),
                    None => false,
                };
                if done {
                    // Indices may point elsewhere now.
                    self.pad.selection.clear();
                    if self.pad.popup == Some(Popup::Selection) {
                        self.pad.popup = None;
                    }
                    self.pad_changed();
                }
            }
            Btn::Export => {
                self.pad_end_edit();
                if self
                    .pad
                    .pad
                    .as_ref()
                    .is_some_and(|p| !p.doc.elements.is_empty())
                {
                    if self.pad.popup != Some(Popup::Export) {
                        self.pad.previews = self.pad_page_previews();
                    }
                    self.pad_toggle_popup(Popup::Export);
                }
            }
            Btn::PrevPage => {
                if self.pad.page > 0 {
                    self.pad_go(self.pad.page - 1);
                }
            }
            Btn::NextPage => {
                if self.pad_on_last_page() {
                    if !self.pad_page_empty() {
                        self.pad_new_page(crate::scratchpad::Doc::new());
                    }
                } else {
                    self.pad_go(self.pad.page + 1);
                }
            }
            Btn::Pages => {
                self.pad_end_edit();
                if self.pad.popup != Some(Popup::Pages) {
                    self.pad_make_thumbs();
                }
                self.pad_toggle_popup(Popup::Pages);
            }
            Btn::Clear => {
                self.pad_end_edit();
                if self
                    .pad
                    .pad
                    .as_ref()
                    .is_some_and(|p| !p.doc.elements.is_empty())
                {
                    self.pad_toggle_popup(Popup::Clear);
                }
            }
        }
    }

    fn pad_item(&mut self, i: usize) {
        let Some((item, _)) = self.pad.items.get(i).copied() else {
            return;
        };
        let style = self.pad.tool.style();
        match item {
            Item::Color(c) => {
                if let Some(s) = style {
                    self.pad.styles[s].color = c;
                }
                let col = self.cfg.scratchpad.colors.get(c).map(|c| c.0);
                if let (Some(ed), Some(col)) = (&mut self.pad.editing, col) {
                    ed.color = col;
                    self.pad_render();
                }
            }
            Item::Size(i) => {
                self.pad.styles[3].width = i;
                let size = TEXT_SIZES[i.min(TEXT_SIZES.len() - 1)] / self.pad.view().scale;
                if let Some(ed) = &mut self.pad.editing {
                    ed.ed.size = size;
                    self.pad_render();
                }
            }
            Item::FromFile => {
                let pick = if self.pad.tool == Tool::Text {
                    Pick::Text
                } else {
                    Pick::Image
                };
                self.pad_open_picker(pick);
                return;
            }
            Item::FromClip => {
                self.pad_from_clipboard();
                return;
            }
            Item::Vectorize => {
                self.pad_vectorize();
                return;
            }
            Item::Cancel => self.pad_close_picker(),
            Item::Width(w) => {
                if let Some(s) = style {
                    self.pad.styles[s].width = w;
                }
            }
            Item::Kind(k) => self.pad.shape = k,
            Item::Fill => self.pad.fill = !self.pad.fill,
            Item::ConfirmClear => {
                if let Some(p) = &mut self.pad.pad {
                    p.clear();
                }
                self.pad.popup = None;
                self.pad.selection.clear();
                self.pad_changed();
                return;
            }
            Item::Duplicate => {
                // The copy a little to the right and below, selected instead.
                let d = 24.0 / self.pad.view().scale;
                if let Some(p) = &mut self.pad.pad {
                    self.pad.selection = p.duplicate(&self.pad.selection, [d, d]);
                }
                self.pad_changed();
                return;
            }
            Item::Delete => {
                if let Some(p) = &mut self.pad.pad {
                    p.remove(&self.pad.selection);
                }
                self.pad.selection.clear();
                self.pad.popup = None;
                self.pad_changed();
                return;
            }
            Item::Choice(c) => {
                let picked = EXPORT_CHOICES[c].1.to_vec();
                store::save_formats(&store::formats_path(&self.pad.path), &picked);
                self.pad.formats = Some(picked);
                self.pad_issues();
            }
            Item::Export => {
                if self.pad_formats().is_empty() {
                    self.pad_toast("Pick at least one format.".into());
                    return;
                }
                if !self.pad.exporting {
                    self.pad.popup = None;
                    self.pad_export();
                    self.pad_layout();
                }
                return;
            }
            Item::CopyPicture => {
                self.pad_copy_picture();
                return;
            }
            Item::AllPages => self.pad.all_pages = !self.pad.all_pages,
            Item::Crop => {
                self.pad_crop_start();
                return;
            }
            Item::Screenshot => {
                self.pad_screenshot_button();
                return;
            }
            Item::CropDone => {
                self.pad_crop_done();
                return;
            }
            Item::CropReset => {
                self.pad_crop_reset();
                return;
            }
            Item::CropCancel => {
                self.pad_crop_cancel();
                return;
            }
            Item::Pin | Item::Unpin => {
                if let (Some((i, _)), Some(p)) = (self.pad_selected_image(), &mut self.pad.pad) {
                    if let Some(to) = p.set_background(i, item == Item::Pin) {
                        self.pad.selection = vec![to];
                    }
                }
                self.pad_changed();
                return;
            }
            Item::Page(p) => {
                self.pad.popup = None;
                if p == self.pad.page {
                    self.pad_layout();
                } else {
                    self.pad_go(p);
                }
                return;
            }
            Item::NewPage => {
                self.pad.popup = None;
                self.pad_new_page(crate::scratchpad::Doc::new());
                self.pad_layout();
                return;
            }
            Item::DeletePage => {
                self.pad.popup = Some(Popup::DeletePage);
            }
            Item::ConfirmDeletePage => {
                self.pad_delete_page();
                return;
            }
            Item::Label | Item::Preview(_) => return,
        }
        self.pad_layout();
    }

    // ---------- Export ----------

    /// Formats the export writes: the choice picked in the popup, else the one the
    /// config's `export` starts with.
    fn pad_formats(&self) -> Vec<Format> {
        let raw = self
            .pad
            .formats
            .clone()
            .unwrap_or_else(|| self.cfg.scratchpad.export.clone());
        EXPORT_CHOICES[choice_of(&raw)].1.to_vec()
    }

    fn pad_export(&mut self) {
        let Some(pad) = &self.pad.pad else {
            return;
        };
        if self.pad.exporting || pad.doc.elements.is_empty() {
            return;
        }
        self.pad.exporting = true;
        self.pad_sync();
        // The page shown, or all pages.
        let docs: Vec<crate::scratchpad::Doc> = if self.pad.all_pages && self.pad_page_count() > 1 {
            self.pad
                .book()
                .map(|b| b.pages.into_iter().cloned().collect())
                .unwrap_or_default()
        } else {
            vec![pad.doc.clone()]
        };
        let cfg = self.cfg.scratchpad.clone();
        let formats = self.pad_formats();
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let dir = store::export_dir(&cfg.dir);
            let (stem, title) = store::timestamp();
            let exts: Vec<&str> = ["md", "svg", "pdf", "png"].to_vec();
            let stem = store::free_stem(&dir, &stem, &exts);
            let refs: Vec<&crate::scratchpad::Doc> = docs.iter().collect();
            let res = export::write_book(&refs, cfg.background.0, &formats, &dir, &stem, &title);
            let _ = tx.send(Msg::PadExported(res));
        });
    }

    pub(super) fn pad_exported(&mut self, res: Result<Vec<PathBuf>, String>) {
        self.pad.exporting = false;
        let text = match res {
            Ok(files) => {
                let first = files.first().map(|p| store::pretty(p)).unwrap_or_default();
                let mut more: Vec<String> = files
                    .iter()
                    .skip(1)
                    .filter_map(|p| p.extension().map(|e| format!(".{}", e.to_string_lossy())))
                    .collect();
                more.dedup();
                if more.is_empty() {
                    format!("Exported: {first}")
                } else {
                    format!("Exported: {first} (+ {})", more.join(", "))
                }
            }
            Err(e) => {
                eprintln!("Scratchpad export: {e}");
                self.pad_error(format!("Export failed: {e}"));
                self.pad_sync();
                return;
            }
        };
        self.pad_toast(text);
        self.pad_sync();
    }

    /// The whole note as PNG (as the export writes it) on the clipboard; the popup closes.
    fn pad_copy_picture(&mut self) {
        let Some(pad) = &self.pad.pad else {
            return;
        };
        if self.pad.copying || pad.doc.elements.is_empty() {
            return;
        }
        self.pad.copying = true;
        let doc = pad.doc.clone();
        let background = self.cfg.scratchpad.background.0;
        let tx = self.tx.clone();
        std::thread::spawn(move || {
            let res = export::png(&doc, background)
                .unwrap_or_else(|| Err("The scratchpad is empty.".into()))
                .and_then(clip::set_png);
            let _ = tx.send(Msg::PadCopied(res));
        });
        self.pad_layout();
    }

    pub(super) fn pad_copied(&mut self, res: Result<(), String>) {
        self.pad.copying = false;
        match res {
            Ok(()) => {
                if self.pad.popup == Some(Popup::Export) {
                    self.pad.popup = None;
                }
                self.pad_toast("Copied as picture: paste it anywhere.".into());
            }
            Err(e) => {
                eprintln!("Scratchpad copy: {e}");
                self.pad_error(format!("Copy as picture failed: {e}"));
            }
        }
        self.pad_layout();
    }

    /// Something failed: a warning card (stays until it fades out or is pushed away).
    pub(super) fn pad_error(&mut self, text: String) {
        self.warn_in(PAD_ERROR, Some(PAD_VIEW), &text, &text);
    }

    /// A short note that goes by itself (exported, how to type).
    fn pad_toast(&mut self, text: String) {
        self.set("pad-toast", Value::String(text.into()));
        self.pad.toast_until = Some(Instant::now() + TOAST);
        self.ticker.start();
    }

    /// Clock tick: a line held still becomes a shape; the message goes once its time is up.
    pub(super) fn pad_tick(&mut self, now: Instant) {
        let snap = self.pad.on && self.pad.tool == Tool::Pen && self.cfg.scratchpad.snap_shapes;
        if let Some(Live::Ink {
            points,
            moved,
            snapped: snapped @ None,
            ..
        }) = &mut self.pad.live
        {
            if snap && now.duration_since(*moved) >= HOLD {
                *snapped = ink::recognize(points);
                if snapped.is_some() {
                    self.pad_render();
                }
            }
        }
        if self.pad.toast_until.is_some_and(|t| now >= t) {
            self.pad.toast_until = None;
            self.set("pad-toast", Value::String("".into()));
        }
    }
}

/// A dashed white line with a dark edge, visible on any background.
fn dashed(pix: &mut Pixmap, path: &tiny_skia::Path, k: f32) {
    let id = tiny_skia::Transform::identity();
    let mut paint = tiny_skia::Paint::default();
    paint.set_color_rgba8(0, 0, 0, 140);
    let under = tiny_skia::Stroke {
        width: 3.5 * k,
        ..Default::default()
    };
    pix.stroke_path(path, &paint, &under, id, None);
    paint.set_color_rgba8(255, 255, 255, 230);
    let over = tiny_skia::Stroke {
        width: 1.5 * k,
        dash: tiny_skia::StrokeDash::new(vec![8.0 * k, 6.0 * k], 0.0),
        ..Default::default()
    };
    pix.stroke_path(path, &paint, &over, id, None);
}

/// The device pixels `e` covers under `ts`, within a canvas of `size`: x, y, w, h.
fn live_box(
    e: &Element,
    ts: tiny_skia::Transform,
    size: (u32, u32),
) -> Option<(u32, u32, u32, u32)> {
    let b = e.bounds();
    let mut x0 = f32::INFINITY;
    let mut y0 = f32::INFINITY;
    let mut x1 = f32::NEG_INFINITY;
    let mut y1 = f32::NEG_INFINITY;
    for (px, py) in [(b.x0, b.y0), (b.x1, b.y0), (b.x0, b.y1), (b.x1, b.y1)] {
        let mut p = [tiny_skia::Point::from_xy(px, py)];
        ts.map_points(&mut p);
        x0 = x0.min(p[0].x);
        y0 = y0.min(p[0].y);
        x1 = x1.max(p[0].x);
        y1 = y1.max(p[0].y);
    }
    // A pixel more on each side for antialiasing.
    let x0 = (x0.floor() - 2.0).clamp(0.0, size.0 as f32) as u32;
    let y0 = (y0.floor() - 2.0).clamp(0.0, size.1 as f32) as u32;
    let x1 = (x1.ceil() + 2.0).clamp(0.0, size.0 as f32) as u32;
    let y1 = (y1.ceil() + 2.0).clamp(0.0, size.1 as f32) as u32;
    (x1 > x0 && y1 > y0).then(|| (x0, y0, x1 - x0, y1 - y0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_box_covers_the_line_and_stays_on_the_canvas() {
        let e = Element::Stroke {
            points: vec![[10.0, 20.0], [50.0, 40.0]],
            color: [255, 255, 255, 255],
            width: 4.0,
            marker: false,
        };
        // Zoomed 2x, moved 100 right, 1.5 device pixels per logical one.
        let ts = tiny_skia::Transform::from_row(3.0, 0.0, 0.0, 3.0, 150.0, 0.0);
        let (x, y, w, h) = live_box(&e, ts, (1000, 1000)).unwrap();
        assert!(x <= 180 - 6 && y <= 60 - 6, "{x} {y}");
        assert!(x + w >= 300 + 6 && y + h >= 120 + 6, "{w} {h}");
        assert!(w < 150 && h < 90, "{w} {h}");
        // Cut at the canvas; nothing when it lies outside.
        let (x, y, w, h) = live_box(&e, ts, (200, 80)).unwrap();
        assert!(x + w <= 200 && y + h <= 80, "{x} {y} {w} {h}");
        let far = tiny_skia::Transform::from_translate(-5000.0, 0.0);
        assert_eq!(live_box(&e, far, (200, 80)), None);
    }
}
