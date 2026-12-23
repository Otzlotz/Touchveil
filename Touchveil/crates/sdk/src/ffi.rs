//! The C interface (`include/touchveil.h`). Every function takes a surface made by
//! `tv_open` (or NULL, which they refuse) and never unwinds into the caller.

use crate::{Button, Event, Options, Surface};
use std::cell::RefCell;
use std::ffi::{c_char, c_int, CStr, CString};
use std::time::Duration;

/// Version of this interface: bumped when functions are added (never changed).
pub const TV_VERSION: u32 = 4;

/// `tv_open` flag: ask to be shown.
pub const TV_ASK: u32 = 1;
/// `tv_open` flag: a GPU surface (`tv_acquire_buffer`, `tv_submit_buffer`).
pub const TV_GPU: u32 = 2;

/// `tv_set_button` flag: a toggle button.
pub const TV_BUTTON_TOGGLE: u32 = 1;
/// `tv_set_button` flag: a toggle that starts switched on.
pub const TV_BUTTON_ON: u32 = 2;

#[repr(C)]
pub struct TvBuffer {
    pub id: u32,
    pub fd: c_int,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub offset: u32,
    pub fourcc: u32,
    pub modifier: u64,
}

#[repr(C)]
pub struct TvEvent {
    /// `TV_EVENT_*`.
    pub kind: c_int,
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub width: u32,
    pub height: u32,
}

const NONE: c_int = 0;
const HELLO: c_int = 1;
const SHOWN: c_int = 2;
const HIDDEN: c_int = 3;
const DOWN: c_int = 4;
const MOVE: c_int = 5;
const UP: c_int = 6;
const CANCEL: c_int = 7;
const BUTTON_DOWN: c_int = 8;
const BUTTON_UP: c_int = 9;
const BUTTON_CANCEL: c_int = 10;
const BUTTON_TOGGLE: c_int = 11;

impl From<Option<Event>> for TvEvent {
    fn from(ev: Option<Event>) -> Self {
        let mut out = TvEvent {
            kind: NONE,
            id: 0,
            x: 0.0,
            y: 0.0,
            width: 0,
            height: 0,
        };
        match ev {
            None => {}
            Some(Event::Hello { width, height }) => {
                out.kind = HELLO;
                out.width = width;
                out.height = height;
            }
            Some(Event::Shown) => out.kind = SHOWN,
            Some(Event::Hidden) => out.kind = HIDDEN,
            Some(Event::Down { id, x, y }) => (out.kind, out.id, out.x, out.y) = (DOWN, id, x, y),
            Some(Event::Move { id, x, y }) => (out.kind, out.id, out.x, out.y) = (MOVE, id, x, y),
            Some(Event::Up { id }) => (out.kind, out.id) = (UP, id),
            Some(Event::Cancel { id }) => (out.kind, out.id) = (CANCEL, id),
            Some(Event::ButtonDown { id }) => (out.kind, out.id) = (BUTTON_DOWN, id),
            Some(Event::ButtonUp { id }) => (out.kind, out.id) = (BUTTON_UP, id),
            Some(Event::ButtonCancel { id }) => (out.kind, out.id) = (BUTTON_CANCEL, id),
            Some(Event::ButtonToggle { id, on }) => {
                (out.kind, out.id, out.x) = (BUTTON_TOGGLE, id, f32::from(u8::from(on)))
            }
        }
        out
    }
}

thread_local! {
    static LAST_ERROR: RefCell<CString> = RefCell::new(CString::default());
}

fn set_error(e: impl std::fmt::Display) {
    let text = CString::new(e.to_string().replace('\0', " ")).unwrap_or_default();
    LAST_ERROR.with(|l| *l.borrow_mut() = text);
}

/// Runs `f`, turning a panic into an error instead of unwinding into C. Needs a build
/// whose panics unwind: `--profile sdk`, not `--release` (see the workspace's Cargo.toml).
fn guard<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|_| {
        set_error("internal error (panic)");
        fallback
    })
}

/// # Safety
/// `title` is NULL or a NUL-terminated UTF-8 string.
#[no_mangle]
pub unsafe extern "C" fn tv_open(
    title: *const c_char,
    width: u32,
    height: u32,
    flags: u32,
) -> *mut Surface {
    guard(std::ptr::null_mut(), || {
        let title = if title.is_null() {
            "Touch app".to_string()
        } else {
            CStr::from_ptr(title).to_string_lossy().into_owned()
        };
        let opts = Options::new(&title, width, height)
            .ask(flags & TV_ASK != 0)
            .gpu(flags & TV_GPU != 0);
        match Surface::open(&opts) {
            Ok(s) => Box::into_raw(Box::new(s)),
            Err(e) => {
                set_error(e);
                std::ptr::null_mut()
            }
        }
    })
}

/// # Safety
/// `surface` comes from `tv_open`; `pixels` points to at least
/// `stride * (height - 1) + width * 4` bytes.
#[no_mangle]
pub unsafe extern "C" fn tv_submit_rgba(
    surface: *mut Surface,
    pixels: *const u8,
    stride: u32,
) -> c_int {
    guard(-1, || {
        let Some(s) = surface.as_ref() else {
            set_error("surface is NULL");
            return -1;
        };
        if pixels.is_null() {
            set_error("pixels is NULL");
            return -1;
        }
        let row = s.width() as usize * 4;
        let len = (stride as usize).max(row) * (s.height() as usize - 1) + row;
        let data = std::slice::from_raw_parts(pixels, len);
        match s.submit_rgba(data, stride as usize) {
            Ok(()) => 0,
            Err(e) => {
                set_error(e);
                -1
            }
        }
    })
}

/// # Safety
/// `surface` comes from `tv_open`; `out` points to a `tv_buffer`.
#[no_mangle]
pub unsafe extern "C" fn tv_acquire_buffer(surface: *mut Surface, out: *mut TvBuffer) -> c_int {
    guard(-1, || {
        let (Some(s), false) = (surface.as_ref(), out.is_null()) else {
            set_error("surface or buffer is NULL");
            return -1;
        };
        match s.acquire_buffer() {
            Ok(Some(b)) => {
                out.write(TvBuffer {
                    id: b.id,
                    fd: b.fd,
                    width: b.width,
                    height: b.height,
                    stride: b.stride,
                    offset: b.offset,
                    fourcc: b.fourcc,
                    modifier: b.modifier,
                });
                1
            }
            Ok(None) => 0,
            Err(e) => {
                set_error(e);
                -1
            }
        }
    })
}

/// # Safety
/// `surface` comes from `tv_open`.
#[no_mangle]
pub unsafe extern "C" fn tv_submit_buffer(surface: *mut Surface, id: u32) -> c_int {
    guard(-1, || {
        let Some(s) = surface.as_ref() else {
            set_error("surface is NULL");
            return -1;
        };
        match s.submit_buffer(id) {
            Ok(()) => 0,
            Err(e) => {
                set_error(e);
                -1
            }
        }
    })
}

/// # Safety
/// `surface` comes from `tv_open`; `out` points to a `tv_event`.
#[no_mangle]
pub unsafe extern "C" fn tv_poll_event(surface: *mut Surface, out: *mut TvEvent) -> c_int {
    guard(-1, || {
        let (Some(s), false) = (surface.as_ref(), out.is_null()) else {
            set_error("surface or event is NULL");
            return -1;
        };
        let ev = s.poll_event();
        let got = ev.is_some() as c_int;
        out.write(ev.into());
        got
    })
}

/// # Safety
/// As `tv_poll_event`. `timeout_ms` < 0 waits until there is an event.
#[no_mangle]
pub unsafe extern "C" fn tv_wait_event(
    surface: *mut Surface,
    out: *mut TvEvent,
    timeout_ms: i32,
) -> c_int {
    guard(-1, || {
        let (Some(s), false) = (surface.as_ref(), out.is_null()) else {
            set_error("surface or event is NULL");
            return -1;
        };
        let timeout = (timeout_ms >= 0).then(|| Duration::from_millis(timeout_ms as u64));
        let ev = s.wait_event(timeout);
        let got = ev.is_some() as c_int;
        out.write(ev.into());
        got
    })
}

/// # Safety
/// `surface` comes from `tv_open` (or is NULL).
#[no_mangle]
pub unsafe extern "C" fn tv_is_shown(surface: *mut Surface) -> c_int {
    guard(0, || {
        surface.as_ref().is_some_and(|s| s.is_shown()) as c_int
    })
}

/// # Safety
/// `surface` comes from `tv_open` (or is NULL).
#[no_mangle]
pub unsafe extern "C" fn tv_is_connected(surface: *mut Surface) -> c_int {
    guard(0, || {
        surface.as_ref().is_some_and(|s| s.is_connected()) as c_int
    })
}

/// # Safety
/// `surface` comes from `tv_open` (or is NULL).
#[no_mangle]
pub unsafe extern "C" fn tv_protocol_version(surface: *mut Surface) -> u32 {
    guard(0, || {
        surface
            .as_ref()
            .and_then(|s| s.protocol_version())
            .unwrap_or(0)
    })
}

/// # Safety
/// `surface` comes from `tv_open` (or is NULL) and is not used afterwards.
#[no_mangle]
pub unsafe extern "C" fn tv_close(surface: *mut Surface) {
    guard((), || {
        if !surface.is_null() {
            drop(Box::from_raw(surface));
        }
    })
}

/// Turns a `Result` into 0 / -1 (with the error kept for `tv_last_error`).
fn status(r: Result<(), crate::Error>) -> c_int {
    match r {
        Ok(()) => 0,
        Err(e) => {
            set_error(e);
            -1
        }
    }
}

/// # Safety
/// `surface` comes from `tv_open`; `label` is NULL or a NUL-terminated UTF-8 string.
#[no_mangle]
pub unsafe extern "C" fn tv_set_button(
    surface: *mut Surface,
    id: u32,
    label: *const c_char,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    flags: u32,
) -> c_int {
    guard(-1, || {
        let Some(s) = surface.as_ref() else {
            set_error("surface is NULL");
            return -1;
        };
        let label = if label.is_null() {
            String::new()
        } else {
            CStr::from_ptr(label).to_string_lossy().into_owned()
        };
        let b = Button {
            label,
            rect: [x, y, w, h],
            toggle: flags & TV_BUTTON_TOGGLE != 0,
            on: flags & TV_BUTTON_ON != 0,
        };
        status(s.set_button(id, &b))
    })
}

/// # Safety
/// `surface` comes from `tv_open`.
#[no_mangle]
pub unsafe extern "C" fn tv_set_button_on(surface: *mut Surface, id: u32, on: c_int) -> c_int {
    guard(-1, || {
        let Some(s) = surface.as_ref() else {
            set_error("surface is NULL");
            return -1;
        };
        status(s.set_button_on(id, on != 0))
    })
}

/// # Safety
/// `surface` comes from `tv_open`.
#[no_mangle]
pub unsafe extern "C" fn tv_remove_button(surface: *mut Surface, id: u32) -> c_int {
    guard(-1, || {
        let Some(s) = surface.as_ref() else {
            set_error("surface is NULL");
            return -1;
        };
        status(s.remove_button(id))
    })
}

/// What went wrong last on this thread (valid until the next call on it).
#[no_mangle]
pub extern "C" fn tv_last_error() -> *const c_char {
    LAST_ERROR.with(|l| l.borrow().as_ptr())
}

#[no_mangle]
pub extern "C" fn tv_version() -> u32 {
    TV_VERSION
}
