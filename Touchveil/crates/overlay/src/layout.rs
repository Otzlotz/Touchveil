//! Geometry in logical pixels: panel, header, grid cells, hit testing.
//! Slint only draws what is computed here, so that picture and hits match.

use crate::config::{Config, Widget};
use touchveil_common::Side;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }

    /// Larger by `d` on every side.
    pub fn inflate(self, d: f32) -> Rect {
        Rect {
            x: self.x - d,
            y: self.y - d,
            w: self.w + 2.0 * d,
            h: self.h + 2.0 * d,
        }
    }
}

/// `panel` is in window coordinates, everything else relative to the panel (0,0 = its top-left corner).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    /// Panel in the open state.
    pub panel: Rect,
    /// Offset of the panel in the closed state (off screen).
    pub slide: (f32, f32),
    pub side: Side,
    pub header_h: f32,
    pub close: Option<Rect>,
    /// Button that opens the layout editor, left of the close button.
    pub edit: Option<Rect>,
    /// "Leave app" at the start of the header while the panel lies over a touch app;
    /// `None` without a header or room for it.
    pub leave: Option<Rect>,
    /// Area of the widget grid.
    pub area: Rect,
    /// The layout editor's sheet: beside the panel if the screen has room there, else in a
    /// part of the grid's area.
    pub sheet: Rect,
    /// The grid's area while the sheet is open, never below it (see `open_sheet`).
    pub sheet_grid: Rect,
    /// Size of one grid cell (without the gap).
    pub cell: (f32, f32),
    pub gap: f32,
    pub widgets: Vec<Rect>,
    /// Close button of the mirror view, in window coordinates (top right).
    pub mirror_close: Rect,
    /// Switch button of the mirror view, left of the close button.
    pub mirror_switch: Rect,
    /// Left of the switch button: opens the workspace overview, or goes back to it.
    pub mirror_left: Rect,
    /// The same when the switch button is not shown (left of the close button).
    pub mirror_left_alone: Rect,
}

/// Minimum size of the panel so that widgets stay usable.
const MIN_PANEL: f32 = 320.0;

/// Where the layout editor's sheet goes, and the grid's area while it is open (panel
/// coordinates). `area` is the grid's usual area.
fn sheet_places(
    side: Side,
    panel: Rect,
    area: Rect,
    win: (f32, f32),
    font: f32,
    gap: f32,
) -> (Rect, Rect) {
    let margin = gap.max(12.0);
    match side {
        Side::Right | Side::Left => {
            let room = win.0 - panel.w - 2.0 * margin;
            if room >= font * 17.0 {
                let w = room.min(font * 34.0);
                let x = if side == Side::Right {
                    -margin - w
                } else {
                    panel.w + margin
                };
                let h = (panel.h - 2.0 * margin).max(0.0);
                return (Rect { x, y: margin, w, h }, area);
            }
        }
        Side::Top | Side::Bottom => {
            let room = win.1 - panel.h - 2.0 * margin;
            if room >= font * 14.0 {
                let w = (panel.w - 2.0 * margin).max(0.0).min(font * 46.0);
                let h = room.min(font * 34.0);
                let y = if side == Side::Bottom {
                    -margin - h
                } else {
                    panel.h + margin
                };
                let x = (panel.w - w) / 2.0;
                return (Rect { x, y, w, h }, area);
            }
        }
    }
    // No room beside the panel: the two share the grid's area.
    if area.w > area.h {
        let w = (area.w * 0.42).clamp(
            (font * 17.0).min(area.w * 0.6),
            (font * 34.0).max(area.w * 0.42),
        );
        let grid_w = (area.w - w - margin).max(0.0);
        // On the inner side, where it also is when it fits beside the panel.
        let left = side == Side::Right;
        let sheet = Rect {
            x: if left {
                area.x
            } else {
                area.x + grid_w + margin
            },
            w,
            ..area
        };
        let grid = Rect {
            x: if left { area.x + w + margin } else { area.x },
            w: grid_w,
            ..area
        };
        (sheet, grid)
    } else {
        let h = area.h * 0.55;
        let grid_h = (area.h - h - margin).max(0.0);
        let sheet = Rect {
            y: area.y + grid_h + margin,
            h,
            ..area
        };
        (sheet, Rect { h: grid_h, ..area })
    }
}

impl Layout {
    pub fn compute(cfg: &Config, win_w: f32, win_h: f32) -> Self {
        let t = &cfg.theme;
        let pad = t.padding.max(0.0);
        let gap = t.gap.max(0.0);
        let side = cfg.gesture.edge.side();
        let size = |total: f32| (total * cfg.overlay.size).max(MIN_PANEL.min(total));
        let (panel, slide) = match side {
            Side::Right => {
                let w = size(win_w);
                (
                    Rect {
                        x: win_w - w,
                        y: 0.0,
                        w,
                        h: win_h,
                    },
                    (w, 0.0),
                )
            }
            Side::Left => {
                let w = size(win_w);
                (
                    Rect {
                        x: 0.0,
                        y: 0.0,
                        w,
                        h: win_h,
                    },
                    (-w, 0.0),
                )
            }
            Side::Top => {
                let h = size(win_h);
                (
                    Rect {
                        x: 0.0,
                        y: 0.0,
                        w: win_w,
                        h,
                    },
                    (0.0, -h),
                )
            }
            Side::Bottom => {
                let h = size(win_h);
                (
                    Rect {
                        x: 0.0,
                        y: win_h - h,
                        w: win_w,
                        h,
                    },
                    (0.0, h),
                )
            }
        };
        let (panel_w, panel_h) = (panel.w, panel.h);

        let has_header =
            cfg.overlay.close_button || cfg.overlay.edit_button || !cfg.overlay.title.is_empty();
        let header_h = if has_header {
            (t.font_size * 3.0).max(64.0)
        } else {
            0.0
        };
        let close = cfg.overlay.close_button.then(|| {
            let h = header_h;
            let w = (h * 2.0).min(panel_w - 2.0 * pad);
            Rect {
                x: panel_w - pad - w,
                y: pad,
                w,
                h,
            }
        });

        let edit = cfg.overlay.edit_button.then(|| {
            let w = header_h;
            let right = close.map_or(panel_w - pad, |c| c.x - gap);
            Rect {
                x: (right - w).max(pad),
                y: pad,
                w,
                h: header_h,
            }
        });

        let leave = {
            let right = edit.or(close).map_or(panel_w - pad, |r| r.x - gap);
            let w = (right - pad).min(t.font_size * 7.0);
            (has_header && w >= t.font_size * 4.0).then_some(Rect {
                x: pad,
                y: pad,
                w,
                h: header_h,
            })
        };

        let top = pad + if has_header { header_h + gap } else { 0.0 };
        let area = Rect {
            x: pad,
            y: top,
            w: (panel_w - 2.0 * pad).max(0.0),
            h: (panel_h - top - pad).max(0.0),
        };
        let (sheet, sheet_grid) = sheet_places(side, panel, area, (win_w, win_h), t.font_size, gap);

        let mirror_close = {
            let h = (t.font_size * 3.0).max(64.0);
            let w = (h * 2.0).min(win_w - 2.0 * pad).max(0.0);
            Rect {
                x: win_w - pad - w,
                y: pad,
                w,
                h,
            }
        };

        let mirror_switch = {
            let c = mirror_close;
            let w = (c.h * 4.0).min(c.x - pad - gap).max(0.0);
            Rect {
                x: c.x - gap - w,
                y: c.y,
                w,
                h: c.h,
            }
        };

        let left_of = |r: Rect| {
            let w = (r.h * 1.5).min(r.x - pad - gap).max(0.0);
            Rect {
                x: r.x - gap - w,
                y: r.y,
                w,
                h: r.h,
            }
        };

        let mut l = Self {
            panel,
            slide,
            side,
            header_h,
            close,
            edit,
            leave,
            area,
            sheet,
            sheet_grid,
            cell: (0.0, 0.0),
            gap,
            widgets: Vec::new(),
            mirror_close,
            mirror_switch,
            mirror_left: left_of(mirror_switch),
            mirror_left_alone: left_of(mirror_close),
        };
        l.fill_grid(cfg);
        l
    }

    /// Lays out the cells and widgets in `area`.
    fn fill_grid(&mut self, cfg: &Config) {
        let (cols, rows) = (cfg.grid.columns as f32, cfg.grid.rows as f32);
        let (area, gap) = (self.area, self.gap);
        self.cell = (
            ((area.w - gap * (cols - 1.0)) / cols).max(0.0),
            ((area.h - gap * (rows - 1.0)) / rows).max(0.0),
        );
        self.widgets = cfg
            .widget
            .iter()
            .map(|w: &Widget| self.place(w.col, w.row, w.w, w.h))
            .collect();
    }

    /// Makes room for the layout editor's sheet: the whole grid stays visible next to it.
    pub fn open_sheet(&mut self, cfg: &Config) {
        self.area = self.sheet_grid;
        self.fill_grid(cfg);
    }

    /// Window coordinates -> panel coordinates (open panel).
    pub fn to_panel(&self, x: f32, y: f32) -> (f32, f32) {
        (x - self.panel.x, y - self.panel.y)
    }

    /// How far a finger has pushed the panel from `start` to `cur` back towards the edge,
    /// as a fraction of the panel size (0 = not at all, 1 = all the way out).
    pub fn pushed_out(&self, start: (f32, f32), cur: (f32, f32)) -> f32 {
        let (dx, dy) = (cur.0 - start.0, cur.1 - start.1);
        let (d, extent) = match self.side {
            Side::Right => (dx, self.panel.w),
            Side::Left => (-dx, self.panel.w),
            Side::Top => (-dy, self.panel.h),
            Side::Bottom => (dy, self.panel.h),
        };
        (d / extent.max(1.0)).clamp(0.0, 1.0)
    }

    /// Where a grid place lies (panel coordinates).
    pub fn place(&self, col: u32, row: u32, w: u32, h: u32) -> Rect {
        let (c, r) = ((col.max(1) - 1) as f32, (row.max(1) - 1) as f32);
        let (sw, sh) = (w.max(1) as f32, h.max(1) as f32);
        let (cw, ch) = self.cell;
        Rect {
            x: self.area.x + c * (cw + self.gap),
            y: self.area.y + r * (ch + self.gap),
            w: sw * cw + (sw - 1.0) * self.gap,
            h: sh * ch + (sh - 1.0) * self.gap,
        }
    }

    /// Widget under a point (panel coordinates). Ones defined later lie on top.
    pub fn widget_at(&self, x: f32, y: f32) -> Option<usize> {
        self.widgets.iter().rposition(|r| r.contains(x, y))
    }
}

/// Tiles of the workspace overview, in window coordinates (already scrolled).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WsGrid {
    /// The scrolling area below the header.
    pub area: Rect,
    /// Each tile (its picture, with the name on it).
    pub tiles: Vec<Rect>,
    /// How far the tiles can be scrolled.
    pub max_scroll: f32,
    /// The tabs in the header: workspaces, windows.
    pub tabs: [Rect; 2],
}

impl WsGrid {
    /// `n` tiles in `columns` columns below the mirror's buttons; pictures are `aspect`
    /// (height / width) of their width.
    pub fn compute(
        cfg: &Config,
        l: &Layout,
        win: (f32, f32),
        n: usize,
        columns: u32,
        aspect: f32,
        scroll: f32,
    ) -> Self {
        let t = &cfg.theme;
        let (pad, gap) = (t.padding.max(0.0), t.gap.max(0.0));
        let top = l.mirror_close.y + l.mirror_close.h + gap;
        let area = Rect {
            x: pad,
            y: top,
            w: (win.0 - 2.0 * pad).max(0.0),
            h: (win.1 - top - pad).max(0.0),
        };
        let cols = columns.max(1) as f32;
        let w = ((area.w - gap * (cols - 1.0)) / cols).max(1.0);
        let img_h = w * aspect.clamp(0.1, 4.0);
        let pitch = img_h + gap;
        let rows = n.div_ceil(cols as usize) as f32;
        let content = (rows * pitch - gap).max(0.0);
        let max_scroll = (content - area.h).max(0.0);
        let scroll = scroll.clamp(0.0, max_scroll);
        let tiles = (0..n)
            .map(|i| {
                let (c, r) = ((i % cols as usize) as f32, (i / cols as usize) as f32);
                Rect {
                    x: area.x + c * (w + gap),
                    y: area.y + r * pitch - scroll,
                    w,
                    h: img_h,
                }
            })
            .collect();
        // Two tabs from the left edge.
        let c = l.mirror_close;
        let tab_w = ((c.x - pad - 2.0 * gap) / 2.0).min(c.h * 3.2).max(0.0);
        let tab = |i: f32| Rect {
            x: pad + i * (tab_w + gap),
            y: c.y,
            w: tab_w,
            h: c.h,
        };
        Self {
            area,
            tiles,
            max_scroll,
            tabs: [tab(0.0), tab(1.0)],
        }
    }

    /// Tab under a point.
    pub fn tab_at(&self, x: f32, y: f32) -> Option<usize> {
        self.tabs.iter().position(|r| r.contains(x, y))
    }

    /// Tile under a point.
    pub fn tile_at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.area.contains(x, y) {
            return None;
        }
        self.tiles.iter().position(|r| r.contains(x, y))
    }

    /// Whether the tile can be seen (or is about to be, one row away).
    pub fn near_view(&self, i: usize) -> bool {
        self.tiles.get(i).is_some_and(|r| {
            let margin = r.h;
            r.y + r.h >= self.area.y - margin && r.y <= self.area.y + self.area.h + margin
        })
    }
}

/// The app gallery: the selected app on the left (the stage), the icons in rows that
/// scroll sideways, + and - on the right, filter chips in the header. A view of its own,
/// in the frame of the overview but without its tabs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppGrid {
    pub stage: Rect,
    /// "Start" at the bottom of the stage.
    pub start: Rect,
    /// The panel behind the icons and their scroll bar: as high as the stage and level
    /// with it, so the two read as parallel blocks.
    pub field: Rect,
    /// The icons' scrolling area (inside `field`).
    pub area: Rect,
    /// Each app's cell (icon with its name below), scrolled.
    pub tiles: Vec<Rect>,
    /// Width and height of a cell.
    pub cell: f32,
    pub max_scroll: f32,
    pub plus: Rect,
    pub minus: Rect,
    /// Between + and -: the number of rows.
    pub rows_label: Rect,
    /// Filter chips (as many as fit).
    pub chips: Vec<Rect>,
    /// Scroll bar below the icons: the part of the list that is shown (one continuous
    /// list, no pages). Empty when everything fits.
    pub bar: Rect,
    /// "Done" while editing the folders: at the top of the column of + and -.
    pub done: Rect,
    /// An open folder: its window around the icons, and its name at the top.
    pub panel: Rect,
    pub title: Rect,
}

impl AppGrid {
    /// `ws`: the overview's grid (header, area below). `chips`: the length of
    /// each chip's label in characters.
    pub fn compute(
        cfg: &Config,
        l: &Layout,
        ws: &WsGrid,
        n: usize,
        rows: u32,
        scroll: f32,
        chips: &[usize],
    ) -> Self {
        let t = &cfg.theme;
        let gap = t.gap.max(0.0);
        let c = l.mirror_close;
        let a = ws.area;
        let stage_w = (a.h * 0.9).min(a.w * 0.3).max(0.0);
        let stage = Rect { w: stage_w, ..a };
        let start_w = (stage_w * 0.7).max(c.w.min(stage_w));
        // Inside the stage, the same inset from its bottom as from its sides.
        let start = Rect {
            x: stage.x + (stage_w - start_w) / 2.0,
            y: stage.y + stage.h - c.h - (stage_w - start_w) / 2.0,
            w: start_w,
            h: c.h,
        };
        let side_x = a.x + a.w - c.w;
        let mid = a.y + a.h / 2.0;
        let button = |y: f32| Rect {
            x: side_x,
            y,
            w: c.w,
            h: c.h,
        };
        let plus = button(mid - 1.5 * c.h);
        let done = button(a.y);
        let minus = button(mid + 0.5 * c.h);
        let rows_label = button(mid - 0.5 * c.h);
        let dots_h = (t.font_size * 0.8).max(12.0);
        // Same top and bottom as the stage, a gap on either side.
        let field = Rect {
            x: stage.x + stage.w + gap,
            y: a.y,
            w: (side_x - 2.0 * gap - stage.x - stage.w).max(1.0),
            h: a.h,
        };
        let inset = gap.min(field.w / 4.0).min(field.h / 4.0);
        let area = Rect {
            x: field.x + inset,
            y: field.y + inset,
            w: (field.w - 2.0 * inset).max(1.0),
            h: (field.h - 2.0 * inset - dots_h).max(1.0),
        };
        let rows = rows.max(1);
        let cell = area.h / rows as f32;
        let cols = n.div_ceil(rows as usize);
        let content = cols as f32 * cell;
        let max_scroll = (content - area.w).max(0.0);
        let scroll = scroll.clamp(0.0, max_scroll);
        let tiles = (0..n)
            .map(|i| {
                let (col, row) = ((i / rows as usize) as f32, (i % rows as usize) as f32);
                Rect {
                    x: area.x + col * cell - scroll,
                    y: area.y + row * cell,
                    w: cell,
                    h: cell,
                }
            })
            .collect();
        let bar = if max_scroll > 0.0 {
            let w = (area.w * area.w / content).max(dots_h * 2.0).min(area.w);
            Rect {
                x: area.x + (area.w - w) * scroll / max_scroll,
                y: area.y + area.h + dots_h * 0.35,
                w,
                h: dots_h * 0.3,
            }
        } else {
            Rect::default()
        };
        // Chips from the left edge, up to the close button.
        let mut chip_rects = Vec::new();
        let mut x = t.padding.max(0.0);
        for &len in chips {
            // Labels are drawn at 0.8 of the font size; about 0.6 of that per character.
            let w = len as f32 * t.font_size * 0.48 + 1.3 * t.font_size;
            if x + w > c.x - gap {
                break;
            }
            chip_rects.push(Rect {
                x,
                y: c.y + c.h * 0.15,
                w,
                h: c.h * 0.7,
            });
            x += w + gap;
        }
        // The folder's window: from the row of the chips (where its name goes) down to
        // the bottom of the icons' panel, as wide as it.
        let panel = Rect {
            x: field.x,
            y: c.y,
            w: field.w,
            h: field.y + field.h - c.y,
        };
        let title = Rect {
            x: area.x,
            y: c.y + c.h * 0.1,
            w: area.w,
            h: c.h * 0.8,
        };
        Self {
            stage,
            start,
            field,
            area,
            tiles,
            cell,
            max_scroll,
            plus,
            minus,
            rows_label,
            chips: chip_rects,
            bar,
            done,
            panel,
            title,
        }
    }

    /// The "-" at the top left corner of tile `i`'s icon (as drawn in `overlay.slint`),
    /// with some room around it for a finger.
    pub fn badge(&self, i: usize) -> Option<Rect> {
        let r = self.tiles.get(i)?;
        let icon = self.cell * 0.62;
        let b = icon * 0.32;
        let (x, y) = (
            r.x + (self.cell - icon) / 2.0 - b * 0.3,
            r.y + self.cell * 0.06 - b * 0.3,
        );
        let m = b * 0.4;
        Some(Rect {
            x: x - m,
            y: y - m,
            w: b + 2.0 * m,
            h: b + 2.0 * m,
        })
    }

    /// App under a point.
    pub fn tile_at(&self, x: f32, y: f32) -> Option<usize> {
        if !self.area.contains(x, y) {
            return None;
        }
        self.tiles.iter().position(|r| r.contains(x, y))
    }

    pub fn chip_at(&self, x: f32, y: f32) -> Option<usize> {
        self.chips.iter().position(|r| r.contains(x, y))
    }

    /// Whether the cell can be seen (or is one column away).
    pub fn near_view(&self, i: usize) -> bool {
        self.tiles.get(i).is_some_and(|r| {
            r.x + r.w >= self.area.x - r.w && r.x <= self.area.x + self.area.w + r.w
        })
    }
}

/// The question on which workspace to start an app: a box in the middle with a button per
/// workspace (and one for a new workspace), wrapped into rows, and "Cancel".
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Picker {
    pub frame: Rect,
    pub title: Rect,
    pub entries: Vec<Rect>,
    pub cancel: Rect,
}

impl Picker {
    pub fn compute(cfg: &Config, l: &Layout, win: (f32, f32), n: usize) -> Self {
        let t = &cfg.theme;
        let (pad, gap) = (t.padding.max(8.0), t.gap.max(0.0));
        let c = l.mirror_close;
        let (bw, bh) = (c.h * 3.6, c.h * 1.3);
        let max_w = (win.0 * 0.85).max(bw + 2.0 * pad);
        let per_row = (((max_w - 2.0 * pad + gap) / (bw + gap)).floor() as usize).max(1);
        let per_row = per_row.min(n.max(1));
        let rows = n.div_ceil(per_row).max(1);
        // Wide enough for the title even with one choice.
        let w = (per_row as f32 * (bw + gap) - gap + 2.0 * pad).max((c.h * 7.0).min(max_w));
        let h = pad + c.h + gap + rows as f32 * (bh + gap) + c.h + pad;
        let frame = Rect {
            x: (win.0 - w) / 2.0,
            y: ((win.1 - h) / 2.0).max(0.0),
            w,
            h,
        };
        let title = Rect {
            x: frame.x + pad,
            y: frame.y + pad,
            w: w - 2.0 * pad,
            h: c.h,
        };
        let top = title.y + title.h + gap;
        let entries = (0..n)
            .map(|i| Rect {
                x: frame.x + pad + (i % per_row) as f32 * (bw + gap),
                y: top + (i / per_row) as f32 * (bh + gap),
                w: bw,
                h: bh,
            })
            .collect();
        let cancel_w = c.h * 3.0;
        let cancel = Rect {
            x: frame.x + w - pad - cancel_w,
            y: frame.y + h - pad - c.h,
            w: cancel_w,
            h: c.h,
        };
        Self {
            frame,
            title,
            entries,
            cancel,
        }
    }

    pub fn entry_at(&self, x: f32, y: f32) -> Option<usize> {
        self.entries.iter().position(|r| r.contains(x, y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use touchveil_common::Edge;

    fn cfg(widgets: &str) -> Config {
        Config::parse(&format!(
            "[overlay]\nsize = 0.5\nclose_button = false\nedit_button = false\ntitle = \"\"\n[theme]\npadding = 10\ngap = 10\n[grid]\ncolumns = 2\nrows = 2\n{widgets}"
        ))
        .unwrap()
    }

    #[test]
    fn the_editor_sheet_never_covers_the_grid() {
        let apart = |a: &Rect, b: &Rect| {
            a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y
        };
        for edge in [Edge::Right, Edge::Left, Edge::Top, Edge::Bottom] {
            for size in [0.2, 0.45, 0.6, 0.8, 1.0] {
                for (w, h) in [(1280.0, 800.0), (2560.0, 720.0), (800.0, 1280.0)] {
                    let mut c = cfg("[[widget]]\ntype=\"button\"\nexec=\"x\"\ncol=2\nrow=2\n");
                    c.gesture.edge = edge;
                    c.overlay.size = size;
                    let mut l = Layout::compute(&c, w, h);
                    let full = l.area;
                    l.open_sheet(&c);
                    let at = format!("{edge:?} {size} {w}x{h}: {l:?}");
                    assert!(apart(&l.sheet, &l.area), "{at}");
                    assert!(l.sheet.w >= 150.0 && l.sheet.h >= 60.0, "{at}");
                    assert!(l.cell.0 > 0.0 && l.cell.1 > 0.0, "{at}");
                    // On the screen, and the grid keeps its size if the sheet is outside.
                    let (x, y) = (l.sheet.x + l.panel.x, l.sheet.y + l.panel.y);
                    assert!(x >= 0.0 && x + l.sheet.w <= w + 0.1, "{at}");
                    assert!(y >= 0.0 && y + l.sheet.h <= h + 0.1, "{at}");
                    let panel = Rect {
                        x: 0.0,
                        y: 0.0,
                        ..l.panel
                    };
                    assert_eq!(apart(&l.sheet, &panel), l.area == full, "{at}");
                }
            }
        }
    }

    #[test]
    fn spans_cover_cells_and_gaps() {
        let c = cfg(
            "[[widget]]\ntype=\"button\"\nexec=\"x\"\ncol=1\nrow=1\nw=2\n\
             [[widget]]\ntype=\"button\"\nexec=\"x\"\ncol=2\nrow=2\n",
        );
        // Panel 500 wide: area 480x580, cells 235x285
        let l = Layout::compute(&c, 1000.0, 600.0);
        assert_eq!(
            l.panel,
            Rect {
                x: 500.0,
                y: 0.0,
                w: 500.0,
                h: 600.0
            }
        );
        assert_eq!(
            l.widgets[0],
            Rect {
                x: 10.0,
                y: 10.0,
                w: 480.0,
                h: 285.0
            }
        );
        assert_eq!(
            l.widgets[1],
            Rect {
                x: 255.0,
                y: 305.0,
                w: 235.0,
                h: 285.0
            }
        );
        assert_eq!(l.widget_at(400.0, 100.0), Some(0));
        assert_eq!(l.widget_at(300.0, 400.0), Some(1));
        assert_eq!(l.widget_at(100.0, 400.0), None);
    }

    #[test]
    fn workspace_tiles_fill_rows_and_scroll() {
        let mut c = cfg("");
        c.theme.font_size = 20.0; // label 36 high
        c.workspaces.columns = 2;
        let l = Layout::compute(&c, 1000.0, 600.0);
        // Header: the close button is 64 high at y 10, tiles start at 84.
        let g = WsGrid::compute(&c, &l, (1000.0, 600.0), 5, 2, 0.5, 0.0);
        assert_eq!(
            g.area,
            Rect {
                x: 10.0,
                y: 84.0,
                w: 980.0,
                h: 506.0
            }
        );
        // Width (980 - 10) / 2 = 485, picture 242.5 high, row pitch 242.5 + 10.
        assert_eq!(
            g.tiles[1],
            Rect {
                x: 505.0,
                y: 84.0,
                w: 485.0,
                h: 242.5
            }
        );
        assert_eq!(g.tiles[2].y, 84.0 + 252.5);
        // Three rows: 3 * 252.5 - 10 = 747.5 of content in 506.
        assert_eq!(g.max_scroll, 747.5 - 506.0);
        assert_eq!(g.tile_at(600.0, 100.0), Some(1));
        assert_eq!(g.tile_at(600.0, 84.0 + 240.0), Some(1)); // on its name (bottom)
        assert_eq!(g.tile_at(600.0, 84.0 + 247.0), None); // in the gap
        assert_eq!(g.tile_at(600.0, 50.0), None); // header
        assert!(g.near_view(4));
        // Tabs in the header, left of the close button (at x 862).
        // Each 3.2 times the button height (64 * 3.2 = 204.8).
        let tab = |x| Rect {
            x,
            y: 10.0,
            w: 204.8,
            h: 64.0,
        };
        assert_eq!(g.tabs, [tab(10.0), tab(224.8)]);
        assert_eq!(g.tab_at(300.0, 40.0), Some(1));
        assert_eq!(g.tab_at(500.0, 40.0), None);
        assert_eq!(g.tab_at(700.0, 40.0), None);

        // Scrolled to the end (more is clamped): the last row ends at the bottom.
        let g = WsGrid::compute(&c, &l, (1000.0, 600.0), 5, 2, 0.5, 9999.0);
        let last = g.tiles[4];
        assert_eq!(last.y + last.h, 590.0);
        assert_eq!(g.tile_at(100.0, 100.0), Some(2)); // the second row moved up
        assert!(!g.near_view(0) || g.tiles[0].y < g.area.y);
    }

    #[test]
    fn mirror_left_button_sits_left_of_the_others() {
        let l = Layout::compute(&cfg(""), 1000.0, 600.0);
        assert_eq!(l.mirror_left.x + l.mirror_left.w + 10.0, l.mirror_switch.x);
        assert_eq!(
            l.mirror_left_alone.x + l.mirror_left_alone.w + 10.0,
            l.mirror_close.x
        );
        assert_eq!(l.mirror_left.h, l.mirror_close.h);
    }

    #[test]
    fn narrow_screen_gets_minimum_panel_width() {
        let l = Layout::compute(&cfg(""), 400.0, 300.0);
        assert_eq!(
            l.panel,
            Rect {
                x: 80.0,
                y: 0.0,
                w: 320.0,
                h: 300.0
            }
        );
    }

    #[test]
    fn edit_button_sits_left_of_close() {
        let c = Config::parse("[overlay]\nsize = 0.5\n").unwrap();
        let l = Layout::compute(&c, 1000.0, 600.0);
        let (close, edit) = (l.close.unwrap(), l.edit.unwrap());
        assert_eq!(edit.y, close.y);
        assert_eq!(edit.h, l.header_h);
        assert_eq!(edit.x + edit.w + l.gap, close.x);
        // Alone, it takes the corner; and it alone makes a header.
        let c = Config::parse("[overlay]\nclose_button = false\ntitle = \"\"\n").unwrap();
        let l = Layout::compute(&c, 1000.0, 600.0);
        let edit = l.edit.unwrap();
        assert!(l.header_h > 0.0);
        assert_eq!(edit.x + edit.w, l.panel.w - c.theme.padding);
        // "Leave app" is at the other end of the header, without touching the buttons.
        let leave = l.leave.unwrap();
        assert!(leave.x == c.theme.padding && leave.x + leave.w < edit.x);
        // Places in the grid match the widgets' rectangles.
        let c = cfg("[[widget]]\ntype=\"button\"\nexec=\"x\"\ncol=1\nrow=1\nw=2\n");
        let l = Layout::compute(&c, 1000.0, 600.0);
        assert_eq!(l.place(1, 1, 2, 1), l.widgets[0]);
        assert!(l.edit.is_none() && l.leave.is_none());
    }

    #[test]
    fn panel_follows_chosen_side() {
        let mut c = cfg("[[widget]]\ntype=\"button\"\nexec=\"x\"\ncol=1\nrow=1\n");
        c.gesture.edge = touchveil_common::Edge::Bottom;
        let l = Layout::compute(&c, 1000.0, 1000.0);
        assert_eq!(
            l.panel,
            Rect {
                x: 0.0,
                y: 500.0,
                w: 1000.0,
                h: 500.0
            }
        );
        assert_eq!(l.slide, (0.0, 500.0));
        // Grid fills the panel: cell 485 x 235
        assert_eq!(
            l.widgets[0],
            Rect {
                x: 10.0,
                y: 10.0,
                w: 485.0,
                h: 235.0
            }
        );
        // Pushing down closes, pushing up does not
        assert_eq!(l.pushed_out((500.0, 600.0), (500.0, 850.0)), 0.5);
        assert_eq!(l.pushed_out((500.0, 600.0), (500.0, 500.0)), 0.0);

        c.gesture.edge = touchveil_common::Edge::TopLeft;
        let l = Layout::compute(&c, 1000.0, 1000.0);
        assert_eq!(
            l.panel,
            Rect {
                x: 0.0,
                y: 0.0,
                w: 500.0,
                h: 1000.0
            }
        );
        assert_eq!(l.slide, (-500.0, 0.0));
    }

    #[test]
    fn app_grid_scrolls_sideways() {
        let c = cfg("");
        let l = Layout::compute(&c, 1000.0, 600.0);
        let ws = WsGrid::compute(&c, &l, (1000.0, 600.0), 0, 3, 0.5, 0.0);
        // 10 apps in 2 rows: 5 columns.
        let g = AppGrid::compute(&c, &l, &ws, 10, 2, 0.0, &[3, 3, 200]);
        // Stage: 0.9 * 506 = 455.4 or 0.3 * 980 = 294 wide.
        assert_eq!(g.stage.w, 294.0);
        assert_eq!(g.area.x, 10.0 + 294.0 + 20.0);
        let cell = g.area.h / 2.0;
        assert_eq!(g.cell, cell);
        // Column-major: the second app is below the first.
        assert_eq!(g.tiles[1].x, g.tiles[0].x);
        assert_eq!(g.tiles[1].y, g.tiles[0].y + cell);
        assert_eq!(g.tiles[2].x, g.tiles[0].x + cell);
        assert_eq!(g.max_scroll, (5.0 * cell - g.area.w).max(0.0));
        assert_eq!(g.tile_at(g.area.x + 5.0, g.area.y + cell + 5.0), Some(1));
        assert_eq!(g.tile_at(g.stage.x + 5.0, g.area.y + 5.0), None);
        // + above -, on the right; start at the bottom of the stage.
        assert!(g.plus.y < g.minus.y && g.plus.x > g.area.x + g.area.w);
        // "Start" inside the stage, inset from its bottom as from its sides.
        let inset = g.start.x - g.stage.x;
        assert!((g.start.y + g.start.h + inset - (g.stage.y + g.stage.h)).abs() < 0.01);
        // The icons' panel is level with the stage, the icons and the bar inside it.
        assert_eq!(g.field.y, g.stage.y);
        assert_eq!(g.field.h, g.stage.h);
        assert!(g.area.y > g.field.y && g.area.x > g.field.x);
        assert!(g.area.y + g.area.h < g.field.y + g.field.h);
        // The third chip does not fit before the close button.
        assert_eq!(g.chips.len(), 2);
        // No tabs in the gallery: the chips start at the left edge.
        assert_eq!(g.chips[0].x, 10.0);
        // Scrolled to the end: the last column ends at the area's right edge.
        let end = AppGrid::compute(&c, &l, &ws, 10, 2, 1e9, &[]);
        let last = end.tiles[9];
        assert!((last.x + last.w - (end.area.x + end.area.w)).abs() < 0.01);
        // The scroll bar's thumb ends at the right then, and starts at the left unscrolled.
        assert!((end.bar.x + end.bar.w - (end.area.x + end.area.w)).abs() < 0.01);
        assert_eq!(g.bar.x, g.area.x);
        assert!(g.bar.w < g.area.w);
    }

    #[test]
    fn picker_wraps_its_choices() {
        let c = cfg("");
        let l = Layout::compute(&c, 1000.0, 600.0);
        let p = Picker::compute(&c, &l, (1000.0, 600.0), 5);
        // Buttons 3.6 * 64 = 230.4 wide: three fit in 85 % of 1000.
        assert_eq!(p.entries[3].y, p.entries[0].y + p.entries[0].h + 10.0);
        assert_eq!(p.entries[3].x, p.entries[0].x);
        assert_eq!(
            p.entry_at(p.entries[4].x + 1.0, p.entries[4].y + 1.0),
            Some(4)
        );
        assert!(p.frame.contains(p.cancel.x, p.cancel.y));
        assert!((p.frame.x + p.frame.w / 2.0 - 500.0).abs() < 0.01);
    }
}
