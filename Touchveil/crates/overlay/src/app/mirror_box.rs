//! Dialog box that asks which monitor to mirror, when the tray's "Open mirror" is used while
//! none is set. The answer goes into config.toml as `[mirror] output`, then the mirror opens.

use super::config_box::BoxButton;
use super::{Overlay, Target};
use crate::layout::Rect;
use crate::link::send_to_daemon;
use crate::{config, outputs};
use touchveil_common::{ToDaemon, Trigger};

/// Buttons next to each other.
const PER_ROW: usize = 3;

/// Part of the box under a finger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hit {
    Close,
    /// Monitor `n` of the list.
    Pick(usize),
    Elsewhere,
}

#[derive(Default)]
pub(super) struct MirrorBox {
    on: bool,
    /// The overlay opened for the box, and closes with it.
    direct: bool,
    monitors: Vec<String>,
    /// Why there is nothing to pick, or why the pick was not saved.
    error: Option<String>,
    pressed: Option<Hit>,
    buttons: Vec<(Hit, Rect)>,
}

impl MirrorBox {
    pub fn shown(&self) -> bool {
        self.on
    }

    pub fn hit(&self, x: f32, y: f32) -> Hit {
        self.buttons
            .iter()
            .find(|(_, r)| r.contains(x, y))
            .map_or(Hit::Elsewhere, |(h, _)| *h)
    }
}

impl Overlay {
    /// `direct`: the overlay was opened for this.
    pub(super) fn mirror_box_open(&mut self, direct: bool) {
        let (monitors, error) = match outputs::names() {
            Ok(mut names) => {
                names.retain(|n| *n != self.monitor);
                let none = names
                    .is_empty()
                    .then(|| "No other monitor is connected.".to_string());
                (names, none)
            }
            Err(e) => (Vec::new(), Some(e)),
        };
        self.mirror_box = MirrorBox {
            on: true,
            direct,
            monitors,
            error,
            ..Default::default()
        };
        self.mirror_box_draw();
    }

    pub(super) fn mirror_box_close(&mut self) {
        if self.mirror_box.on {
            self.mirror_box = MirrorBox::default();
            self.box_hide();
        }
    }

    pub(super) fn mirror_box_press(&mut self, hit: Option<Hit>) {
        if self.mirror_box.pressed != hit {
            self.mirror_box.pressed = hit;
            self.mirror_box_draw();
        }
    }

    pub(super) fn mirror_box_up(&mut self, hit: Hit, x: f32, y: f32) {
        self.mirror_box_press(None);
        if self.mirror_box.hit(x, y) != hit {
            return;
        }
        let direct = self.mirror_box.direct;
        match hit {
            Hit::Elsewhere => return,
            Hit::Close => {
                self.mirror_box_close();
                if direct {
                    send_to_daemon(&self.writer, ToDaemon::Close);
                }
            }
            Hit::Pick(i) => {
                let Some(output) = self.mirror_box.monitors.get(i).cloned() else {
                    return;
                };
                match self.mirror_box_save(&output) {
                    Ok(()) => {
                        self.mirror_box_close();
                        self.open_mirror(direct, None);
                    }
                    Err(e) => {
                        eprintln!("Mirror not set up: {e}");
                        self.mirror_box.monitors.clear();
                        self.mirror_box.error = Some(format!("The config was not changed: {e}"));
                        self.mirror_box_draw();
                    }
                }
            }
        }
        // Another finger may still hold a button that is gone now.
        for t in self.touches.values_mut() {
            t.target = Target::None;
        }
    }

    fn mirror_box_save(&mut self, output: &str) -> Result<(), String> {
        let path = self.watched.path.as_ref().ok_or("no config.toml found")?;
        config::save_mirror_output(path, output)?;
        self.reload();
        match self.cfg.mirror.output {
            Some(_) => Ok(()),
            None => Err("it could not be read again".into()),
        }
    }

    /// Writes the box into the Slint properties, if it is shown.
    pub(super) fn mirror_box_draw(&mut self) {
        let b = &self.mirror_box;
        if !b.on {
            return;
        }
        let button = |hit, label: &str, active| BoxButton {
            hit,
            label: label.into(),
            active,
            pressed: b.pressed == Some(hit),
        };
        let picks: Vec<_> = b
            .monitors
            .iter()
            .enumerate()
            .map(|(i, name)| (Hit::Pick(i), name))
            .collect();
        let mut rows: Vec<Vec<BoxButton<Hit>>> = picks
            .chunks(PER_ROW)
            .map(|c| c.iter().map(|(h, name)| button(*h, name, true)).collect())
            .collect();
        let (title, text) = match &b.error {
            Some(e) => {
                rows.push(vec![button(Hit::Close, "OK", true)]);
                ("Mirror", e.clone())
            }
            None => {
                rows.push(vec![button(Hit::Close, "Cancel", false)]);
                let m = &self.cfg.mirror;
                let gesture = if m.trigger == Trigger::Edge {
                    let edge = m.edge.unwrap_or(self.cfg.gesture.edge.opposite());
                    let fingers = match m.fingers.unwrap_or(self.cfg.gesture.fingers) {
                        0 | 1 => "one finger".to_string(),
                        n => format!("{n} fingers"),
                    };
                    format!(
                        " From then on, a swipe in from the {edge} with {fingers} opens it too."
                    )
                } else {
                    String::new()
                };
                (
                    "Which monitor should the mirror show?",
                    format!("It is saved in config.toml ([mirror] output).{gesture}"),
                )
            }
        };
        self.mirror_box.buttons = self.box_draw(title, &text, &rows);
    }
}
