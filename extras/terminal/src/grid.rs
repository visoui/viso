//! The cell grid of one screen, and the scrollback above it.
//!
//! A grid is a set of rows, each its own buffer of cells, and a map from
//! each row on screen to the row showing it. Scrolling a region rotates
//! the map, never the cells. A row scrolling off the top of a full screen
//! goes into the scrollback whole, its buffer handed over rather than
//! copied, and the scrollback hands back the buffer of the line it drops
//! (or a spare one) for the new blank row: a line feed at the bottom moves
//! a few row numbers and blanks one row.
//!
//! Each row carries an identity and a version. The identity is new
//! whenever the row starts over as a blank line, and moves with the row
//! when it scrolls, into the scrollback included; the version is the
//! drawing epoch the row last changed in. A view keeps the row's drawing
//! while both match, and moves it rather than redrawing it while only its
//! place changed.

use std::collections::VecDeque;

use crate::cell::{Cell, Color, Flags};

/// What a view knows a row by: which line it is and how far it has
/// changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct RowStamp {
    /// The line it shows: the same while it scrolls.
    pub id: u64,
    /// The drawing epoch it last changed in.
    pub version: u64,
}

/// A row of cells: on screen as wide as the screen, in the scrollback
/// without the default blanks it ended in.
#[derive(Debug, Clone, Default)]
pub struct Line {
    cells: Vec<Cell>,
    wrapped: bool,
    stamp: RowStamp,
}

impl Line {
    /// Its cells; fewer than the screen is wide when it ended blank.
    #[inline]
    pub fn cells(&self) -> &[Cell] {
        &self.cells
    }

    /// Whether it goes on in the next line.
    #[inline]
    pub fn wrapped(&self) -> bool {
        self.wrapped
    }

    /// Its stamp, the one it had on screen.
    #[inline]
    pub fn stamp(&self) -> RowStamp {
        self.stamp
    }

    /// Drops the default blanks it ends in.
    fn trim(&mut self) {
        let end = self
            .cells
            .iter()
            .rposition(|c| !c.is_default_blank())
            .map_or(0, |i| i + 1);
        self.cells.truncate(end);
    }

    /// Makes it `cols` wide, blanking a wide character the new width cuts.
    fn fit(&mut self, cols: usize) {
        let cut = cols < self.cells.len();
        self.cells.resize(cols, Cell::BLANK);
        if cut && cols > 0 && self.cells[cols - 1].flags().contains(Flags::WIDE) {
            self.cells[cols - 1] = Cell::BLANK;
        }
    }
}

/// One screen's cells.
#[derive(Debug, Clone)]
pub(crate) struct Grid {
    cols: usize,
    /// The rows, in no order.
    lines: Vec<Line>,
    /// Screen row to row of `lines`.
    map: Vec<u32>,
    /// The next identity a fresh row takes.
    next_id: u64,
    /// The epoch a change is stamped with.
    pub(crate) epoch: u64,
}

impl Grid {
    /// A blank grid of `cols` by `rows`, its identities counted from
    /// `first_id`.
    pub(crate) fn new(cols: usize, rows: usize, first_id: u64) -> Grid {
        let mut grid = Grid {
            cols,
            lines: Vec::with_capacity(rows),
            map: (0..rows as u32).collect(),
            next_id: first_id,
            epoch: 1,
        };
        for _ in 0..rows {
            let stamp = grid.fresh_stamp();
            grid.lines.push(Line {
                cells: vec![Cell::BLANK; cols],
                wrapped: false,
                stamp,
            });
        }
        grid
    }

    fn fresh_stamp(&mut self) -> RowStamp {
        let id = self.next_id;
        self.next_id += 1;
        RowStamp {
            id,
            version: self.epoch,
        }
    }

    #[inline]
    pub(crate) fn cols(&self) -> usize {
        self.cols
    }

    #[inline]
    pub(crate) fn rows(&self) -> usize {
        self.map.len()
    }

    #[inline]
    fn line(&self, row: usize) -> &Line {
        &self.lines[self.map[row] as usize]
    }

    #[inline]
    fn line_mut(&mut self, row: usize) -> &mut Line {
        &mut self.lines[self.map[row] as usize]
    }

    /// Screen row `row`'s cells.
    #[inline]
    pub(crate) fn row(&self, row: usize) -> &[Cell] {
        &self.line(row).cells
    }

    /// Screen row `row`'s cells, to change: its version moves on.
    #[inline]
    pub(crate) fn row_mut(&mut self, row: usize) -> &mut [Cell] {
        let epoch = self.epoch;
        let line = self.line_mut(row);
        line.stamp.version = epoch;
        &mut line.cells
    }

    /// Screen row `row`'s stamp.
    #[inline]
    pub(crate) fn stamp(&self, row: usize) -> RowStamp {
        self.line(row).stamp
    }

    /// Whether screen row `row` wraps into the next.
    #[inline]
    pub(crate) fn wrapped(&self, row: usize) -> bool {
        self.line(row).wrapped
    }

    #[inline]
    pub(crate) fn set_wrapped(&mut self, row: usize, wrapped: bool) {
        self.line_mut(row).wrapped = wrapped;
    }

    /// Makes screen row `row` a fresh blank line in background `bg`.
    pub(crate) fn blank_row(&mut self, row: usize, bg: Color) {
        let stamp = self.fresh_stamp();
        let cols = self.cols;
        let line = self.line_mut(row);
        line.stamp = stamp;
        line.wrapped = false;
        line.cells.clear();
        line.cells.resize(cols, Cell::erased(bg));
    }

    /// Blanks every row.
    pub(crate) fn clear(&mut self, bg: Color) {
        for row in 0..self.rows() {
            self.blank_row(row, bg);
        }
    }

    /// Scrolls rows `top..=bottom` up by `n`, the new rows at the bottom
    /// blank in `bg`. Each row leaving the top goes to `out` first, when
    /// given.
    pub(crate) fn scroll_up(
        &mut self,
        top: usize,
        bottom: usize,
        n: usize,
        bg: Color,
        out: Option<&mut Scrollback>,
    ) {
        let height = bottom + 1 - top;
        let n = n.min(height);
        if n == 0 {
            return;
        }
        if let Some(out) = out {
            for row in top..top + n {
                let at = self.map[row] as usize;
                let mut line = std::mem::take(&mut self.lines[at]);
                line.trim();
                self.lines[at] = out.push(line);
            }
        }
        self.map[top..=bottom].rotate_left(n);
        for row in bottom + 1 - n..=bottom {
            self.blank_row(row, bg);
        }
    }

    /// Scrolls rows `top..=bottom` down by `n`, the new rows at the top
    /// blank in `bg`.
    pub(crate) fn scroll_down(&mut self, top: usize, bottom: usize, n: usize, bg: Color) {
        let height = bottom + 1 - top;
        let n = n.min(height);
        if n == 0 {
            return;
        }
        self.map[top..=bottom].rotate_right(n);
        for row in top..top + n {
            self.blank_row(row, bg);
        }
    }

    /// Makes the grid `cols` by `rows`: rows keep their cells up to the
    /// new width and gain blanks past the old; rows are dropped from, or
    /// added at, the bottom.
    pub(crate) fn resize(&mut self, cols: usize, rows: usize) {
        if cols == self.cols && rows == self.rows() {
            return;
        }
        let same_width = cols == self.cols;
        let mut lines = Vec::with_capacity(rows);
        for row in 0..rows.min(self.rows()) {
            let mut line = std::mem::take(self.line_mut(row));
            line.fit(cols);
            line.stamp.version = self.epoch;
            line.wrapped &= same_width;
            lines.push(line);
        }
        self.cols = cols;
        while lines.len() < rows {
            let stamp = self.fresh_stamp();
            lines.push(Line {
                cells: vec![Cell::BLANK; cols],
                wrapped: false,
                stamp,
            });
        }
        self.lines = lines;
        self.map = (0..rows as u32).collect();
    }

    /// Moves the top `n` rows to `out`, shifting the rest up, and adds `n`
    /// blank rows at the bottom.
    pub(crate) fn push_top(&mut self, n: usize, out: &mut Scrollback) {
        if self.rows() > 0 {
            self.scroll_up(0, self.rows() - 1, n, Color::Default, Some(out));
        }
    }

    /// Shifts every row down by `n`, putting `n` lines from the bottom of
    /// `from` in the rows that opened at the top; returns how many came.
    pub(crate) fn pull_top(&mut self, n: usize, from: &mut Scrollback) -> usize {
        let n = n.min(from.len()).min(self.rows());
        if n == 0 {
            return 0;
        }
        self.map.rotate_right(n);
        for row in (0..n).rev() {
            let Some(mut line) = from.pop() else {
                break;
            };
            line.fit(self.cols);
            line.stamp.version = self.epoch;
            let old = std::mem::replace(self.line_mut(row), line);
            from.recycle(old);
        }
        n
    }
}

/// The lines scrolled off the top of the primary screen, oldest first, at
/// most a set number of them. A full scrollback hands its oldest line's
/// storage back for each new one.
#[derive(Debug, Clone)]
pub(crate) struct Scrollback {
    lines: VecDeque<Line>,
    limit: usize,
    /// Lines taken back, kept for their storage.
    spare: Vec<Line>,
    /// How many lines have ever been pushed.
    pushed: u64,
}

impl Scrollback {
    pub(crate) fn new(limit: usize) -> Scrollback {
        Scrollback {
            lines: VecDeque::new(),
            limit,
            spare: Vec::new(),
            pushed: 0,
        }
    }

    #[inline]
    pub(crate) fn len(&self) -> usize {
        self.lines.len()
    }

    #[inline]
    pub(crate) fn limit(&self) -> usize {
        self.limit
    }

    #[inline]
    pub(crate) fn pushed(&self) -> u64 {
        self.pushed
    }

    /// Line `i`, `0` the oldest.
    #[inline]
    pub(crate) fn line(&self, i: usize) -> Option<&Line> {
        self.lines.get(i)
    }

    /// Keeps at most `limit` lines, dropping the oldest.
    pub(crate) fn set_limit(&mut self, limit: usize) {
        self.limit = limit;
        while self.lines.len() > limit {
            self.lines.pop_front();
        }
    }

    /// Adds `line` as the newest; returns a line whose storage to reuse:
    /// the oldest, once full.
    pub(crate) fn push(&mut self, line: Line) -> Line {
        if self.limit == 0 {
            return line;
        }
        self.pushed += 1;
        let reuse = if self.lines.len() >= self.limit {
            self.lines.pop_front().unwrap_or_default()
        } else {
            self.spare.pop().unwrap_or_default()
        };
        self.lines.push_back(line);
        reuse
    }

    /// Takes the newest line back.
    pub(crate) fn pop(&mut self) -> Option<Line> {
        self.lines.pop_back()
    }

    /// Keeps `line`'s storage for a later push.
    pub(crate) fn recycle(&mut self, line: Line) {
        if self.spare.len() < 64 {
            self.spare.push(line);
        }
    }

    /// Drops every line.
    pub(crate) fn clear(&mut self) {
        self.lines.clear();
        self.spare.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(grid: &Grid, row: usize) -> String {
        grid.row(row).iter().map(|c| c.ch()).collect()
    }

    fn fill(grid: &mut Grid) {
        for row in 0..grid.rows() {
            let ch = (b'a' + row as u8) as char;
            for c in grid.row_mut(row) {
                c.set_ch(ch);
            }
        }
    }

    #[test]
    fn scrolling_rotates_rows_and_keeps_their_identity() {
        let mut grid = Grid::new(3, 4, 0);
        fill(&mut grid);
        let b = grid.stamp(1);
        let mut back = Scrollback::new(10);
        grid.scroll_up(0, 3, 1, Color::Default, Some(&mut back));
        assert_eq!(text(&grid, 0), "bbb");
        assert_eq!(text(&grid, 3), "   ");
        assert_eq!(grid.stamp(0), b, "a moved row is the same row");
        assert_eq!(back.len(), 1);
        assert_eq!(back.line(0).unwrap().cells().len(), 3);
        grid.scroll_down(1, 2, 1, Color::Indexed(1));
        assert_eq!(text(&grid, 1), "   ");
        assert_eq!(grid.row(1)[0].bg, Color::Indexed(1));
        assert_eq!(text(&grid, 2), "ccc");
    }

    #[test]
    fn a_full_scrollback_reuses_its_oldest_line() {
        let mut back = Scrollback::new(2);
        let row = [Cell::BLANK; 4];
        for i in 0..5 {
            let mut cells = row.to_vec();
            cells[0].set_ch((b'0' + i) as char);
            let mut line = Line {
                cells,
                ..Line::default()
            };
            line.trim();
            let _ = back.push(line);
        }
        assert_eq!(back.len(), 2);
        assert_eq!(back.pushed(), 5);
        assert_eq!(back.line(0).unwrap().cells()[0].ch(), '3');
        assert_eq!(back.line(1).unwrap().cells().len(), 1, "trailing blanks go");
    }

    #[test]
    fn resize_keeps_what_fits() {
        let mut grid = Grid::new(4, 3, 0);
        fill(&mut grid);
        grid.resize(2, 4);
        assert_eq!(text(&grid, 0), "aa");
        assert_eq!(text(&grid, 2), "cc");
        assert_eq!(text(&grid, 3), "  ");
    }
}
