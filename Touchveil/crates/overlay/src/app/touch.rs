//! Touch interaction: hit testing and what touching down, dragging and lifting do.

use super::{Overlay, Target, Touch};
use crate::config::{AppOutside, Kind};
use layer_shika::slint_interpreter::Value;

impl Overlay {
    /// Normalized coordinates from the daemon -> window coordinates in logical pixels.
    pub(super) fn to_window(&self, x: f32, y: f32) -> (f32, f32) {
        (x * self.size.0, y * self.size.1)
    }

    pub(super) fn target_at(&self, x: f32, y: f32) -> Target {
        // Warnings lie above everything else.
        if let Some(h) = self.warn_hit(x, y) {
            return Target::Warn(h);
        }
        if self.config_box.shown() {
            return Target::ConfigBox(self.config_box.hit(x, y));
        }
        if self.mirror_box.shown() {
            return Target::MirrorBox(self.mirror_box.hit(x, y));
        }
        // Then the box that asks for a touch app.
        if self.tapps.asking() {
            return Target::TappAsk(self.tapp_hit(x, y));
        }
        if self.sw.on() {
            return self.sw_target(x, y);
        }
        if self.pad.on {
            return self.pad_target(x, y);
        }
        if self.ws.on {
            return self.ws_target(x, y);
        }
        if self.st.on {
            return self.st_target(x, y);
        }
        if self.vol.on {
            return self.vol_target(x, y);
        }
        if self.tapps.panel_over() {
            return self.panel_target(x, y);
        }
        if self.st_app_shown() {
            // Widgets and buttons over the touch app, else the picture.
            return self.sov_target(x, y).unwrap_or(Target::Mirror);
        }
        if self.mirror_on {
            return if let Some(i) = self.ws_menu_at(x, y) {
                Target::WsMenu(i)
            } else if self.layout.mirror_close.contains(x, y) {
                Target::MirrorClose
            } else if self.switch_button_shown() && self.layout.mirror_switch.contains(x, y) {
                Target::MirrorSwitch
            } else if self.left_button_shown() && self.left_button().contains(x, y) {
                Target::MirrorLeft
            } else {
                Target::Mirror
            };
        }
        self.panel_target(x, y)
    }

    /// What a finger on the panel or next to it hits.
    fn panel_target(&self, x: f32, y: f32) -> Target {
        if self.editing() {
            return self.edit_target(x, y);
        }
        if !self.layout.panel.contains(x, y) {
            if self.tapps.panel_over() {
                return match self.cfg.streams.panel_outside {
                    AppOutside::Close => Target::Outside,
                    AppOutside::App => self.sov_target(x, y).unwrap_or(Target::Mirror),
                };
            }
            return if self.cfg.overlay.tap_outside_closes {
                Target::Outside
            } else {
                Target::None
            };
        }
        let (px, py) = self.layout.to_panel(x, y);
        if self.layout.close.is_some_and(|c| c.contains(px, py)) {
            return Target::Close;
        }
        if self.layout.edit.is_some_and(|c| c.contains(px, py)) {
            return Target::Edit;
        }
        if self.tapps.panel_over() && self.layout.leave.is_some_and(|c| c.contains(px, py)) {
            return Target::LeaveApp;
        }
        match self.layout.widget_at(px, py) {
            // Displays are not interactive; the panel can be pushed away from there.
            Some(i)
                if matches!(
                    self.cfg.widget[i].kind,
                    Kind::Display { .. } | Kind::Graph { .. }
                ) =>
            {
                Target::Panel { start: (x, y) }
            }
            Some(i) if self.states[i].pressed_by.is_none() => Target::Widget(i),
            Some(_) => Target::None,
            None => Target::Panel { start: (x, y) },
        }
    }

    pub(super) fn touch_down(&mut self, slot: u32, x: f32, y: f32) {
        let mut target = self.target_at(x, y);
        // Every finger counts for the gestures that leave a touch app.
        self.tapp_edge_down(slot, x, y);
        if self.pad.on {
            // Before the touch is stored: a second finger looks for the first one.
            target = self.pad_down(slot, x, y, target);
        } else if target == Target::Mirror && self.st_app_shown() {
            // A touch app: the finger is the program's (nothing zooms), unless it misses
            // the picture.
            target = if self.st_input_down(slot, x, y) {
                Target::StApp
            } else {
                Target::None
            };
        } else if target == Target::Mirror && self.st_input_down(slot, x, y) {
            target = Target::StApp;
        }
        match target {
            Target::Widget(i) => {
                self.wstate_mut(i).pressed_by = Some(slot);
                let px = self.wpoint(i, x, y).0;
                match self.widget(i).kind {
                    Kind::Slider { .. } => self.slider_set(i, px),
                    Kind::Volume {
                        mode: crate::config::VolumeMode::Master,
                    } => self.vol_widget_set(i, px),
                    Kind::Switch { .. } => self.wstate_mut(i).pick = self.switch_segment(i, px),
                    _ => {}
                }
                self.sync(i);
            }
            Target::AppButton(id) => self.app_button_down(slot, id),
            Target::Close => self.set("close-pressed", Value::Bool(true)),
            Target::Edit => self.set("edit-pressed", Value::Bool(true)),
            Target::LeaveApp => self.set("leave-pressed", Value::Bool(true)),
            Target::Editor(hit) => self.edit_down(hit, x, y),
            Target::MirrorClose => self.set("mclose-pressed", Value::Bool(true)),
            Target::MirrorSwitch => self.set("mswitch-pressed", Value::Bool(true)),
            Target::MirrorLeft => self.set("mleft-pressed", Value::Bool(true)),
            Target::WsMenu(i) => self.ws_menu_press(Some(i)),
            Target::WsTab(i) => self.ws_tab_press(Some(i)),
            Target::WsGrid { .. } => self.ws_down(x, y),
            Target::StGrid { .. } => self.st_down(x, y),
            Target::Vol(hit) => self.vol_down(slot, hit, x, y),
            Target::Warn(h) => self.warn_down(h, x, y),
            Target::AppsGrid { .. } => self.apps_down(x, y),
            Target::Apps(hit) => self.apps_press(Some(hit)),
            Target::TappAsk(hit) => self.tapp_down(hit),
            Target::ConfigBox(hit) => self.config_box_press(Some(hit)),
            Target::MirrorBox(hit) => self.mirror_box_press(Some(hit)),
            Target::Switcher { .. } => self.sw_down(x, y),
            _ => {}
        }
        // Touching anything else closes the live view's monitor menu.
        if !matches!(target, Target::WsMenu(_) | Target::MirrorSwitch) {
            self.ws_close_menu();
        }
        self.touches.insert(slot, Touch { x, y, target });
        if target == Target::Mirror {
            // Any finger on the picture catches it if it is still moving.
            self.stop_motion();
            self.pinch_start();
        }
        if matches!(target, Target::AppsGrid { .. }) {
            self.apps_pinch_start();
        }
    }

    pub(super) fn touch_move(&mut self, slot: u32, x: f32, y: f32) {
        let Some(t) = self.touches.get_mut(&slot) else {
            return;
        };
        (t.x, t.y) = (x, y);
        let target = t.target;
        // The panel gesture and the switcher's on a touch app take all fingers back.
        if self.tapp_edge_move() {
            return;
        }
        let (px, py) = self.layout.to_panel(x, y);
        match target {
            Target::Widget(i) => {
                let (px, py) = self.wpoint(i, x, y);
                self.widget_move(slot, i, px, py);
            }
            Target::AppButton(id) => self.app_button_move(slot, id, x, y),
            Target::Close => {
                let inside = self.layout.close.is_some_and(|c| c.contains(px, py));
                self.set("close-pressed", Value::Bool(inside));
            }
            Target::Edit => {
                let inside = self.layout.edit.is_some_and(|c| c.contains(px, py));
                self.set("edit-pressed", Value::Bool(inside));
            }
            Target::LeaveApp => {
                let inside = self.layout.leave.is_some_and(|c| c.contains(px, py));
                self.set("leave-pressed", Value::Bool(inside));
            }
            Target::Editor(hit) => self.edit_move(hit, x, y),
            // Panel follows the finger back to the edge.
            Target::Panel { start } => {
                let out = self.layout.pushed_out(start, (x, y));
                self.move_panel(1.0 - out as f64, true);
            }
            Target::MirrorClose => {
                let inside = self.layout.mirror_close.contains(x, y);
                self.set("mclose-pressed", Value::Bool(inside));
            }
            Target::MirrorSwitch => {
                let inside = self.layout.mirror_switch.contains(x, y);
                self.set("mswitch-pressed", Value::Bool(inside));
            }
            Target::MirrorLeft => {
                let inside = self.left_button().contains(x, y);
                self.set("mleft-pressed", Value::Bool(inside));
            }
            Target::WsMenu(i) => {
                let inside = self.ws_menu_rect(i).contains(x, y);
                self.ws_menu_press(inside.then_some(i));
            }
            Target::WsTab(i) => {
                let inside = self.ws_tab_contains(i, x, y);
                self.ws_tab_press(inside.then_some(i));
            }
            Target::WsGrid { .. } => self.ws_move(slot, x, y),
            Target::StGrid { .. } => self.st_move(slot, x, y),
            Target::Vol(_) => self.vol_move(slot, x, y),
            Target::AppsGrid { .. } => self.apps_move(slot, x, y),
            Target::Apps(hit) => self.apps_hit_move(hit, x, y),
            Target::Mirror => self.pinch_move(),
            Target::StApp => self.st_input_move(slot, x, y),
            Target::PadButton(_) | Target::PadItem(_) | Target::PadCanvas | Target::PadPick => {
                self.pad_move(slot, x, y, target)
            }
            Target::Warn(h) => self.warn_move(h, x, y),
            Target::TappAsk(hit) => self.tapp_move(hit, x, y),
            Target::ConfigBox(hit) => {
                let inside = self.config_box.hit(x, y) == hit;
                self.config_box_press(inside.then_some(hit));
            }
            Target::MirrorBox(hit) => {
                let inside = self.mirror_box.hit(x, y) == hit;
                self.mirror_box_press(inside.then_some(hit));
            }
            Target::Switcher { .. } => self.sw_move(slot, x, y),
            Target::Outside | Target::None => {}
        }
    }

    pub(super) fn touch_up(&mut self, slot: u32) {
        self.st_input_lifting(slot);
        self.tapp_edge_up(slot);
        let Some(t) = self.touches.remove(&slot) else {
            return;
        };
        let (px, py) = self.layout.to_panel(t.x, t.y);
        match t.target {
            Target::Widget(i) => {
                let inside = self.wstate(i).pressed_by == Some(slot);
                self.wstate_mut(i).pressed_by = None;
                if inside {
                    self.activate(i);
                }
                self.wstate_mut(i).pick = None;
                self.sync(i);
            }
            Target::AppButton(id) => self.app_button_up(slot, id),
            Target::Close => {
                self.set("close-pressed", Value::Bool(false));
                if self.layout.close.is_some_and(|c| c.contains(px, py)) {
                    self.close_panel();
                }
            }
            Target::Edit => {
                self.set("edit-pressed", Value::Bool(false));
                if self.layout.edit.is_some_and(|c| c.contains(px, py)) {
                    self.edit_start();
                }
            }
            Target::LeaveApp => {
                self.set("leave-pressed", Value::Bool(false));
                if self.layout.leave.is_some_and(|c| c.contains(px, py)) {
                    self.leave_app();
                }
            }
            Target::Editor(hit) => self.edit_up(hit, t.x, t.y),
            Target::MirrorClose => {
                self.set("mclose-pressed", Value::Bool(false));
                if self.layout.mirror_close.contains(t.x, t.y) {
                    if self.vol.on {
                        self.vol_close_button();
                    } else {
                        self.leave_fullscreen();
                    }
                }
            }
            Target::Outside if !self.layout.panel.contains(t.x, t.y) => {
                self.close_panel();
            }
            Target::Panel { start } => {
                if self.layout.pushed_out(start, (t.x, t.y)) >= self.cfg.overlay.swipe_close {
                    self.close_panel();
                } else {
                    self.move_panel(1.0, false); // snap back
                }
            }
            Target::MirrorSwitch => {
                self.set("mswitch-pressed", Value::Bool(false));
                if self.layout.mirror_switch.contains(t.x, t.y) {
                    if self.st.live.is_some() {
                        self.st_toggle_pause();
                    } else if self.ws.live.is_some() {
                        self.ws_toggle_menu();
                    } else {
                        self.switch_mirror(1);
                    }
                }
            }
            Target::MirrorLeft => {
                self.set("mleft-pressed", Value::Bool(false));
                if self.left_button().contains(t.x, t.y) {
                    self.mirror_left();
                }
            }
            Target::WsMenu(i) => {
                self.ws_menu_press(None);
                if self.ws_menu_rect(i).contains(t.x, t.y) {
                    self.ws_menu_pick(i);
                }
            }
            Target::WsTab(i) => self.ws_tab_up(i, t.x, t.y),
            target @ Target::WsGrid { .. } => self.ws_up(target, t.x, t.y),
            target @ Target::StGrid { .. } => self.st_up(target, t.x, t.y),
            Target::Vol(_) => self.vol_up(slot, t.x, t.y),
            target @ Target::AppsGrid { .. } => self.apps_up(slot, target, t.x, t.y),
            Target::Apps(hit) => self.apps_hit_up(hit, t.x, t.y),
            Target::Mirror => self.pinch_end(slot),
            Target::StApp => self.st_input_up(slot),
            Target::PadButton(_) | Target::PadItem(_) | Target::PadCanvas | Target::PadPick => {
                self.pad_up(slot, t.x, t.y, t.target)
            }
            Target::Warn(h) => self.warn_up(h, t.x, t.y),
            Target::TappAsk(hit) => self.tapp_up(hit, t.x, t.y),
            Target::ConfigBox(hit) => self.config_box_up(hit, t.x, t.y),
            Target::MirrorBox(hit) => self.mirror_box_up(hit, t.x, t.y),
            target @ Target::Switcher { .. } => self.sw_up(target, t.x, t.y),
            Target::Outside | Target::None => {}
        }
    }

    /// A finger pressing widget `i` moved to px, py (in the widget's coordinates).
    fn widget_move(&mut self, slot: u32, i: usize, px: f32, py: f32) {
        match self.widget(i).kind {
            Kind::Slider { .. } => self.slider_set(i, px),
            Kind::Volume {
                mode: crate::config::VolumeMode::Master,
            } => self.vol_widget_set(i, px),
            Kind::Button { .. }
            | Kind::Toggle { .. }
            | Kind::Mirror { .. }
            | Kind::Workspaces { .. }
            | Kind::Windows { .. }
            | Kind::Scratchpad { .. }
            | Kind::Apps { .. }
            | Kind::Streams { .. }
            | Kind::Touchapps { .. }
            | Kind::Volume { .. }
            | Kind::Stream { .. } => {
                let inside = self.wrect(i).contains(px, py);
                if inside != self.wstate_mut(i).pressed_by.is_some() {
                    self.wstate_mut(i).pressed_by = inside.then_some(slot);
                    self.sync(i);
                }
            }
            Kind::Switch { .. } => {
                // Sliding along the bar picks the segment under the finger.
                let inside = self.wrect(i).contains(px, py);
                let pick = self.switch_segment(i, px);
                let s = self.wstate_mut(i);
                if inside != s.pressed_by.is_some() || pick != s.pick {
                    s.pressed_by = inside.then_some(slot);
                    s.pick = pick;
                    self.sync(i);
                }
            }
            Kind::Display { .. } | Kind::Graph { .. } => {}
        }
    }

    pub(super) fn release_all(&mut self) {
        self.st_input_end();
        self.sov_release();
        self.tapp_release();
        self.config_box_press(None);
        self.mirror_box_press(None);
        self.sw_release();
        self.touches.clear();
        self.pinch = None;
        self.stop_motion();
        self.swipe = None;
        for i in 0..self.states.len() {
            if self.states[i].pressed_by.take().is_some() {
                self.sync(i);
            }
        }
        self.set("close-pressed", Value::Bool(false));
        self.set("edit-pressed", Value::Bool(false));
        self.set("leave-pressed", Value::Bool(false));
        self.edit_release();
        self.set("mclose-pressed", Value::Bool(false));
        self.set("mswitch-pressed", Value::Bool(false));
        self.set("mleft-pressed", Value::Bool(false));
        self.ws_release();
        self.st_release();
        self.vol_release();
        self.pad_release();
        self.warn_release();
        self.apps_release();
    }
}
