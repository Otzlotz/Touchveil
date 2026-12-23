//! Screenshots into the scratchpad: `touchveil-overlay --screenshot` (a hotkey), the tray
//! or the picture popup take a picture of a monitor; it becomes a new page with the
//! picture pinned as its background, and the scratchpad opens on it.

use super::{Popup, PAD_VIEW};
use crate::app::{Msg, Overlay};
use crate::link::send_to_daemon;
use crate::scratchpad::images::{self, Stored};
use crate::scratchpad::{store, Doc, Element};
use std::time::Duration;
use touchveil_common::ToDaemon;

/// Warning when a screenshot failed while the scratchpad is not shown.
const SHOT_WARNING: &str = "screenshot";
/// Extra time after the overlay faded out before its monitor is captured.
const HIDE_MARGIN: Duration = Duration::from_millis(200);

impl Overlay {
    /// Takes a screenshot of `output` (else `[scratchpad] screenshot_output`). If that is
    /// the overlay's own monitor and the overlay is open, it closes first, so that it is
    /// not in the picture.
    pub(crate) fn screenshot(&mut self, output: Option<String>) {
        if self.pad.shooting {
            return;
        }
        let want = output.unwrap_or_else(|| self.cfg.scratchpad.screenshot_output.clone());
        let output = match want.as_str() {
            "touch" => Ok(self.monitor.clone()),
            "focused" => crate::screenshot::focused_output(),
            o => Ok(o.to_string()),
        };
        let output = match output {
            Ok(o) => o,
            Err(e) => return self.shot_failed(e),
        };
        let hide = self.open && output == self.monitor;
        let wait = if hide {
            send_to_daemon(&self.writer, ToDaemon::Close);
            self.close();
            Duration::from_millis(u64::from(self.cfg.theme.animation_ms)) + HIDE_MARGIN
        } else {
            Duration::ZERO
        };
        self.pad.shooting = true;
        let c = &self.cfg.scratchpad;
        let cursor = c.screenshot_cursor;
        let keep =
            (!c.screenshot_dir.trim().is_empty()).then(|| store::user_path(&c.screenshot_dir));
        let transform = self.cfg.mirror.transform;
        let tx = self.tx.clone();
        eprintln!("Screenshot of {output}");
        std::thread::spawn(move || {
            std::thread::sleep(wait);
            let res = crate::screenshot::take(&output, cursor, transform, keep)
                .and_then(|png| images::store(&png));
            let _ = tx.send(Msg::PadShot(res));
        });
    }

    fn shot_failed(&mut self, e: String) {
        eprintln!("Screenshot: {e}");
        let text = format!("Screenshot failed:\n{e}");
        if self.pad.on {
            self.warn_in(SHOT_WARNING, Some(PAD_VIEW), &text, &text);
        } else {
            self.warn(SHOT_WARNING, &text);
        }
    }

    /// The screenshot is stored next to the note: a new page with it as its background,
    /// fitted between the toolbar and the page bar, and the scratchpad opens there.
    pub(crate) fn pad_shot(&mut self, res: Result<Stored, String>) {
        self.pad.shooting = false;
        let st = match res {
            Ok(st) => st,
            Err(e) => return self.shot_failed(e),
        };
        self.pad_load();
        // The size is only known for sure once the overlay was shown.
        self.relayout();
        let (w, h) = self.size;
        let close = self.layout.mirror_close;
        let gap = self.cfg.theme.gap.max(8.0);
        // Free area of the screen (the toolbar and the page bar are as tall as ✕).
        let top = (close.y + close.h + gap).max(gap);
        let bottom = (h - close.h - 2.0 * gap).max(top + 1.0);
        let (aw, ah) = ((w - 2.0 * gap).max(1.0), bottom - top);
        let k = (aw / st.size[0].max(1.0)).min(ah / st.size[1].max(1.0));
        let (pw, ph) = (st.size[0] * k, st.size[1] * k);
        let mut doc = Doc::new();
        doc.elements.push(Element::Image {
            at: [(w - pw) / 2.0, top + (ah - ph) / 2.0],
            w: pw,
            h: ph,
            file: st.file,
            background: true,
            crop: None,
        });
        self.pad_new_page(doc);
        if !self.open {
            send_to_daemon(&self.writer, ToDaemon::OpenPad);
        } else if !self.pad.on {
            self.open_pad(false);
        } else {
            self.pad.popup = None;
            self.pad_layout();
        }
    }

    /// The picture popup's "Screenshot" button: the popup closes first.
    pub(super) fn pad_screenshot_button(&mut self) {
        if self.pad.popup == Some(Popup::Tool(super::Tool::Image)) {
            self.pad.popup = None;
            self.pad_layout();
        }
        self.screenshot(None);
    }
}
