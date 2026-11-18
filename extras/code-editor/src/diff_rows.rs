//! A session showing a diff: its document is the rows of one column of a
//! diff view, a line a row, and the session knows what each row is.
//!
//! A row's text is the old or the new line it shows, or nothing for the
//! gap beside a line the other side has alone. Each side is highlighted
//! as the text it is, from its own line states, so a comment a removed
//! line opens colors the old lines after it and not the new ones. The
//! gutter numbers a row by its old line, its new line or both, and marks
//! what it added or removed. Runs of unchanged rows fold away but for a
//! few rows of context around each change.

use std::ops::Range;
use std::rc::Rc;

use crate::decoration::{Decoration, DecorationStyle};
use crate::diff::{Diff, Row, RowKind};
use crate::document::Document;
use crate::fold::Fold;
use crate::highlight::{Language, LineStates, Token};
use crate::selection::{Selection, Selections};
use crate::session::Session;
use crate::theme::Theme;

/// Which lines a column of a diff view shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiffSide {
    /// Old and new lines interleaved, in one column.
    Both,
    /// The old side, of two columns.
    Old,
    /// The new side, of two columns.
    New,
}

/// The decorations set a diff's colors go in.
pub const DIFF: &str = "diff";

/// What the session of a diff's column knows of its rows.
pub(crate) struct DiffPane {
    pub diff: Rc<Diff>,
    pub side: DiffSide,
    /// One a line of the document.
    pub rows: Vec<Row>,
    /// Each side's line states: the old text's and the new's.
    states: [LineStates; 2],
    /// The unchanged runs that fold, as the folds that hide them.
    pub runs: Vec<Fold>,
    /// The first row of each hunk.
    pub hunks: Vec<usize>,
    /// The digits of the longer side's line numbers.
    pub digits: u32,
    scratch: Vec<Token>,
}

impl DiffPane {
    /// The column `side` of `diff`'s rows, `rows` the layout's, with
    /// `context` unchanged rows kept around each change; and the text of
    /// its document.
    pub fn new(
        diff: Rc<Diff>,
        rows: Vec<Row>,
        side: DiffSide,
        context: usize,
    ) -> (DiffPane, String) {
        let mut text = String::with_capacity(diff.old().len().max(diff.new_lines().len()) * 32);
        for (k, r) in rows.iter().enumerate() {
            if k > 0 {
                text.push('\n');
            }
            if let Some((s, line)) = source(side, r) {
                text.push_str(side_line(&diff, s, line));
            }
        }
        let mut hunks = Vec::new();
        let mut runs = Vec::new();
        let mut same_from = None;
        let changed = rows.iter().any(|r| r.kind != RowKind::Same);
        for (k, r) in rows.iter().enumerate() {
            if r.kind == RowKind::Same {
                same_from.get_or_insert(k);
            } else {
                if let Some(s) = same_from.take() {
                    run_fold(s, k, rows.len(), context, &mut runs);
                }
                if k == 0 || rows[k - 1].hunk != r.hunk {
                    hunks.push(k);
                }
            }
        }
        if let Some(s) = same_from
            && changed
        {
            run_fold(s, rows.len(), rows.len(), context, &mut runs);
        }
        let longest = diff.old().len().max(diff.new_lines().len());
        let digits = (longest.max(1).ilog10() + 1).max(2);
        let states = [
            LineStates::new(diff.old().len()),
            LineStates::new(diff.new_lines().len()),
        ];
        let pane = DiffPane {
            diff,
            side,
            rows,
            states,
            runs,
            hunks,
            digits,
            scratch: Vec::new(),
        };
        (pane, text)
    }

    /// Forgets each side's line states: the language changed.
    pub fn reset_states(&mut self) {
        let (a, b) = (self.diff.old().len(), self.diff.new_lines().len());
        self.states = [LineStates::new(a), LineStates::new(b)];
    }

    /// The side and line row `line` shows, none for a gap.
    pub fn source(&self, line: usize) -> Option<(usize, usize)> {
        self.rows.get(line).and_then(|r| source(self.side, r))
    }

    /// Whether row `line` is a gap beside a line of the other side.
    pub fn is_gap(&self, line: usize) -> bool {
        self.source(line).is_none()
    }

    /// Row `line`'s tokens, lexed as the text of its side, into `out`.
    pub fn tokens(&mut self, language: &dyn Language, line: usize, out: &mut Vec<Token>) {
        out.clear();
        let Some((s, l)) = self.source(line) else {
            return;
        };
        let diff = &self.diff;
        let scratch = &mut self.scratch;
        let start = self.states[s].start_of(l, |i, st| {
            scratch.clear();
            language.line(st, side_line(diff, s, i), scratch)
        });
        language.line(start, side_line(diff, s, l), out);
    }

    /// The gutter of row `line`: its old line's number and its new one's,
    /// as this column shows them, and its mark.
    pub fn gutter(&self, line: usize) -> (Option<usize>, Option<usize>, Option<RowKind>) {
        let Some(r) = self.rows.get(line) else {
            return (None, None, None);
        };
        let (old, new) = match self.side {
            DiffSide::Both => (r.old, r.new),
            DiffSide::Old => (r.old, None),
            DiffSide::New => (None, r.new),
        };
        let kind = match (r.kind, self.side) {
            _ if self.is_gap(line) => None,
            (RowKind::Same, _) => None,
            (RowKind::Changed, DiffSide::Old) => Some(RowKind::Removed),
            (RowKind::Changed, _) => Some(RowKind::Added),
            (k, _) => Some(k),
        };
        (old.map(|n| n + 1), new.map(|n| n + 1), kind)
    }

    /// The unchanged run's fold row `line` is in, or heads.
    pub fn run_at(&self, line: usize) -> Option<Fold> {
        let i = self.runs.partition_point(|f| f.end < line);
        self.runs.get(i).filter(|f| f.start <= line).copied()
    }

    /// The decorations of the rows: what each added, removed and changed,
    /// and the gaps, in `theme`'s colors.
    pub fn decorations(&self, doc: &Document, theme: &Theme) -> Vec<Decoration> {
        let mut out = Vec::new();
        let whole = |range: Range<usize>, bg, mark| Decoration {
            range,
            style: DecorationStyle::Custom {
                background: Some(bg),
                underline: None,
                squiggle: false,
                gutter: mark,
                whole_line: true,
            },
            message: None,
        };
        let word = |range: Range<usize>, bg| Decoration {
            range,
            style: DecorationStyle::Custom {
                background: Some(bg),
                underline: None,
                squiggle: false,
                gutter: None,
                whole_line: false,
            },
            message: None,
        };
        for (k, r) in self.rows.iter().enumerate() {
            let range = doc.line_range(k);
            let Some((s, l)) = source(self.side, r) else {
                if r.kind != RowKind::Same {
                    out.push(whole(range, theme.diff_gap, None));
                }
                continue;
            };
            let removed = s == 0 && r.kind != RowKind::Same;
            let added = s == 1 && r.kind != RowKind::Same;
            if !(removed || added) {
                continue;
            }
            let (bg, mark, word_bg) = if removed {
                (
                    theme.diff_removed,
                    theme.diff_removed_mark,
                    theme.diff_removed_word,
                )
            } else {
                (
                    theme.diff_added,
                    theme.diff_added_mark,
                    theme.diff_added_word,
                )
            };
            out.push(whole(range.clone(), bg, Some(mark)));
            let words = if removed {
                self.diff.old_words(l)
            } else {
                self.diff.new_words(l)
            };
            for w in words {
                out.push(word(range.start + w.start..range.start + w.end, word_bg));
            }
        }
        out
    }
}

/// The side and line row `r` shows in column `side`.
fn source(side: DiffSide, r: &Row) -> Option<(usize, usize)> {
    match side {
        DiffSide::Old => r.old.map(|l| (0, l)),
        DiffSide::New => r.new.map(|l| (1, l)),
        DiffSide::Both => match r.kind {
            RowKind::Removed => r.old.map(|l| (0, l)),
            _ => r.new.map(|l| (1, l)),
        },
    }
}

/// Line `line` of side `side` of `diff`.
fn side_line(diff: &Diff, side: usize, line: usize) -> &str {
    if side == 0 {
        diff.old().line(line)
    } else {
        diff.new_lines().line(line)
    }
}

/// The fold of the unchanged rows `s..e` of `len`, but for `context` rows
/// next to a change, when it hides any.
fn run_fold(s: usize, e: usize, len: usize, context: usize, out: &mut Vec<Fold>) {
    let top = if s > 0 { context } else { 0 };
    let bottom = if e < len { context } else { 0 };
    let (hs, he) = (s + top, e.saturating_sub(bottom));
    if he >= hs + 2 {
        out.push(Fold {
            start: hs,
            end: he - 1,
        });
    }
}

impl Session {
    /// A read-only session showing column `side` of `diff` — one column of
    /// both sides, or one side of two — with `context` unchanged lines kept
    /// around each change, colored as `theme` says.
    pub fn for_diff(diff: Rc<Diff>, side: DiffSide, context: usize, theme: &Theme) -> Session {
        let rows = match side {
            DiffSide::Both => diff.unified_rows(),
            _ => diff.side_rows(),
        };
        let (pane, text) = DiffPane::new(diff, rows, side, context);
        let mut session = Session::new(&text);
        session.set_config(crate::session::Config {
            read_only: true,
            wrap: false,
            ..crate::session::Config::default()
        });
        session.set_diff(pane, theme);
        session
    }

    /// Shows `pane`'s rows: the document is already its text. Its colors
    /// are `theme`'s, and its unchanged runs fold.
    pub(crate) fn set_diff(&mut self, pane: DiffPane, theme: &Theme) {
        let decorations = pane.decorations(&self.doc, theme);
        self.decorations_mut().set(DIFF, decorations);
        let runs = pane.runs.clone();
        self.diff = Some(Box::new(pane));
        for f in runs {
            self.folds.add(f);
        }
        self.measure_all();
        self.relist();
    }

    /// Whether it shows a diff.
    pub fn is_diff(&self) -> bool {
        self.diff.is_some()
    }

    /// The gutter of line `line` in a diff: its old and new line numbers
    /// and what it added or removed.
    pub fn diff_gutter(
        &self,
        line: usize,
    ) -> Option<(Option<usize>, Option<usize>, Option<RowKind>)> {
        self.diff.as_ref().map(|p| p.gutter(line))
    }

    /// Which lines its column of a diff shows.
    pub fn diff_side(&self) -> Option<DiffSide> {
        self.diff.as_ref().map(|p| p.side)
    }

    /// The digits a diff's line numbers take.
    pub fn diff_digits(&self) -> Option<u32> {
        self.diff.as_ref().map(|p| p.digits)
    }

    /// The first line of each hunk of a diff.
    pub fn diff_hunks(&self) -> &[usize] {
        self.diff.as_ref().map_or(&[], |p| &p.hunks)
    }

    /// Whether line `line` is a gap beside a line of a diff's other side.
    pub fn is_gap(&self, line: usize) -> bool {
        self.diff.as_ref().is_some_and(|p| p.is_gap(line))
    }

    /// Moves the caret to the first line of the next change of a diff past
    /// the caret's line, or of the one before it; false when there is none.
    pub fn next_change(&mut self, back: bool) -> bool {
        let line = self.doc.line_of(self.sel.primary().head);
        let hunks = self.diff_hunks();
        let to = if back {
            let i = hunks.partition_point(|&h| h < line);
            i.checked_sub(1).map(|i| hunks[i])
        } else {
            let i = hunks.partition_point(|&h| h <= line);
            hunks.get(i).copied()
        };
        let Some(to) = to else {
            return false;
        };
        let at = self.doc.line_start(to);
        if self.folds.is_hidden(to) && self.folds.reveal(to..=to) {
            self.relist();
        }
        self.set_selections(Selections::new(vec![Selection::caret(at)], 0));
        true
    }

    /// The fold of the unchanged run line `line` is in, in a diff.
    pub(crate) fn diff_run(&self, line: usize) -> Option<Fold> {
        self.diff.as_ref().and_then(|p| p.run_at(line))
    }

    /// What a folded line's placeholder says: the lines it hides, in a
    /// diff.
    pub fn fold_label(&self, line: usize) -> String {
        match (&self.diff, self.folds.at(line)) {
            (Some(_), Some(f)) => format!("\u{22ef} {} unchanged lines", f.hidden()),
            _ => "\u{22ef}".to_owned(),
        }
    }

    /// The text of `range` with a diff's gaps left out.
    pub(crate) fn slice_shown(&self, range: Range<usize>) -> String {
        let Some(pane) = &self.diff else {
            return self.doc.slice(range).into_owned();
        };
        let (first, last) = (self.doc.line_of(range.start), self.doc.line_of(range.end));
        let mut parts = Vec::with_capacity(last - first + 1);
        for l in first..=last {
            if pane.is_gap(l) {
                continue;
            }
            let r = self.doc.line_range(l);
            let (a, b) = (r.start.max(range.start), r.end.min(range.end));
            parts.push(self.doc.slice(a..b.max(a)));
        }
        parts.join("\n")
    }

    /// Row `line`'s tokens in a diff, into `out`; false when it shows none.
    pub(crate) fn diff_tokens(&mut self, line: usize, out: &mut Vec<Token>) -> bool {
        let Some(pane) = self.diff.as_mut() else {
            return false;
        };
        pane.tokens(&*self.language, line, out);
        true
    }
}
