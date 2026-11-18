//! The diff view: two texts' diff in read-only editors, side by side or in
//! one column.
//!
//! Side by side, the old text is on the left and the new on the right, a
//! changed line beside the line that replaced it and a gap beside a line
//! one side has alone, so the rows line up; the two scroll together, and a
//! fold opened or closed in one is in the other. In one column a change's
//! removed lines come before its added ones. Either way rows are colored by
//! what they did, the words of a changed line that differ stand out, the
//! gutter numbers each row by its old and new lines and marks it, runs of
//! unchanged lines fold away but for a few lines around each change, and
//! F7 and Shift+F7 go to the next change and the one before. Each column
//! is a [`CodeEditor`]: it selects, copies — the gaps left out — and finds
//! as one does.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use viso_ui::{Axis, BuildCx, Component, FlexStyle, FontFamily, Sizing, StateWriter};

use super::{CodeEditor, EditorHandle, EditorSlot, code_editor};
use crate::diff::{Diff, RowKind};
use crate::diff_rows::{DiffPane, DiffSide};
use crate::highlight::Language;
use crate::session::Config;
use crate::theme::Theme;

/// How a diff view lays its rows out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum DiffLayout {
    /// The old text beside the new.
    #[default]
    SideBySide,
    /// One column, a change's removed lines before its added ones.
    Inline,
}

/// Where a built diff view puts its handle.
pub type DiffSlot = Rc<RefCell<Option<DiffHandle>>>;

/// A diff view of `old` against `new`.
pub fn diff_view(old: impl Into<String>, new: impl Into<String>) -> DiffView {
    DiffView {
        old: old.into(),
        new: new.into(),
        language: None,
        layout: DiffLayout::default(),
        context: 3,
        theme: Theme::default(),
        font_size: 13.0,
        family: FontFamily::Monospace,
        size: Sizing::fill(),
        slot: None,
        label: "Diff".into(),
    }
}

/// A diff view, to build.
pub struct DiffView {
    old: String,
    new: String,
    language: Option<Rc<dyn Language>>,
    layout: DiffLayout,
    context: usize,
    theme: Theme,
    font_size: f32,
    family: FontFamily,
    size: Sizing,
    slot: Option<DiffSlot>,
    label: String,
}

impl DiffView {
    /// Highlight both sides as `language`.
    pub fn language(mut self, language: Rc<dyn Language>) -> Self {
        self.language = Some(language);
        self
    }

    /// Lay the rows out as `layout` says.
    pub fn layout(mut self, layout: DiffLayout) -> Self {
        self.layout = layout;
        self
    }

    /// Keep `lines` unchanged lines in view either side of each change;
    /// the rest of a run folds.
    pub fn context(mut self, lines: usize) -> Self {
        self.context = lines;
        self
    }

    /// Look as `theme` says.
    pub fn theme(mut self, theme: Theme) -> Self {
        self.theme = theme;
        self
    }

    /// Text `size` dp tall.
    pub fn font_size(mut self, size: f32) -> Self {
        self.font_size = size.max(4.0);
        self
    }

    /// Draw in `family`, a monospace face.
    pub fn family(mut self, family: FontFamily) -> Self {
        self.family = family;
        self
    }

    /// Its size within its parent.
    pub fn size(mut self, size: Sizing) -> Self {
        self.size = size;
        self
    }

    /// Its accessible name.
    pub fn label(mut self, label: impl Into<String>) -> Self {
        self.label = label.into();
        self
    }

    /// Put its handle in `slot` when built. Built again into a slot showing
    /// the same texts, it keeps that view's diff, folds and cursors.
    pub fn handle(mut self, slot: &DiffSlot) -> Self {
        self.slot = Some(Rc::clone(slot));
        self
    }
}

/// A built diff view, to read and drive from outside it.
#[derive(Clone)]
pub struct DiffHandle {
    diff: Rc<Diff>,
    layout: DiffLayout,
    /// The texts it was built from.
    texts: Rc<(String, String)>,
    /// Each column's editor slot: the old side's first.
    slots: Vec<EditorSlot>,
}

impl DiffHandle {
    /// The diff it shows.
    pub fn diff(&self) -> &Diff {
        &self.diff
    }

    /// How it lays its rows out.
    pub fn layout(&self) -> DiffLayout {
        self.layout
    }

    /// Each column's editor, the old side's first.
    pub fn editors(&self) -> Vec<EditorHandle> {
        self.slots
            .iter()
            .filter_map(|s| s.borrow().clone())
            .collect()
    }

    /// Moves every column's caret to the next change past the caret, or
    /// the one before it, and brings it into view; false when there is
    /// none.
    pub fn next_change(&self, cx: &mut (impl StateWriter + ?Sized), back: bool) -> bool {
        let editors = self.editors();
        let Some(first) = editors.last() else {
            return false;
        };
        let moved = first.edit(cx, |s| s.next_change(back));
        if moved {
            let head = first.with(|s| s.selections().primary().head);
            let line = first.with(|s| s.doc().line_of(head));
            for e in &editors[..editors.len() - 1] {
                e.edit(cx, |s| {
                    let at = s.doc().line_start(line.min(s.doc().line_count() - 1));
                    s.set_selections(crate::Selections::new(vec![crate::Selection::caret(at)], 0));
                });
            }
        }
        moved
    }

    /// Opens every folded run of unchanged lines.
    pub fn expand_all(&self, cx: &mut (impl StateWriter + ?Sized)) {
        for e in self.editors() {
            e.edit(cx, |s| s.unfold_all());
        }
    }

    /// Folds every run of unchanged lines but for their context.
    pub fn collapse_all(&self, cx: &mut (impl StateWriter + ?Sized)) {
        for e in self.editors() {
            e.edit(cx, |s| s.fold_all());
        }
    }

    /// The rows it shows, a line each: each column's line numbers, marks
    /// and text, a folded run's placeholder in its place. For tests and
    /// tools.
    pub fn dump(&self) -> String {
        let editors = self.editors();
        let columns: Vec<Vec<String>> = editors
            .iter()
            .map(|e| {
                e.with(|s| {
                    (0..s.shown_lines())
                        .map(|row| {
                            let line = s.line_of_row(row);
                            let (old, new, kind) =
                                s.diff_gutter(line).unwrap_or((None, None, None));
                            let n = |v: Option<usize>| v.map_or(String::new(), |n| n.to_string());
                            let mark = match kind {
                                Some(RowKind::Removed) => '-',
                                Some(_) => '+',
                                None => ' ',
                            };
                            let numbers = match s.diff_side() {
                                Some(DiffSide::Both) => format!("{:>4} {:>4}", n(old), n(new)),
                                _ => format!("{:>4}", n(old.or(new))),
                            };
                            let text = if s.is_gap(line) {
                                "~".to_owned()
                            } else {
                                s.doc().line(line).into_owned()
                            };
                            let fold = if s.folds().at(line).is_some() {
                                format!(" {}", s.fold_label(line))
                            } else {
                                String::new()
                            };
                            format!("{numbers} {mark} {text}{fold}")
                        })
                        .collect()
                })
            })
            .collect();
        let width = columns
            .first()
            .filter(|_| columns.len() > 1)
            .map_or(0, |c| {
                c.iter().map(|l| l.chars().count()).max().unwrap_or(0)
            });
        let rows = columns.iter().map(Vec::len).max().unwrap_or(0);
        let mut out = String::new();
        for r in 0..rows {
            let mut line = String::new();
            for (k, c) in columns.iter().enumerate() {
                let cell = c.get(r).map_or("", String::as_str);
                if k > 0 {
                    line.push_str(" | ");
                }
                if k + 1 < columns.len() {
                    line.push_str(&format!("{cell:<width$}"));
                } else {
                    line.push_str(cell);
                }
            }
            out.push_str(line.trim_end());
            out.push('\n');
        }
        out
    }
}

impl Component for DiffView {
    fn build(&self, cx: &mut BuildCx<'_>) {
        // Built again on the texts it showed, it keeps its diff and its
        // columns' sessions.
        let kept = self.slot.as_ref().and_then(|slot| {
            slot.borrow().clone().filter(|h| {
                h.texts.0 == self.old && h.texts.1 == self.new && h.layout == self.layout
            })
        });
        let handle = kept.unwrap_or_else(|| {
            let columns = match self.layout {
                DiffLayout::SideBySide => 2,
                DiffLayout::Inline => 1,
            };
            DiffHandle {
                diff: Rc::new(Diff::new(&self.old, &self.new)),
                layout: self.layout,
                texts: Rc::new((self.old.clone(), self.new.clone())),
                slots: (0..columns).map(|_| EditorSlot::default()).collect(),
            }
        });
        let diff = Rc::clone(&handle.diff);
        let sides: &[DiffSide] = match self.layout {
            DiffLayout::SideBySide => &[DiffSide::Old, DiffSide::New],
            DiffLayout::Inline => &[DiffSide::Both],
        };
        let rows = match self.layout {
            DiffLayout::SideBySide => diff.side_rows(),
            DiffLayout::Inline => diff.unified_rows(),
        };
        cx.flex(
            FlexStyle {
                axis: Axis::Row,
                size: self.size,
                gap: if sides.len() > 1 { 2.0 } else { 0.0 },
                ..FlexStyle::default()
            },
            |cx| {
                for (k, &side) in sides.iter().enumerate() {
                    let (pane, text) =
                        DiffPane::new(Rc::clone(&diff), rows.clone(), side, self.context);
                    let theme = self.theme.clone();
                    let label = match side {
                        DiffSide::Old => format!("{} (old)", self.label),
                        DiffSide::New => format!("{} (new)", self.label),
                        DiffSide::Both => self.label.clone(),
                    };
                    let mut editor: CodeEditor = code_editor(text)
                        .config(Config {
                            read_only: true,
                            wrap: false,
                            ..Config::default()
                        })
                        .theme(self.theme.clone())
                        .font_size(self.font_size)
                        .family(self.family.clone())
                        .size(Sizing::fill())
                        .label(label)
                        .handle(&handle.slots[k])
                        .setup(move |s| s.set_diff(pane, &theme));
                    if let Some(language) = &self.language {
                        editor = editor.language(Rc::clone(language));
                    }
                    editor.build(cx);
                }
            },
        );
        // The columns scroll and fold together.
        let editors = handle.editors();
        if let [a, b] = editors.as_slice() {
            *a.0.peer.borrow_mut() = Some(Rc::downgrade(&b.0));
            *b.0.peer.borrow_mut() = Some(Rc::downgrade(&a.0));
        }
        if let Some(slot) = &self.slot {
            *slot.borrow_mut() = Some(handle);
        }
    }
}

/// The column beside `peer`'s, if it is still built.
pub(super) fn peer_of(peer: &RefCell<Option<Weak<super::Shared>>>) -> Option<Rc<super::Shared>> {
    peer.borrow().as_ref().and_then(Weak::upgrade)
}
