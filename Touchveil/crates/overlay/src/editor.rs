//! The overlay's layout editor without its UI: where the widgets lie in the grid, what may
//! go where, the grid size, the panel size and undo. `app/editor.rs` drives it by touch
//! and `config::save_layout` writes the result into the config file.

/// Place of a widget in the grid: column and row from 1, width and height in cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub col: u32,
    pub row: u32,
    pub w: u32,
    pub h: u32,
}

impl Place {
    fn right(&self) -> u32 {
        self.col + self.w - 1
    }

    fn bottom(&self) -> u32 {
        self.row + self.h - 1
    }

    pub fn overlaps(&self, o: &Place) -> bool {
        self.col <= o.right()
            && o.col <= self.right()
            && self.row <= o.bottom()
            && o.row <= self.bottom()
    }

    pub fn same_size(&self, o: &Place) -> bool {
        self.w == o.w && self.h == o.h
    }
}

/// Grid size the editor allows.
pub const GRID: std::ops::RangeInclusive<u32> = 1..=12;
/// Panel size the editor allows (fraction of the screen) and its step.
pub const SIZE_MIN: f32 = 0.2;
pub const SIZE_MAX: f32 = 1.0;
pub const SIZE_STEP: f32 = 0.05;

/// Everything the editor changes; one of these per undo step.
#[derive(Clone, Debug, PartialEq)]
pub struct State {
    /// Per widget of the config, in its order, then the new ones; `None`: deleted.
    pub places: Vec<Option<Place>>,
    /// The widget's table where it was changed or is new (same order as `places`);
    /// `None`: as in the file.
    pub data: Vec<Option<toml::Table>>,
    pub columns: u32,
    pub rows: u32,
    /// `[overlay] size`.
    pub size: f32,
}

/// What dropping a widget somewhere would do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drop {
    /// The cells are free.
    Free,
    /// Exactly on another widget of the same size: the two trade places.
    Swap(usize),
    /// Occupied or outside the grid: the widget goes back.
    Blocked,
}

pub struct Editor {
    state: State,
    first: State,
    undo: Vec<State>,
}

impl Editor {
    pub fn new(state: State) -> Self {
        Self {
            first: state.clone(),
            state,
            undo: Vec::new(),
        }
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    /// Anything differs from the start.
    pub fn changed(&self) -> bool {
        self.state != self.first
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn undo(&mut self) -> bool {
        match self.undo.pop() {
            Some(s) => {
                self.state = s;
                true
            }
            None => false,
        }
    }

    /// Number of undo steps so far; for `undo_to` and `squash`.
    pub fn steps(&self) -> usize {
        self.undo.len()
    }

    /// Takes back everything after the first `steps` steps.
    pub fn undo_to(&mut self, steps: usize) {
        if steps < self.undo.len() {
            self.state = self.undo.swap_remove(steps);
            self.undo.truncate(steps);
        }
    }

    /// Makes everything after the first `steps` steps a single one.
    pub fn squash(&mut self, steps: usize) {
        self.undo.truncate(steps + 1);
    }

    /// Applies `f` as one undo step, if it changes anything.
    fn step(&mut self, f: impl FnOnce(&mut State)) -> bool {
        let before = self.state.clone();
        f(&mut self.state);
        if self.state == before {
            return false;
        }
        self.undo.push(before);
        true
    }

    fn inside(&self, p: &Place) -> bool {
        p.col >= 1
            && p.row >= 1
            && p.w >= 1
            && p.h >= 1
            && p.right() <= self.state.columns
            && p.bottom() <= self.state.rows
    }

    /// Widgets other than `i` that `p` would overlap.
    fn others(&self, i: usize, p: &Place) -> Vec<usize> {
        self.state
            .places
            .iter()
            .enumerate()
            .filter(|&(j, q)| j != i && q.is_some_and(|q| q.overlaps(p)))
            .map(|(j, _)| j)
            .collect()
    }

    /// What putting widget `i` at `p` would do.
    pub fn drop_at(&self, i: usize, p: Place) -> Drop {
        let Some(Some(own)) = self.state.places.get(i) else {
            return Drop::Blocked;
        };
        if !self.inside(&p) {
            return Drop::Blocked;
        }
        match self.others(i, &p)[..] {
            [] => Drop::Free,
            [j] => {
                let q = self.state.places[j].unwrap();
                // Its old place must then be free for the other one.
                let back = Place {
                    col: own.col,
                    row: own.row,
                    ..q
                };
                if q == p && own.same_size(&q) && self.others(i, &back).iter().all(|&k| k == j) {
                    Drop::Swap(j)
                } else {
                    Drop::Blocked
                }
            }
            _ => Drop::Blocked,
        }
    }

    /// Moves (or resizes) widget `i` to `p` if `drop_at` allows it.
    pub fn put(&mut self, i: usize, p: Place) -> bool {
        match self.drop_at(i, p) {
            Drop::Blocked => false,
            Drop::Free => self.step(|s| s.places[i] = Some(p)),
            Drop::Swap(j) => self.step(|s| {
                let own = s.places[i].unwrap();
                s.places[j] = Some(Place {
                    col: own.col,
                    row: own.row,
                    ..s.places[j].unwrap()
                });
                s.places[i] = Some(p);
            }),
        }
    }

    /// Adds a widget at `p` (must be free); returns its index.
    pub fn add(&mut self, p: Place, data: toml::Table) -> Option<usize> {
        let i = self.state.places.len();
        let free = self.inside(&p) && self.others(i, &p).is_empty();
        free.then(|| {
            self.step(|s| {
                s.places.push(Some(p));
                s.data.push(Some(data));
            });
            i
        })
    }

    /// Replaces the table of widget `i` (one undo step if it differs).
    pub fn set_data(&mut self, i: usize, data: toml::Table) -> bool {
        i < self.state.data.len() && self.step(|s| s.data[i] = Some(data))
    }

    /// `p` is inside the grid and free, not counting widget `i` itself.
    fn fits(&self, i: usize, p: &Place) -> bool {
        self.inside(p) && self.others(i, p).is_empty()
    }

    /// The largest place up to `size` that starts at `cell` and is free for widget `i`.
    pub fn shrunk(&self, i: usize, (col, row): (u32, u32), size: (u32, u32)) -> Option<Place> {
        (1..=size.1.max(1))
            .rev()
            .flat_map(|h| (1..=size.0.max(1)).rev().map(move |w| (w, h)))
            .map(|(w, h)| Place { col, row, w, h })
            .find(|p| self.fits(i, p))
    }

    /// Where a widget of `size` fits: at `cell` if given (shrunk until it fits there),
    /// else at the first free place, row by row.
    pub fn free_place(&self, cell: Option<(u32, u32)>, size: (u32, u32)) -> Option<Place> {
        let s = &self.state;
        let n = s.places.len();
        let fits = |p: &Place| self.fits(n, p);
        let shrink = |col: u32, row: u32| self.shrunk(n, (col, row), size);
        match cell {
            Some((col, row)) => shrink(col, row),
            None => {
                let cells = (1..=s.rows).flat_map(|r| (1..=s.columns).map(move |c| (c, r)));
                let whole = cells.clone().map(|(col, row)| Place {
                    col,
                    row,
                    w: size.0,
                    h: size.1,
                });
                whole
                    .clone()
                    .find(|p| fits(p))
                    .or_else(|| cells.into_iter().find_map(|(c, r)| shrink(c, r)))
            }
        }
    }

    /// Cells not covered by a widget.
    pub fn is_free(&self, col: u32, row: u32) -> bool {
        let p = Place {
            col,
            row,
            w: 1,
            h: 1,
        };
        self.inside(&p) && self.others(usize::MAX, &p).is_empty()
    }

    pub fn delete(&mut self, i: usize) -> bool {
        self.step(|s| {
            if let Some(p) = s.places.get_mut(i) {
                *p = None;
            }
        })
    }

    /// The grid can become `columns` x `rows` without a widget falling out. A larger grid
    /// from the file may stay or shrink.
    pub fn grid_fits(&self, columns: u32, rows: u32) -> bool {
        let ok = |new: u32, now: u32| new >= *GRID.start() && new <= now.max(*GRID.end());
        ok(columns, self.state.columns)
            && ok(rows, self.state.rows)
            && self
                .state
                .places
                .iter()
                .flatten()
                .all(|p| p.right() <= columns && p.bottom() <= rows)
    }

    pub fn set_grid(&mut self, columns: u32, rows: u32) -> bool {
        self.grid_fits(columns, rows)
            && self.step(|s| {
                s.columns = columns;
                s.rows = rows;
            })
    }

    /// Panel size snapped to [`SIZE_STEP`] within the allowed range.
    pub fn snap_size(size: f32) -> f32 {
        let s = (size / SIZE_STEP).round() * SIZE_STEP;
        // Round off float noise (0.45000002), so that the file gets 0.45.
        ((s.clamp(SIZE_MIN, SIZE_MAX)) * 100.0).round() / 100.0
    }

    /// Shows a panel size while it is dragged; `commit_size` makes it one undo step.
    pub fn preview_size(&mut self, size: f32) {
        self.state.size = Self::snap_size(size);
    }

    /// Ends dragging the panel size: one undo step from `from` if it changed.
    pub fn commit_size(&mut self, from: f32) {
        if self.state.size != from {
            let mut before = self.state.clone();
            before.size = from;
            self.undo.push(before);
        }
    }

    /// The cell under a point of the grid area: `cell` is the size of a cell plus the gap
    /// in both directions, measured from the area's top left corner.
    pub fn cell_at(&self, x: f32, y: f32, cell: (f32, f32)) -> (u32, u32) {
        let pick = |v: f32, c: f32, n: u32| -> u32 {
            if c <= 0.0 {
                return 1;
            }
            ((v / c).floor() as i64 + 1).clamp(1, i64::from(n.max(1))) as u32
        };
        (
            pick(x, cell.0, self.state.columns),
            pick(y, cell.1, self.state.rows),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(col: u32, row: u32, w: u32, h: u32) -> Place {
        Place { col, row, w, h }
    }

    fn editor() -> Editor {
        // 4x6: a wide one on top, two halves below, a single cell.
        Editor::new(State {
            places: vec![
                Some(p(1, 1, 4, 1)),
                Some(p(1, 2, 2, 1)),
                Some(p(3, 2, 2, 1)),
                Some(p(1, 3, 1, 1)),
            ],
            data: vec![None; 4],
            columns: 4,
            rows: 6,
            size: 0.45,
        })
    }

    #[test]
    fn free_cells_take_a_widget() {
        let mut e = editor();
        assert_eq!(e.drop_at(3, p(4, 6, 1, 1)), Drop::Free);
        assert!(e.put(3, p(4, 6, 1, 1)));
        assert_eq!(e.state().places[3], Some(p(4, 6, 1, 1)));
        assert!(e.changed());
        // Its own old cells do not block it.
        assert_eq!(e.drop_at(1, p(1, 2, 2, 2)), Drop::Free);
    }

    #[test]
    fn outside_or_occupied_is_blocked() {
        let e = editor();
        assert_eq!(e.drop_at(3, p(5, 1, 1, 1)), Drop::Blocked);
        assert_eq!(e.drop_at(3, p(4, 6, 1, 2)), Drop::Blocked);
        assert_eq!(e.drop_at(3, p(2, 1, 1, 1)), Drop::Blocked); // on the wide one
        assert_eq!(e.drop_at(1, p(2, 2, 2, 1)), Drop::Blocked); // half on the other half
        assert_eq!(e.drop_at(0, p(1, 2, 4, 1)), Drop::Blocked); // on both halves
    }

    #[test]
    fn same_size_widgets_trade_places() {
        let mut e = editor();
        assert_eq!(e.drop_at(1, p(3, 2, 2, 1)), Drop::Swap(2));
        assert!(e.put(1, p(3, 2, 2, 1)));
        assert_eq!(e.state().places[1], Some(p(3, 2, 2, 1)));
        assert_eq!(e.state().places[2], Some(p(1, 2, 2, 1)));
        // Not if the sizes differ.
        assert_eq!(e.drop_at(3, p(1, 1, 4, 1)), Drop::Blocked);
    }

    #[test]
    fn resize_follows_the_same_rules() {
        let mut e = editor();
        assert!(e.put(3, p(1, 3, 4, 2)));
        assert!(!e.put(1, p(1, 2, 2, 2))); // would grow into the one below
    }

    #[test]
    fn undo_goes_back_step_by_step() {
        let mut e = editor();
        let start = e.state().clone();
        assert!(!e.can_undo());
        e.put(3, p(4, 6, 1, 1));
        e.delete(0);
        assert_eq!(e.state().places[0], None);
        // A deleted widget does not block anymore.
        assert_eq!(e.drop_at(3, p(1, 1, 1, 1)), Drop::Free);
        assert!(e.undo());
        assert_eq!(e.state().places[0], Some(p(1, 1, 4, 1)));
        assert!(e.undo());
        assert_eq!(e.state(), &start);
        assert!(!e.changed());
        assert!(!e.undo());
        // A move that changes nothing is no step.
        assert!(!e.put(3, p(1, 3, 1, 1)));
        assert!(!e.can_undo());
    }

    #[test]
    fn grid_shrinks_only_around_the_widgets() {
        let mut e = editor();
        assert!(e.grid_fits(4, 3));
        assert!(!e.grid_fits(3, 6)); // the wide one needs 4 columns
        assert!(!e.grid_fits(4, 2));
        assert!(!e.grid_fits(0, 6) && !e.grid_fits(4, 13));
        assert!(e.set_grid(5, 3));
        assert_eq!((e.state().columns, e.state().rows), (5, 3));
        assert!(!e.set_grid(2, 3));
        e.delete(0);
        e.delete(2);
        assert!(e.set_grid(2, 3));
    }

    #[test]
    fn a_larger_grid_from_the_file_can_shrink() {
        let mut e = Editor::new(State {
            columns: 16,
            ..editor().state().clone()
        });
        assert!(!e.grid_fits(17, 6));
        assert!(e.set_grid(16, 7));
        assert!(e.set_grid(15, 7));
        assert!(!e.grid_fits(16, 7));
    }

    #[test]
    fn panel_size_snaps_and_is_one_step() {
        assert_eq!(Editor::snap_size(0.47), 0.45);
        assert_eq!(Editor::snap_size(0.476), 0.5);
        assert_eq!(Editor::snap_size(0.05), SIZE_MIN);
        assert_eq!(Editor::snap_size(1.3), 1.0);
        let mut e = editor();
        for s in [0.5, 0.55, 0.6] {
            e.preview_size(s);
        }
        e.commit_size(0.45);
        assert_eq!(e.state().size, 0.6);
        assert!(e.undo());
        assert_eq!(e.state().size, 0.45);
        assert!(!e.can_undo());
    }

    #[test]
    fn new_widgets_find_room() {
        let mut e = editor();
        // At a tapped cell, shrunk until it fits there.
        assert_eq!(e.free_place(Some((2, 3)), (4, 2)), Some(p(2, 3, 3, 2)));
        assert_eq!(e.free_place(Some((1, 1)), (1, 1)), None);
        // Anywhere: the first place of the whole size.
        assert_eq!(e.free_place(None, (4, 2)), Some(p(1, 4, 4, 2)));
        assert_eq!(e.free_place(None, (1, 1)), Some(p(2, 3, 1, 1)));
        let i = e.add(p(2, 3, 3, 1), toml::Table::new()).unwrap();
        assert_eq!(i, 4);
        assert!(!e.is_free(3, 3) && e.is_free(1, 4));
        assert!(e.add(p(2, 3, 1, 1), toml::Table::new()).is_none());
        // It moves like the others, and undo takes it away again.
        assert!(e.put(4, p(1, 6, 3, 1)));
        assert!(e.set_data(4, toml::Table::from_iter([("a".into(), 1.into())])));
        e.undo();
        e.undo();
        e.undo();
        assert_eq!(e.state().places.len(), 4);
        assert!(!e.changed());
    }

    #[test]
    fn a_draft_is_one_step_or_none() {
        let mut e = editor();
        e.put(3, p(4, 6, 1, 1));
        let before = e.state().clone();
        let steps = e.steps();
        let draft = |e: &mut Editor| {
            let i = e.add(p(1, 3, 2, 1), toml::Table::new()).unwrap();
            // Its own cells do not count; next to the edge it shrinks.
            assert_eq!(e.shrunk(i, (2, 3), (2, 1)), Some(p(2, 3, 2, 1)));
            assert_eq!(e.shrunk(i, (4, 3), (2, 1)), Some(p(4, 3, 1, 1)));
            assert!(e.put(i, p(2, 3, 2, 1)));
        };
        draft(&mut e);
        e.undo_to(steps);
        assert_eq!((e.state(), e.steps()), (&before, steps));
        draft(&mut e);
        e.squash(steps);
        assert_eq!(e.steps(), steps + 1);
        assert_eq!(e.state().places.len(), 5);
        assert!(e.undo());
        assert_eq!(e.state(), &before);
    }

    #[test]
    fn cells_under_a_point() {
        let e = editor();
        let cell = (100.0, 50.0);
        assert_eq!(e.cell_at(0.0, 0.0, cell), (1, 1));
        assert_eq!(e.cell_at(250.0, 120.0, cell), (3, 3));
        assert_eq!(e.cell_at(-30.0, 9999.0, cell), (1, 6));
        assert_eq!(e.cell_at(9999.0, 0.0, cell), (4, 1));
    }
}
