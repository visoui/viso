//! The screen: what the escape sequences a program writes do to its grid
//! of cells, its cursor and its modes.
//!
//! The screen has two grids: the primary one, whose lines scroll off the
//! top into the scrollback, and the alternate one full-screen programs
//! draw in, which has none. It carries out the [`Handler`] calls of the
//! [`Parser`]; [`Terminal`] pairs the two.
//!
//! Characters are written with the cursor's pen at the cursor, which moves
//! past them; at the last column the cursor waits ("pending wrap") and the
//! next character goes to the start of the next line, scrolling the region
//! at its bottom margin. A character two cells wide takes its cell and a
//! spacer after it; overwriting either half blanks the other. Erasing fills
//! with blanks in the pen's background.

use crate::cell::{Cell, Color, Flags, Pen};
use crate::grid::{Grid, Line, RowStamp, Scrollback};
use crate::parser::{Handler, Params, Parser};
use crate::width::char_width;

/// How the cursor is drawn, as `CSI Ps SP q` sets it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CursorShape {
    #[default]
    Block,
    Underline,
    Bar,
}

/// Where the cursor is: a row of the screen and a column of it, both from
/// zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CursorPos {
    pub row: usize,
    pub col: usize,
}

/// The modes a program sets that change what keys send or how text goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Modes {
    /// Arrows send `SS3` rather than `CSI` sequences (`?1`).
    pub app_cursor: bool,
    /// The keypad sends application sequences (`ESC =`).
    pub app_keypad: bool,
    /// A character past the last column goes on the next line (`?7`).
    pub autowrap: bool,
    /// Cursor positions count from the scroll region's top (`?6`).
    pub origin: bool,
    /// Characters push the rest of the line right (`4`).
    pub insert: bool,
    /// A line feed also returns the carriage (`20`).
    pub newline: bool,
    /// The cursor shows (`?25`).
    pub cursor_visible: bool,
    /// Pasted text is wrapped in `CSI 200~` and `CSI 201~` (`?2004`).
    pub bracketed_paste: bool,
    /// Focus gained and lost send `CSI I` and `CSI O` (`?1004`).
    pub focus_events: bool,
}

impl Default for Modes {
    fn default() -> Self {
        Modes {
            app_cursor: false,
            app_keypad: false,
            autowrap: true,
            origin: false,
            insert: false,
            newline: false,
            cursor_visible: true,
            bracketed_paste: false,
            focus_events: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Charset {
    #[default]
    Ascii,
    /// The DEC special graphics: line drawing.
    DecGraphics,
}

#[derive(Debug, Clone, Copy, Default)]
struct Cursor {
    row: usize,
    col: usize,
    pen: Pen,
    /// At the last column with a character written there: the next one
    /// wraps first.
    pending_wrap: bool,
}

/// What `ESC 7` saves and `ESC 8` restores.
#[derive(Debug, Clone, Copy, Default)]
struct Saved {
    cursor: Cursor,
    origin: bool,
    charsets: [Charset; 2],
    gl: u8,
}

/// The default screen size.
pub const DEFAULT_COLS: usize = 80;
pub const DEFAULT_ROWS: usize = 24;

/// The lines a scrollback keeps by default.
pub const DEFAULT_SCROLLBACK: usize = 10_000;

/// A terminal's screen state: grids, cursor, modes.
#[derive(Debug, Clone)]
pub struct Screen {
    primary: Grid,
    alt: Grid,
    alt_active: bool,
    scrollback: Scrollback,
    cursor: Cursor,
    /// The saved cursor of the primary and of the alternate screen.
    saved: [Saved; 2],
    top: usize,
    bottom: usize,
    modes: Modes,
    tabs: Vec<bool>,
    charsets: [Charset; 2],
    gl: u8,
    title: String,
    title_revision: u64,
    responses: Vec<u8>,
    last_char: Option<char>,
    cursor_shape: CursorShape,
    bells: u64,
}

impl Default for Screen {
    fn default() -> Self {
        Screen::new(DEFAULT_COLS, DEFAULT_ROWS, DEFAULT_SCROLLBACK)
    }
}

/// Tab stops every eight columns.
fn default_tabs(cols: usize) -> Vec<bool> {
    (0..cols).map(|c| c % 8 == 0 && c != 0).collect()
}

/// The character the DEC special graphics set shows for `c`.
fn dec_graphics(c: char) -> char {
    match c {
        '_' => ' ',
        '`' => '◆',
        'a' => '▒',
        'b' => '␉',
        'c' => '␌',
        'd' => '␍',
        'e' => '␊',
        'f' => '°',
        'g' => '±',
        'h' => '␤',
        'i' => '␋',
        'j' => '┘',
        'k' => '┐',
        'l' => '┌',
        'm' => '└',
        'n' => '┼',
        'o' => '⎺',
        'p' => '⎻',
        'q' => '─',
        'r' => '⎼',
        's' => '⎽',
        't' => '├',
        'u' => '┤',
        'v' => '┴',
        'w' => '┬',
        'x' => '│',
        'y' => '≤',
        'z' => '≥',
        '{' => 'π',
        '|' => '≠',
        '}' => '£',
        '~' => '·',
        _ => c,
    }
}

impl Screen {
    /// A blank screen `cols` by `rows` (each at least one) keeping up to
    /// `scrollback` lines scrolled off its top.
    pub fn new(cols: usize, rows: usize, scrollback: usize) -> Screen {
        let (cols, rows) = (cols.max(1), rows.max(1));
        Screen {
            primary: Grid::new(cols, rows, 0),
            alt: Grid::new(cols, rows, 1 << 62),
            alt_active: false,
            scrollback: Scrollback::new(scrollback),
            cursor: Cursor::default(),
            saved: [Saved::default(); 2],
            top: 0,
            bottom: rows - 1,
            modes: Modes::default(),
            tabs: default_tabs(cols),
            charsets: [Charset::Ascii; 2],
            gl: 0,
            title: String::new(),
            title_revision: 0,
            responses: Vec::new(),
            last_char: None,
            cursor_shape: CursorShape::Block,
            bells: 0,
        }
    }

    #[inline]
    fn grid(&self) -> &Grid {
        if self.alt_active {
            &self.alt
        } else {
            &self.primary
        }
    }

    #[inline]
    fn grid_mut(&mut self) -> &mut Grid {
        if self.alt_active {
            &mut self.alt
        } else {
            &mut self.primary
        }
    }

    /// Its width in cells.
    #[inline]
    pub fn cols(&self) -> usize {
        self.grid().cols()
    }

    /// Its height in rows.
    #[inline]
    pub fn rows(&self) -> usize {
        self.grid().rows()
    }

    /// Where the cursor is.
    #[inline]
    pub fn cursor(&self) -> CursorPos {
        CursorPos {
            row: self.cursor.row,
            col: self.cursor.col,
        }
    }

    /// The pen characters are written with.
    #[inline]
    pub fn pen(&self) -> Pen {
        self.cursor.pen
    }

    /// Whether the cursor shows.
    #[inline]
    pub fn cursor_visible(&self) -> bool {
        self.modes.cursor_visible
    }

    /// How the cursor is drawn.
    #[inline]
    pub fn cursor_shape(&self) -> CursorShape {
        self.cursor_shape
    }

    /// The modes in force.
    #[inline]
    pub fn modes(&self) -> Modes {
        self.modes
    }

    /// Whether the alternate screen shows.
    #[inline]
    pub fn is_alternate(&self) -> bool {
        self.alt_active
    }

    /// The scroll region's top and bottom rows, inclusive.
    #[inline]
    pub fn scroll_region(&self) -> (usize, usize) {
        (self.top, self.bottom)
    }

    /// Row `row`'s cells, `cols()` of them.
    #[inline]
    pub fn row(&self, row: usize) -> &[Cell] {
        self.grid().row(row)
    }

    /// Cell `col` of row `row`.
    #[inline]
    pub fn cell(&self, row: usize, col: usize) -> Cell {
        self.grid().row(row)[col]
    }

    /// What a view knows row `row` by.
    #[inline]
    pub fn row_stamp(&self, row: usize) -> RowStamp {
        self.grid().stamp(row)
    }

    /// Whether row `row`'s line goes on in the next row.
    #[inline]
    pub fn row_wrapped(&self, row: usize) -> bool {
        self.grid().wrapped(row)
    }

    /// Row `row`'s text, its trailing blanks dropped.
    pub fn row_text(&self, row: usize) -> String {
        let mut out = String::new();
        push_text(self.row(row), &mut out);
        out
    }

    /// The whole screen's text, a line a row.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for row in 0..self.rows() {
            if row > 0 {
                out.push('\n');
            }
            push_text(self.row(row), &mut out);
        }
        out
    }

    /// How many lines the scrollback holds.
    #[inline]
    pub fn scrollback_len(&self) -> usize {
        self.scrollback.len()
    }

    /// The most lines the scrollback keeps.
    #[inline]
    pub fn scrollback_limit(&self) -> usize {
        self.scrollback.limit()
    }

    /// Keep at most `lines` scrolled-off lines, dropping the oldest.
    pub fn set_scrollback_limit(&mut self, lines: usize) {
        self.scrollback.set_limit(lines);
    }

    /// Scrollback line `i`, `0` the oldest.
    #[inline]
    pub fn scrollback_line(&self, i: usize) -> Option<&Line> {
        self.scrollback.line(i)
    }

    /// How many lines have ever gone into the scrollback: a view scrolled
    /// back keeps its lines in place by the change of it.
    #[inline]
    pub fn scrollback_pushed(&self) -> u64 {
        self.scrollback.pushed()
    }

    /// Drops the scrollback.
    pub fn clear_scrollback(&mut self) {
        self.scrollback.clear();
    }

    /// The window title the program last set.
    #[inline]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// How many times the title was set.
    #[inline]
    pub fn title_revision(&self) -> u64 {
        self.title_revision
    }

    /// How many times the bell rang.
    #[inline]
    pub fn bells(&self) -> u64 {
        self.bells
    }

    /// The replies to the program's queries waiting to be sent back to it
    /// (device status, cursor position, device attributes).
    #[inline]
    pub fn responses(&self) -> &[u8] {
        &self.responses
    }

    /// Forgets the replies once sent.
    #[inline]
    pub fn clear_responses(&mut self) {
        self.responses.clear();
    }

    /// Starts a new drawing epoch: rows changed from now on carry a version
    /// past every one read so far. A view calls it once it has read the
    /// rows' stamps.
    pub fn mark_drawn(&mut self) {
        self.primary.epoch += 1;
        self.alt.epoch += 1;
    }

    /// Makes the screen `cols` by `rows` (each at least one). Rows taken
    /// off the primary screen below the cursor are dropped, those above it
    /// go to the scrollback; rows added come back from the scrollback while
    /// it holds any. Lines are cut or padded to the new width.
    pub fn resize(&mut self, cols: usize, rows: usize) {
        let (cols, rows) = (cols.max(1), rows.max(1));
        let (old_cols, old_rows) = (self.cols(), self.rows());
        if cols == old_cols && rows == old_rows {
            return;
        }
        let mut row = self.cursor.row;
        // The primary screen.
        let primary_row = if self.alt_active {
            self.saved[0].cursor.row
        } else {
            row
        };
        let mut primary_shift: isize = 0;
        if rows < old_rows {
            let excess = old_rows - rows;
            let below = old_rows - 1 - primary_row.min(old_rows - 1);
            let push = excess.saturating_sub(below);
            if push > 0 {
                self.primary.push_top(push, &mut self.scrollback);
                primary_shift = -(push as isize);
            }
            self.primary.resize(cols, rows);
        } else {
            self.primary.resize(cols, rows);
            if rows > old_rows {
                let pulled = self.primary.pull_top(rows - old_rows, &mut self.scrollback);
                primary_shift = pulled as isize;
            }
        }
        // The alternate screen keeps its top.
        self.alt.resize(cols, rows);
        let shift = |r: usize| (r as isize + primary_shift).clamp(0, rows as isize - 1) as usize;
        if self.alt_active {
            self.saved[0].cursor.row = shift(self.saved[0].cursor.row);
            row = row.min(rows - 1);
        } else {
            row = shift(row);
            self.saved[1].cursor.row = self.saved[1].cursor.row.min(rows - 1);
            self.saved[0].cursor.row = shift(self.saved[0].cursor.row);
        }
        self.cursor.row = row;
        self.cursor.col = self.cursor.col.min(cols - 1);
        self.cursor.pending_wrap = false;
        for saved in &mut self.saved {
            saved.cursor.col = saved.cursor.col.min(cols - 1);
            saved.cursor.pending_wrap = false;
        }
        self.top = 0;
        self.bottom = rows - 1;
        let old_tabs = self.tabs.len();
        self.tabs.resize(cols, false);
        for (c, tab) in self.tabs.iter_mut().enumerate().skip(old_tabs) {
            *tab = c % 8 == 0;
        }
    }

    /// Back to the state it started in, the scrollback and title kept.
    pub fn reset(&mut self) {
        self.alt_active = false;
        let bg = Color::Default;
        self.primary.clear(bg);
        self.alt.clear(bg);
        self.cursor = Cursor::default();
        self.saved = [Saved::default(); 2];
        self.top = 0;
        self.bottom = self.rows() - 1;
        self.modes = Modes::default();
        self.tabs = default_tabs(self.cols());
        self.charsets = [Charset::Ascii; 2];
        self.gl = 0;
        self.last_char = None;
        self.cursor_shape = CursorShape::Block;
    }

    fn soft_reset(&mut self) {
        self.modes = Modes {
            bracketed_paste: self.modes.bracketed_paste,
            focus_events: self.modes.focus_events,
            ..Modes::default()
        };
        self.cursor.pen = Pen::default();
        self.cursor.pending_wrap = false;
        self.top = 0;
        self.bottom = self.rows() - 1;
        self.charsets = [Charset::Ascii; 2];
        self.gl = 0;
        self.saved[usize::from(self.alt_active)] = Saved::default();
    }

    // --- writing ---------------------------------------------------------

    /// Blanks the half left of a wide character whose other half the
    /// cells `a..b` of `row` overwrite.
    #[inline]
    fn split_wide_edges(cells: &mut [Cell], a: usize, b: usize, bg: Color) {
        if a > 0 && cells[a].flags().contains(Flags::SPACER) {
            cells[a - 1] = Cell::erased(bg);
        }
        if b < cells.len() && b > 0 && cells[b - 1].flags().contains(Flags::WIDE) {
            cells[b] = Cell::erased(bg);
        }
    }

    /// Blanks every half of a wide character whose other half is gone.
    fn fix_wide(cells: &mut [Cell], bg: Color) {
        let n = cells.len();
        for i in 0..n {
            let f = cells[i].flags();
            if f.contains(Flags::WIDE)
                && (i + 1 >= n || !cells[i + 1].flags().contains(Flags::SPACER))
                || f.contains(Flags::SPACER)
                    && (i == 0 || !cells[i - 1].flags().contains(Flags::WIDE))
            {
                cells[i] = Cell::erased(bg);
            }
        }
    }

    /// Wraps to the start of the next line, marking this one wrapped.
    fn wrap(&mut self) {
        let row = self.cursor.row;
        self.grid_mut().set_wrapped(row, true);
        self.cursor.col = 0;
        self.cursor.pending_wrap = false;
        self.index();
    }

    fn print_char(&mut self, c: char) {
        let c = if self.charsets[usize::from(self.gl)] == Charset::DecGraphics {
            dec_graphics(c)
        } else {
            c
        };
        let width = usize::from(char_width(c));
        if width == 0 {
            return;
        }
        self.last_char = Some(c);
        let cols = self.cols();
        let width = width.min(cols);
        if self.cursor.pending_wrap && self.modes.autowrap {
            self.wrap();
        }
        if self.cursor.col + width > cols {
            // A wide character at the last column: it wraps whole, or
            // without autowrap takes the last two columns.
            if self.modes.autowrap {
                let (row, col, bg) = (self.cursor.row, self.cursor.col, self.cursor.pen.bg);
                let cells = self.grid_mut().row_mut(row);
                Self::split_wide_edges(cells, col, cols, bg);
                cells[col] = Cell::erased(bg);
                self.wrap();
            } else {
                self.cursor.col = cols - width;
            }
        }
        let (row, col) = (self.cursor.row, self.cursor.col);
        let pen = self.cursor.pen;
        let insert = self.modes.insert;
        let cells = self.grid_mut().row_mut(row);
        if insert {
            cells.copy_within(col..cols - width, col + width);
        }
        Self::split_wide_edges(cells, col, col + width, pen.bg);
        if width == 2 {
            cells[col] = Pen {
                flags: pen.flags.with(Flags::WIDE),
                ..pen
            }
            .cell(c);
            cells[col + 1] = Pen {
                flags: pen.flags.with(Flags::SPACER),
                ..pen
            }
            .cell(' ');
        } else {
            cells[col] = pen.cell(c);
        }
        if insert {
            Self::fix_wide(cells, pen.bg);
        }
        if col + width >= cols {
            self.cursor.col = cols - 1;
            self.cursor.pending_wrap = self.modes.autowrap;
        } else {
            self.cursor.col = col + width;
        }
    }

    fn print_run(&mut self, mut run: &[u8]) {
        let Some(&last) = run.last() else {
            return;
        };
        self.last_char = Some(last as char);
        if self.modes.insert || self.charsets[usize::from(self.gl)] != Charset::Ascii {
            for &b in run {
                self.print_char(b as char);
            }
            return;
        }
        let pen = self.cursor.pen;
        let cols = self.cols();
        let autowrap = self.modes.autowrap;
        while !run.is_empty() {
            if self.cursor.pending_wrap && autowrap {
                self.wrap();
            }
            let (row, col) = (self.cursor.row, self.cursor.col);
            let n = run.len().min(cols - col);
            let cells = self.grid_mut().row_mut(row);
            Self::split_wide_edges(cells, col, col + n, pen.bg);
            for (cell, &b) in cells[col..col + n].iter_mut().zip(run) {
                *cell = pen.cell(b as char);
            }
            if col + n >= cols {
                if !autowrap && n < run.len() {
                    // Without autowrap the rest overwrite the last column.
                    cells[cols - 1] = pen.cell(run[run.len() - 1] as char);
                    run = &run[run.len()..];
                }
                self.cursor.col = cols - 1;
                self.cursor.pending_wrap = autowrap;
                if run.is_empty() {
                    continue;
                }
            } else {
                self.cursor.col = col + n;
            }
            run = &run[n..];
        }
    }

    // --- moving ----------------------------------------------------------

    /// Moves down a line, scrolling the region at its bottom margin.
    fn index(&mut self) {
        self.cursor.pending_wrap = false;
        if self.cursor.row == self.bottom {
            self.scroll_up(self.top, self.bottom, 1);
        } else if self.cursor.row + 1 < self.rows() {
            self.cursor.row += 1;
        }
    }

    /// Moves up a line, scrolling the region at its top margin.
    fn reverse_index(&mut self) {
        self.cursor.pending_wrap = false;
        if self.cursor.row == self.top {
            self.scroll_down(self.top, self.bottom, 1);
        } else if self.cursor.row > 0 {
            self.cursor.row -= 1;
        }
    }

    fn scroll_up(&mut self, top: usize, bottom: usize, n: usize) {
        let bg = self.cursor.pen.bg;
        if self.alt_active {
            self.alt.scroll_up(top, bottom, n, bg, None);
        } else {
            let keep = top == 0 && bottom + 1 == self.primary.rows();
            let out = if keep {
                Some(&mut self.scrollback)
            } else {
                None
            };
            self.primary.scroll_up(top, bottom, n, bg, out);
        }
    }

    fn scroll_down(&mut self, top: usize, bottom: usize, n: usize) {
        let bg = self.cursor.pen.bg;
        self.grid_mut().scroll_down(top, bottom, n, bg);
    }

    /// Moves to row `row`, column `col` of the screen, clamped to it.
    fn goto(&mut self, row: usize, col: usize) {
        self.cursor.row = row.min(self.rows() - 1);
        self.cursor.col = col.min(self.cols() - 1);
        self.cursor.pending_wrap = false;
    }

    /// Moves to row `row` as a program counts it (from the region's top in
    /// origin mode), column `col`.
    fn goto_origin(&mut self, row: usize, col: usize) {
        if self.modes.origin {
            let row = (self.top + row).min(self.bottom);
            self.goto(row, col);
        } else {
            self.goto(row, col);
        }
    }

    fn move_up(&mut self, n: usize) {
        let floor = if self.cursor.row >= self.top {
            self.top
        } else {
            0
        };
        let row = self.cursor.row.saturating_sub(n).max(floor);
        self.goto(row, self.cursor.col);
    }

    fn move_down(&mut self, n: usize) {
        let ceil = if self.cursor.row <= self.bottom {
            self.bottom
        } else {
            self.rows() - 1
        };
        let row = (self.cursor.row + n).min(ceil);
        self.goto(row, self.cursor.col);
    }

    fn tab_forward(&mut self, n: usize) {
        let cols = self.cols();
        let mut col = self.cursor.col;
        for _ in 0..n {
            col += 1;
            while col < cols - 1 && !self.tabs[col] {
                col += 1;
            }
            if col >= cols - 1 {
                col = cols - 1;
                break;
            }
        }
        self.cursor.col = col;
        self.cursor.pending_wrap = false;
    }

    fn tab_back(&mut self, n: usize) {
        let mut col = self.cursor.col;
        for _ in 0..n {
            if col == 0 {
                break;
            }
            col -= 1;
            while col > 0 && !self.tabs[col] {
                col -= 1;
            }
        }
        self.cursor.col = col;
        self.cursor.pending_wrap = false;
    }

    fn save_cursor(&mut self) {
        self.saved[usize::from(self.alt_active)] = Saved {
            cursor: self.cursor,
            origin: self.modes.origin,
            charsets: self.charsets,
            gl: self.gl,
        };
    }

    fn restore_cursor(&mut self) {
        let saved = self.saved[usize::from(self.alt_active)];
        self.cursor = saved.cursor;
        self.cursor.row = self.cursor.row.min(self.rows() - 1);
        self.cursor.col = self.cursor.col.min(self.cols() - 1);
        self.modes.origin = saved.origin;
        self.charsets = saved.charsets;
        self.gl = saved.gl;
    }

    fn enter_alt(&mut self, clear: bool) {
        if self.alt_active {
            return;
        }
        self.alt_active = true;
        if clear {
            self.alt.clear(Color::Default);
        }
    }

    fn leave_alt(&mut self) {
        self.alt_active = false;
    }

    // --- erasing ---------------------------------------------------------

    /// Erases cells `a..b` of row `row`.
    fn erase(&mut self, row: usize, a: usize, b: usize) {
        if a >= b {
            return;
        }
        let bg = self.cursor.pen.bg;
        let cols = self.cols();
        let grid = self.grid_mut();
        if b == cols {
            grid.set_wrapped(row, false);
        }
        let cells = grid.row_mut(row);
        Self::split_wide_edges(cells, a, b, bg);
        cells[a..b].fill(Cell::erased(bg));
    }

    fn erase_rows(&mut self, from: usize, to: usize) {
        let bg = self.cursor.pen.bg;
        for row in from..to {
            self.grid_mut().blank_row(row, bg);
        }
    }

    fn erase_display(&mut self, how: u16) {
        let (row, col) = (self.cursor.row, self.cursor.col);
        let (cols, rows) = (self.cols(), self.rows());
        match how {
            0 => {
                self.erase(row, col, cols);
                self.erase_rows(row + 1, rows);
            }
            1 => {
                self.erase_rows(0, row);
                self.erase(row, 0, col + 1);
            }
            2 => self.erase_rows(0, rows),
            3 => self.scrollback.clear(),
            _ => return,
        }
        self.cursor.pending_wrap = false;
    }

    fn erase_line(&mut self, how: u16) {
        let (row, col, cols) = (self.cursor.row, self.cursor.col, self.cols());
        match how {
            0 => self.erase(row, col, cols),
            1 => self.erase(row, 0, col + 1),
            2 => self.erase(row, 0, cols),
            _ => return,
        }
        self.cursor.pending_wrap = false;
    }

    fn insert_chars(&mut self, n: usize) {
        let (row, col, cols, bg) = (
            self.cursor.row,
            self.cursor.col,
            self.cols(),
            self.cursor.pen.bg,
        );
        let n = n.min(cols - col);
        let cells = self.grid_mut().row_mut(row);
        cells.copy_within(col..cols - n, col + n);
        cells[col..col + n].fill(Cell::erased(bg));
        Self::fix_wide(cells, bg);
        self.cursor.pending_wrap = false;
    }

    fn delete_chars(&mut self, n: usize) {
        let (row, col, cols, bg) = (
            self.cursor.row,
            self.cursor.col,
            self.cols(),
            self.cursor.pen.bg,
        );
        let n = n.min(cols - col);
        let cells = self.grid_mut().row_mut(row);
        cells.copy_within(col + n..cols, col);
        cells[cols - n..].fill(Cell::erased(bg));
        Self::fix_wide(cells, bg);
        self.cursor.pending_wrap = false;
    }

    fn insert_lines(&mut self, n: usize) {
        let row = self.cursor.row;
        if row < self.top || row > self.bottom {
            return;
        }
        self.scroll_down(row, self.bottom, n);
        self.cursor.col = 0;
        self.cursor.pending_wrap = false;
    }

    fn delete_lines(&mut self, n: usize) {
        let row = self.cursor.row;
        if row < self.top || row > self.bottom {
            return;
        }
        let (bottom, bg) = (self.bottom, self.cursor.pen.bg);
        self.grid_mut().scroll_up(row, bottom, n, bg, None);
        self.cursor.col = 0;
        self.cursor.pending_wrap = false;
    }

    // --- modes and replies -----------------------------------------------

    fn set_private_mode(&mut self, mode: u16, on: bool) {
        match mode {
            1 => self.modes.app_cursor = on,
            6 => {
                self.modes.origin = on;
                self.goto_origin(0, 0);
            }
            7 => self.modes.autowrap = on,
            25 => self.modes.cursor_visible = on,
            47 => {
                if on {
                    self.enter_alt(false);
                } else {
                    self.leave_alt();
                }
            }
            1047 => {
                if on {
                    self.enter_alt(false);
                } else {
                    if self.alt_active {
                        self.alt.clear(Color::Default);
                    }
                    self.leave_alt();
                }
            }
            1048 => {
                if on {
                    self.save_cursor();
                } else {
                    self.restore_cursor();
                }
            }
            1049 => {
                if on {
                    if !self.alt_active {
                        self.save_cursor();
                        self.enter_alt(true);
                    }
                } else if self.alt_active {
                    self.leave_alt();
                    self.restore_cursor();
                }
            }
            1004 => self.modes.focus_events = on,
            2004 => self.modes.bracketed_paste = on,
            _ => {}
        }
    }

    fn set_mode(&mut self, mode: u16, on: bool) {
        match mode {
            4 => self.modes.insert = on,
            20 => self.modes.newline = on,
            _ => {}
        }
    }

    fn reply(&mut self, parts: &[&[u8]]) {
        for part in parts {
            self.responses.extend_from_slice(part);
        }
    }

    fn reply_number(&mut self, n: usize) {
        let mut buf = [0u8; 20];
        let mut i = buf.len();
        let mut n = n;
        loop {
            i -= 1;
            buf[i] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 {
                break;
            }
        }
        self.responses.extend_from_slice(&buf[i..]);
    }

    fn report_cursor(&mut self, private: bool) {
        let row = if self.modes.origin {
            self.cursor.row.saturating_sub(self.top)
        } else {
            self.cursor.row
        };
        let col = self.cursor.col;
        self.reply(&[if private { b"\x1b[?" } else { b"\x1b[" }]);
        self.reply_number(row + 1);
        self.reply(&[b";"]);
        self.reply_number(col + 1);
        self.reply(&[b"R"]);
    }

    fn set_title(&mut self, data: &[u8]) {
        let text = String::from_utf8_lossy(data);
        self.title.clear();
        self.title.push_str(&text);
        self.title_revision += 1;
    }

    // --- SGR -------------------------------------------------------------

    fn sgr(&mut self, params: &Params) {
        if params.is_empty() {
            self.cursor.pen = Pen::default();
            return;
        }
        let pen = &mut self.cursor.pen;
        let mut i = 0;
        let n = params.len();
        while i < n {
            let p = params.raw(i);
            i += 1;
            match p {
                0 => *pen = Pen::default(),
                1 => pen.flags.set(Flags::BOLD, true),
                2 => pen.flags.set(Flags::DIM, true),
                3 => pen.flags.set(Flags::ITALIC, true),
                4 => {
                    let style = if params.is_sub(i) {
                        let s = params.raw(i);
                        i += 1;
                        while params.is_sub(i) {
                            i += 1;
                        }
                        s
                    } else {
                        1
                    };
                    pen.flags = pen
                        .flags
                        .without(Flags::UNDERLINE.with(Flags::DOUBLE_UNDERLINE));
                    match style {
                        0 => {}
                        2 => pen.flags.set(Flags::DOUBLE_UNDERLINE, true),
                        _ => pen.flags.set(Flags::UNDERLINE, true),
                    }
                }
                5 | 6 => pen.flags.set(Flags::BLINK, true),
                7 => pen.flags.set(Flags::INVERSE, true),
                8 => pen.flags.set(Flags::HIDDEN, true),
                9 => pen.flags.set(Flags::STRIKE, true),
                21 => {
                    pen.flags.set(Flags::UNDERLINE, false);
                    pen.flags.set(Flags::DOUBLE_UNDERLINE, true);
                }
                22 => pen.flags.set(Flags::BOLD.with(Flags::DIM), false),
                23 => pen.flags.set(Flags::ITALIC, false),
                24 => pen
                    .flags
                    .set(Flags::UNDERLINE.with(Flags::DOUBLE_UNDERLINE), false),
                25 => pen.flags.set(Flags::BLINK, false),
                27 => pen.flags.set(Flags::INVERSE, false),
                28 => pen.flags.set(Flags::HIDDEN, false),
                29 => pen.flags.set(Flags::STRIKE, false),
                30..=37 => pen.fg = Color::Indexed((p - 30) as u8),
                39 => pen.fg = Color::Default,
                40..=47 => pen.bg = Color::Indexed((p - 40) as u8),
                49 => pen.bg = Color::Default,
                90..=97 => pen.fg = Color::Indexed((p - 90 + 8) as u8),
                100..=107 => pen.bg = Color::Indexed((p - 100 + 8) as u8),
                38 | 48 | 58 => {
                    let (color, next) = extended_color(params, i);
                    i = next;
                    if let Some(color) = color {
                        match p {
                            38 => pen.fg = color,
                            48 => pen.bg = color,
                            _ => {}
                        }
                    }
                }
                _ => {
                    // An unknown attribute's sub-parameters go with it.
                    while params.is_sub(i) {
                        i += 1;
                    }
                }
            }
        }
    }
}

/// The color of an extended color attribute whose kind is parameter `i`
/// (`5;n`, `2;r;g;b`, or their colon forms), and where the parameters after
/// it start.
fn extended_color(params: &Params, i: usize) -> (Option<Color>, usize) {
    if params.is_sub(i) {
        // Colon form: everything up to the next semicolon belongs to it.
        let mut end = i;
        while params.is_sub(end) {
            end += 1;
        }
        let got = &params.as_slice()[i..end];
        let color = match got {
            [5, n, ..] => Some(Color::Indexed((*n).min(255) as u8)),
            // With a color space id, then without.
            [2, _, r, g, b, ..] => Some(rgb(*r, *g, *b)),
            [2, r, g, b] => Some(rgb(*r, *g, *b)),
            _ => None,
        };
        return (color, end);
    }
    match params.raw(i) {
        5 if i + 1 < params.len() => (
            Some(Color::Indexed(params.raw(i + 1).min(255) as u8)),
            i + 2,
        ),
        2 if i + 3 < params.len() => (
            Some(rgb(params.raw(i + 1), params.raw(i + 2), params.raw(i + 3))),
            i + 4,
        ),
        _ => (None, params.len()),
    }
}

fn rgb(r: u16, g: u16, b: u16) -> Color {
    Color::Rgb(r.min(255) as u8, g.min(255) as u8, b.min(255) as u8)
}

/// Appends the text of `cells` to `out`, without the blanks it ends in or
/// the spacers of wide characters.
pub(crate) fn push_text(cells: &[Cell], out: &mut String) {
    let end = cells
        .iter()
        .rposition(|c| !c.is_char(' '))
        .map_or(0, |i| i + 1);
    for cell in &cells[..end] {
        if !cell.flags().contains(Flags::SPACER) {
            out.push(cell.ch());
        }
    }
}

impl Handler for Screen {
    #[inline]
    fn print(&mut self, c: char) {
        self.print_char(c);
    }

    #[inline]
    fn print_ascii(&mut self, run: &[u8]) {
        self.print_run(run);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x07 => self.bells += 1,
            0x08 => {
                self.cursor.col = self.cursor.col.saturating_sub(1);
                self.cursor.pending_wrap = false;
            }
            0x09 => self.tab_forward(1),
            0x0a..=0x0c => {
                self.index();
                if self.modes.newline {
                    self.cursor.col = 0;
                }
            }
            0x0d => {
                self.cursor.col = 0;
                self.cursor.pending_wrap = false;
            }
            0x0e => self.gl = 1,
            0x0f => self.gl = 0,
            _ => {}
        }
    }

    fn esc(&mut self, intermediates: &[u8], final_byte: u8) {
        match (intermediates, final_byte) {
            ([], b'7') => self.save_cursor(),
            ([], b'8') => self.restore_cursor(),
            ([], b'D') => self.index(),
            ([], b'E') => {
                self.index();
                self.cursor.col = 0;
            }
            ([], b'M') => self.reverse_index(),
            ([], b'c') => self.reset(),
            ([], b'H') => {
                let col = self.cursor.col;
                self.tabs[col] = true;
            }
            ([], b'=') => self.modes.app_keypad = true,
            ([], b'>') => self.modes.app_keypad = false,
            ([which @ (b'(' | b')')], set) => {
                let g = usize::from(*which == b')');
                self.charsets[g] = if set == b'0' {
                    Charset::DecGraphics
                } else {
                    Charset::Ascii
                };
            }
            ([b'#'], b'8') => {
                for row in 0..self.rows() {
                    self.grid_mut().row_mut(row).fill(Pen::default().cell('E'));
                }
                self.top = 0;
                self.bottom = self.rows() - 1;
                self.goto(0, 0);
            }
            _ => {}
        }
    }

    fn csi(&mut self, params: &Params, private: u8, intermediates: &[u8], final_byte: u8) {
        let n = |i: usize| usize::from(params.get(i, 1));
        match (private, intermediates, final_byte) {
            (0, [], b'A') => self.move_up(n(0)),
            (0, [], b'B' | b'e') => self.move_down(n(0)),
            (0, [], b'C' | b'a') => {
                let col = self.cursor.col + n(0);
                self.goto(self.cursor.row, col);
            }
            (0, [], b'D') => {
                let col = self.cursor.col.saturating_sub(n(0));
                self.goto(self.cursor.row, col);
            }
            (0, [], b'E') => {
                self.move_down(n(0));
                self.cursor.col = 0;
            }
            (0, [], b'F') => {
                self.move_up(n(0));
                self.cursor.col = 0;
            }
            (0, [], b'G' | b'`') => self.goto(self.cursor.row, n(0) - 1),
            (0, [], b'H' | b'f') => self.goto_origin(n(0) - 1, n(1) - 1),
            (0, [], b'd') => {
                let col = self.cursor.col;
                self.goto_origin(n(0) - 1, col);
            }
            (0 | b'?', [], b'J') => self.erase_display(params.raw(0)),
            (0 | b'?', [], b'K') => self.erase_line(params.raw(0)),
            (0, [], b'@') => self.insert_chars(n(0)),
            (0, [], b'P') => self.delete_chars(n(0)),
            (0, [], b'X') => {
                let (row, col) = (self.cursor.row, self.cursor.col);
                let end = (col + n(0)).min(self.cols());
                self.erase(row, col, end);
                self.cursor.pending_wrap = false;
            }
            (0, [], b'L') => self.insert_lines(n(0)),
            (0, [], b'M') => self.delete_lines(n(0)),
            (0, [], b'S') => self.scroll_up(self.top, self.bottom, n(0)),
            (0, [], b'T') if params.len() <= 1 => self.scroll_down(self.top, self.bottom, n(0)),
            (0, [], b'r') => {
                let rows = self.rows();
                let top = usize::from(params.get(0, 1)) - 1;
                let bottom = (usize::from(params.get(1, rows as u16)) - 1).min(rows - 1);
                if top < bottom {
                    self.top = top;
                    self.bottom = bottom;
                    self.goto_origin(0, 0);
                }
            }
            (0, [], b'm') => self.sgr(params),
            (0, [], b'n') => match params.raw(0) {
                5 => self.reply(&[b"\x1b[0n"]),
                6 => self.report_cursor(false),
                _ => {}
            },
            (b'?', [], b'n') if params.raw(0) == 6 => self.report_cursor(true),
            (0, [], b'c') if params.raw(0) == 0 => self.reply(&[b"\x1b[?62;22c"]),
            (b'>', [], b'c') if params.raw(0) == 0 => self.reply(&[b"\x1b[>1;10;0c"]),
            (0, [], b'g') => match params.raw(0) {
                0 => {
                    let col = self.cursor.col;
                    self.tabs[col] = false;
                }
                3 => self.tabs.fill(false),
                _ => {}
            },
            (0, [], b'I') => self.tab_forward(n(0)),
            (0, [], b'Z') => self.tab_back(n(0)),
            (0, [], b'b') => {
                if let Some(c) = self.last_char {
                    for _ in 0..n(0).min(65_535) {
                        self.print_char(c);
                    }
                }
            }
            (0, [], b'h' | b'l') => {
                for &mode in params.as_slice() {
                    self.set_mode(mode, final_byte == b'h');
                }
            }
            (b'?', [], b'h' | b'l') => {
                for &mode in params.as_slice() {
                    self.set_private_mode(mode, final_byte == b'h');
                }
            }
            (0, [], b's') => self.save_cursor(),
            (0, [], b'u') => self.restore_cursor(),
            (0, [b' '], b'q') => {
                self.cursor_shape = match params.raw(0) {
                    3 | 4 => CursorShape::Underline,
                    5 | 6 => CursorShape::Bar,
                    _ => CursorShape::Block,
                };
            }
            (0, [b'!'], b'p') => self.soft_reset(),
            _ => {}
        }
    }

    fn osc(&mut self, data: &[u8]) {
        let (code, rest) = match data.iter().position(|&b| b == b';') {
            Some(at) => (&data[..at], &data[at + 1..]),
            None => (data, &[][..]),
        };
        if matches!(code, b"0" | b"2") {
            self.set_title(rest);
        }
    }
}

/// A terminal's state: the parser between pieces of the stream, and the
/// screen it writes.
#[derive(Debug, Clone, Default)]
pub struct Terminal {
    parser: Parser,
    screen: Screen,
}

impl Terminal {
    /// A terminal `cols` by `rows` keeping up to `scrollback` lines.
    pub fn new(cols: usize, rows: usize, scrollback: usize) -> Terminal {
        Terminal {
            parser: Parser::new(),
            screen: Screen::new(cols, rows, scrollback),
        }
    }

    /// Reads what the program wrote.
    #[inline]
    pub fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut self.screen, bytes);
    }

    /// The screen.
    #[inline]
    pub fn screen(&self) -> &Screen {
        &self.screen
    }

    /// The screen, to change.
    #[inline]
    pub fn screen_mut(&mut self) -> &mut Screen {
        &mut self.screen
    }

    /// Makes the screen `cols` by `rows` (see [`Screen::resize`]).
    pub fn resize(&mut self, cols: usize, rows: usize) {
        self.screen.resize(cols, rows);
    }
}
