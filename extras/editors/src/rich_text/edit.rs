//! Editing a rich text document: the selection over it, the edits a user
//! makes, and the history undo and redo walk.
//!
//! Every edit replaces a run of blocks — the ones the selection touches —
//! with what they become: typing and deleting in one block replace that
//! block, Enter replaces it with two, Backspace at a block's start two with
//! one. The history keeps, for each step, the blocks the step replaced and
//! how many it put in their place, so undo puts them back and redo the
//! other way; a step costs the blocks it touched, not the document. Typing
//! in one block is one step until the caret is moved, something else is
//! done, or a word ends with a space; deleting a character at a time the
//! same.

use std::collections::VecDeque;
use std::ops::Range;

use viso_ui::Rgba;

use super::model::{
    Block, BlockKind, DocPos, DocSelection, Document, Mark, MarkKind, next_grapheme, next_word_end,
    prev_grapheme, prev_word_start, word_at,
};

/// Where a caret motion goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Motion {
    /// A grapheme back, or the end of the block before.
    Left,
    /// A grapheme on, or the start of the block after.
    Right,
    /// The start of the word before.
    WordLeft,
    /// The end of the word after.
    WordRight,
    BlockStart,
    BlockEnd,
    DocStart,
    DocEnd,
}

/// What an undo step was, for which steps run together.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StepKind {
    Typing,
    Deleting,
    Other,
}

/// One undo step: the blocks from `at` it replaced, and how many it put in
/// their place.
#[derive(Debug, Clone)]
struct Step {
    at: usize,
    before: Vec<Block>,
    after: usize,
    sel_before: DocSelection,
    sel_after: DocSelection,
    kind: StepKind,
    /// Whether the next step like it joins it.
    open: bool,
}

impl Step {
    /// About how many bytes the blocks it keeps hold.
    fn bytes(&self) -> usize {
        self.before
            .iter()
            .map(|b| {
                std::mem::size_of::<Block>()
                    + b.text.capacity()
                    + b.marks.capacity() * std::mem::size_of::<crate::rich_text::MarkSpan>()
            })
            .sum()
    }
}

/// The steps undo and redo walk.
#[derive(Debug, Clone, Default)]
struct History {
    undo: VecDeque<Step>,
    redo: Vec<Step>,
    /// What the undo steps' blocks hold, in bytes.
    bytes: usize,
}

impl History {
    /// The most steps kept.
    const LIMIT: usize = 500;
    /// The most bytes the undo steps keep: past it the oldest go, the last
    /// always stays.
    const BUDGET: usize = 64 << 20;

    /// Keeps `step` as the last to undo, letting the oldest go past the
    /// limits.
    fn push_undo(&mut self, step: Step) {
        self.bytes += step.bytes();
        self.undo.push_back(step);
        while self.undo.len() > 1
            && (self.undo.len() > Self::LIMIT || self.bytes > Self::BUDGET)
            && let Some(old) = self.undo.pop_front()
        {
            self.bytes -= old.bytes();
        }
    }

    /// Takes the last step to undo.
    fn pop_undo(&mut self) -> Option<Step> {
        let step = self.undo.pop_back()?;
        self.bytes -= step.bytes();
        Some(step)
    }

    /// Whether a step of `kind` replacing `range`, from `sel`, joins the
    /// last one.
    fn joins(&self, kind: StepKind, range: &Range<usize>, sel: DocSelection) -> bool {
        let Some(last) = self.undo.back() else {
            return false;
        };
        kind != StepKind::Other
            && last.open
            && last.kind == kind
            && last.after == 1
            && range.len() == 1
            && range.start == last.at
            && sel == last.sel_after
    }

    fn close(&mut self) {
        if let Some(last) = self.undo.back_mut() {
            last.open = false;
        }
    }
}

/// A rich text document being edited: its selection, the marks the next
/// typed text takes, its undo history and any input method composition.
#[derive(Debug, Clone)]
pub struct RichText {
    pub(crate) doc: Document,
    sel: DocSelection,
    history: History,
    /// The marks typed text takes in place of those around the caret, set
    /// by toggling a mark at a caret.
    stored: Option<Vec<Mark>>,
    /// Whether Markdown typed into it turns into what it stands for.
    shortcuts: bool,
    /// The text an input method is composing at the caret, and its caret
    /// in it.
    preedit: Option<(String, usize)>,
}

impl Default for RichText {
    fn default() -> Self {
        RichText::new(Document::default())
    }
}

impl RichText {
    /// Edits `doc`, the caret at its start.
    pub fn new(doc: Document) -> RichText {
        RichText {
            doc,
            sel: DocSelection::default(),
            history: History::default(),
            stored: None,
            shortcuts: false,
            preedit: None,
        }
    }

    /// Edits a document of `blocks`.
    pub fn from_blocks(blocks: Vec<Block>) -> RichText {
        RichText::new(Document::new(blocks))
    }

    pub fn document(&self) -> &Document {
        &self.doc
    }

    pub(crate) fn document_mut(&mut self) -> &mut Document {
        &mut self.doc
    }

    pub fn selection(&self) -> DocSelection {
        self.sel
    }

    /// Selects `sel`, held to the document.
    pub fn set_selection(&mut self, sel: DocSelection) {
        self.sel = DocSelection::new(self.doc.clamp(sel.anchor), self.doc.clamp(sel.head));
        self.stored = None;
        self.history.close();
    }

    /// Puts the caret at `at`, or with `extend` the selection's end.
    pub fn place(&mut self, at: DocPos, extend: bool) {
        let at = self.doc.clamp(at);
        let anchor = if extend { self.sel.anchor } else { at };
        self.set_selection(DocSelection::new(anchor, at));
    }

    /// Turns Markdown typed into it into what it stands for: `# ` a
    /// heading, `- ` a list, `**x**` bold.
    pub fn set_shortcuts(&mut self, on: bool) {
        self.shortcuts = on;
    }

    pub fn shortcuts(&self) -> bool {
        self.shortcuts
    }

    pub fn can_undo(&self) -> bool {
        !self.history.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.history.redo.is_empty()
    }

    /// The text an input method is composing at the caret, and its caret.
    pub fn preedit(&self) -> Option<(&str, usize)> {
        self.preedit.as_ref().map(|(t, c)| (t.as_str(), *c))
    }

    /// Shows `text` composed at the caret, its caret `caret` bytes in; an
    /// empty one ends the composition. A selection gives way to it.
    pub fn set_preedit(&mut self, text: &str, caret: usize) {
        if text.is_empty() {
            self.preedit = None;
            return;
        }
        if !self.sel.is_caret() {
            self.delete_selection();
        }
        let mut caret = caret.min(text.len());
        while !text.is_char_boundary(caret) {
            caret -= 1;
        }
        self.preedit = Some((text.to_owned(), caret));
    }

    /// The marks text typed at the caret takes: those toggled at it, else
    /// those of the text before it (the text after it at a block's start),
    /// a link's left out.
    pub fn typing_marks(&self) -> Vec<Mark> {
        let (start, _) = self.sel.ordered();
        self.marks_for(start)
    }

    /// Makes `marks` the marks typed text takes until the caret moves.
    pub(crate) fn store_marks(&mut self, marks: Vec<Mark>) {
        self.stored = Some(marks);
    }

    fn marks_for(&self, at: DocPos) -> Vec<Mark> {
        if let Some(stored) = &self.stored {
            return stored.clone();
        }
        let block = &self.doc.blocks[at.block];
        if !block.kind.takes_marks() || block.text.is_empty() {
            return Vec::new();
        }
        let byte = if at.offset > 0 {
            prev_grapheme(&block.text, at.offset)
        } else {
            0
        };
        block
            .marks_over(byte)
            .filter(|m| m.kind() != MarkKind::Link)
            .cloned()
            .collect()
    }

    /// Replaces the blocks `range` with what `f` makes of them, as one
    /// undo step of `kind`; `f` is given them and their first index, and
    /// returns the selection after.
    pub(crate) fn change(
        &mut self,
        kind: StepKind,
        range: Range<usize>,
        f: impl FnOnce(&mut Vec<Block>, usize) -> DocSelection,
    ) {
        let total = self.doc.len();
        let sel_before = self.sel;
        let joins = self.history.joins(kind, &range, sel_before);
        let mut blocks = self.doc.take(range.clone());
        let before = (!joins).then(|| blocks.clone());
        let sel = f(&mut blocks, range.start);
        self.doc.put(range.start, blocks);
        let after = self.doc.len() - (total - range.len());
        self.sel = DocSelection::new(self.doc.clamp(sel.anchor), self.doc.clamp(sel.head));
        self.history.redo.clear();
        match before {
            None => {
                let last = self.history.undo.back_mut().expect("joined a step");
                last.sel_after = self.sel;
            }
            Some(before) => {
                self.history.close();
                self.history.push_undo(Step {
                    at: range.start,
                    before,
                    after,
                    sel_before,
                    sel_after: self.sel,
                    kind,
                    open: kind != StepKind::Other,
                });
            }
        }
    }

    /// The blocks the selection touches.
    fn touched(&self) -> Range<usize> {
        let (s, e) = self.sel.ordered();
        s.block..e.block + 1
    }

    /// Takes back the last step; whether there was one.
    pub fn undo(&mut self) -> bool {
        let Some(step) = self.history.pop_undo() else {
            return false;
        };
        let now = self.doc.take(step.at..step.at + step.after);
        let after = step.before.len();
        self.doc.put(step.at, step.before);
        self.history.redo.push(Step {
            at: step.at,
            before: now,
            after,
            sel_before: step.sel_after,
            sel_after: step.sel_before,
            kind: step.kind,
            open: false,
        });
        self.sel = DocSelection::new(
            self.doc.clamp(step.sel_before.anchor),
            self.doc.clamp(step.sel_before.head),
        );
        self.stored = None;
        true
    }

    /// Makes again the last step undone; whether there was one.
    pub fn redo(&mut self) -> bool {
        let Some(step) = self.history.redo.pop() else {
            return false;
        };
        let now = self.doc.take(step.at..step.at + step.after);
        let after = step.before.len();
        self.doc.put(step.at, step.before);
        self.history.push_undo(Step {
            at: step.at,
            before: now,
            after,
            sel_before: step.sel_after,
            sel_after: step.sel_before,
            kind: step.kind,
            open: false,
        });
        self.sel = DocSelection::new(
            self.doc.clamp(step.sel_before.anchor),
            self.doc.clamp(step.sel_before.head),
        );
        self.stored = None;
        true
    }

    /// Deletes what is selected, as a step of its own.
    pub fn delete_selection(&mut self) {
        if self.sel.is_caret() {
            return;
        }
        let (s, e) = self.sel.ordered();
        self.change(StepKind::Other, self.touched(), |blocks, base| {
            let at = delete_in(blocks, local(s, base), local(e, base));
            DocSelection::caret(global(at, base))
        });
    }

    /// Inserts `text` in place of the selection, as if pasted: each line
    /// after its first is a block of its own, but in a code block.
    pub fn insert_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let (s, _) = self.sel.ordered();
        let kind = self.doc.blocks[s.block].kind.clone();
        if text.contains('\n') && !matches!(kind, BlockKind::Code { .. }) {
            let next = kind.next();
            let fragment = text
                .split('\n')
                .map(|line| Block::new(next.clone(), line.trim_end_matches('\r')))
                .collect();
            self.insert_fragment(fragment);
            return;
        }
        self.insert_inline(text, StepKind::Other);
    }

    /// Types `text` at the caret: one undo step with the text typed before
    /// it, and with shortcuts on, Markdown turned into what it stands for.
    pub fn type_text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if text.contains('\n') {
            self.insert_text(text);
            return;
        }
        self.preedit = None;
        self.insert_inline(text, StepKind::Typing);
        if text.ends_with(char::is_whitespace) {
            self.history.close();
        }
        if self.shortcuts {
            let mut chars = text.chars();
            if let (Some(c), None) = (chars.next(), chars.next()) {
                super::shortcuts::typed(self, c);
            }
        }
    }

    fn insert_inline(&mut self, text: &str, kind: StepKind) {
        let (s, e) = self.sel.ordered();
        let marks = self.marks_for(s);
        let kind = if self.sel.is_caret() && self.doc.blocks[s.block].kind.holds_text() {
            kind
        } else {
            StepKind::Other
        };
        self.stored = if kind == StepKind::Typing {
            self.stored.take()
        } else {
            None
        };
        self.change(kind, self.touched(), |blocks, base| {
            let mut at = delete_in(blocks, local(s, base), local(e, base));
            if !blocks[at.block].kind.holds_text() {
                // Text typed on a rule goes into a paragraph after it.
                blocks.insert(at.block + 1, Block::paragraph(""));
                at = DocPos::new(at.block + 1, 0);
            }
            let block = &mut blocks[at.block];
            let marks: &[Mark] = if block.kind.takes_marks() {
                &marks
            } else {
                &[]
            };
            block.insert(at.offset, text, marks);
            DocSelection::caret(global(DocPos::new(at.block, at.offset + text.len()), base))
        });
    }

    /// Puts `fragment`'s blocks in place of the selection: the first joins
    /// the text before the selection, the last the text after it.
    pub fn insert_fragment(&mut self, mut fragment: Vec<Block>) {
        if fragment.is_empty() {
            self.delete_selection();
            return;
        }
        for b in &mut fragment {
            b.id = super::model::BlockId::NEW;
        }
        let (s, e) = self.sel.ordered();
        self.stored = None;
        self.change(StepKind::Other, self.touched(), |blocks, base| {
            let at = delete_in(blocks, local(s, base), local(e, base));
            let caret = splice_fragment(blocks, at, fragment);
            DocSelection::caret(global(caret, base))
        });
    }

    /// Deletes back from the caret a grapheme, or with `word` a word; at a
    /// block's start, it makes a list item, a heading or a quote a
    /// paragraph, or joins the block to the one before.
    pub fn backspace(&mut self, word: bool) {
        self.preedit = None;
        if !self.sel.is_caret() {
            self.delete_selection();
            return;
        }
        let at = self.sel.head;
        let block = &self.doc.blocks[at.block];
        if at.offset > 0 {
            let from = if word {
                prev_word_start(&block.text, at.offset)
            } else {
                prev_grapheme(&block.text, at.offset)
            };
            let kind = if word {
                StepKind::Other
            } else {
                StepKind::Deleting
            };
            self.change(kind, at.block..at.block + 1, |blocks, _| {
                blocks[0].delete(from..at.offset);
                DocSelection::caret(DocPos::new(at.block, from))
            });
            return;
        }
        let kind = block.kind.clone();
        match kind {
            k if k.depth().is_some_and(|d| d > 0) => {
                self.outdent();
                return;
            }
            BlockKind::Paragraph | BlockKind::Rule => {}
            _ => {
                self.change(StepKind::Other, at.block..at.block + 1, |blocks, _| {
                    blocks[0].set_kind(BlockKind::Paragraph);
                    DocSelection::caret(at)
                });
                return;
            }
        }
        if at.block == 0 {
            if kind == BlockKind::Rule && self.doc.len() > 1 {
                self.change(StepKind::Other, 0..1, |blocks, _| {
                    blocks.clear();
                    DocSelection::caret(DocPos::new(0, 0))
                });
            }
            return;
        }
        let b = at.block;
        self.change(StepKind::Other, b - 1..b + 1, |blocks, _| {
            let caret = join_blocks(blocks);
            DocSelection::caret(DocPos::new(b - 1 + caret.block, caret.offset))
        });
    }

    /// Deletes on from the caret a grapheme, or with `word` a word; at a
    /// block's end, it joins the block after to it.
    pub fn delete_forward(&mut self, word: bool) {
        self.preedit = None;
        if !self.sel.is_caret() {
            self.delete_selection();
            return;
        }
        let at = self.sel.head;
        let block = &self.doc.blocks[at.block];
        if at.offset < block.text.len() {
            let to = if word {
                next_word_end(&block.text, at.offset)
            } else {
                next_grapheme(&block.text, at.offset)
            };
            let kind = if word {
                StepKind::Other
            } else {
                StepKind::Deleting
            };
            self.change(kind, at.block..at.block + 1, |blocks, _| {
                blocks[0].delete(at.offset..to);
                DocSelection::caret(at)
            });
            return;
        }
        if at.block + 1 >= self.doc.len() {
            return;
        }
        let b = at.block;
        self.change(StepKind::Other, b..b + 2, |blocks, _| {
            let caret = join_blocks(blocks);
            DocSelection::caret(DocPos::new(b + caret.block, caret.offset))
        });
    }

    /// Breaks the block at the caret: a list item goes on as another, an
    /// empty one leaves its list; in a code block it breaks the line, and on
    /// an empty last line leaves the block.
    pub fn enter(&mut self) {
        self.preedit = None;
        if self.shortcuts && self.sel.is_caret() && super::shortcuts::entered(self) {
            return;
        }
        let (s, e) = self.sel.ordered();
        self.stored = None;
        let empty_item = self.sel.is_caret() && {
            let b = &self.doc.blocks[s.block];
            b.text.is_empty() && (b.kind.is_list() || b.kind == BlockKind::Quote)
        };
        if empty_item {
            let depth = self.doc.blocks[s.block].kind.depth().unwrap_or(0);
            if depth > 0 {
                self.outdent();
            } else {
                self.set_block_kind(BlockKind::Paragraph);
            }
            return;
        }
        self.change(StepKind::Other, self.touched(), |blocks, base| {
            let at = delete_in(blocks, local(s, base), local(e, base));
            let caret = split_at(blocks, at);
            DocSelection::caret(global(caret, base))
        });
    }

    /// Breaks the line at the caret within its block.
    pub fn line_break(&mut self) {
        let (s, _) = self.sel.ordered();
        if self.doc.blocks[s.block].kind.holds_text() {
            self.insert_inline("\n", StepKind::Other);
        }
    }

    /// The pieces of each block the selection covers: the block and the
    /// byte range of it.
    fn pieces(&self) -> Vec<(usize, Range<usize>)> {
        let (s, e) = self.sel.ordered();
        (s.block..=e.block)
            .map(|b| {
                let len = self.doc.blocks[b].text.len();
                let from = if b == s.block { s.offset } else { 0 };
                let to = if b == e.block { e.offset } else { len };
                (b, from..to)
            })
            .collect()
    }

    /// Whether every marked piece of the selection carries a mark of
    /// `kind`; at a caret, whether typed text would.
    pub fn has_mark(&self, kind: MarkKind) -> bool {
        if self.sel.is_caret() {
            return self.typing_marks().iter().any(|m| m.kind() == kind);
        }
        let mut any = false;
        for (b, r) in self.pieces() {
            let block = &self.doc.blocks[b];
            if r.is_empty() || !block.kind.takes_marks() {
                continue;
            }
            any = true;
            if !block.has_mark(r, kind) {
                return false;
            }
        }
        any
    }

    /// Takes `kind` off the selection when all of it has it, else puts it
    /// on; at a caret, toggles it for the text typed next. Only marks that
    /// carry nothing toggle.
    pub fn toggle_mark(&mut self, kind: MarkKind) {
        let Some(mark) = Mark::plain(kind) else {
            return;
        };
        if self.sel.is_caret() {
            let mut marks = self.typing_marks();
            if let Some(i) = marks.iter().position(|m| m.kind() == kind) {
                marks.remove(i);
            } else {
                marks.push(mark);
            }
            self.stored = Some(marks);
            self.history.close();
            return;
        }
        let on = !self.has_mark(kind);
        self.mark_pieces(kind, on.then_some(mark));
    }

    /// Puts `mark` on each marked piece of the selection, or with `None`
    /// takes `kind` off it.
    fn mark_pieces(&mut self, kind: MarkKind, mark: Option<Mark>) {
        let pieces = self.pieces();
        let sel = self.sel;
        self.change(StepKind::Other, self.touched(), |blocks, base| {
            for (b, r) in pieces {
                let block = &mut blocks[b - base];
                match &mark {
                    Some(m) => block.add_mark(r, m.clone()),
                    None => block.remove_mark(r, kind),
                }
            }
            sel
        });
    }

    /// The stretch of the block at the caret a mark of `kind` covers.
    fn span_at_caret(&self, kind: MarkKind) -> Option<Range<usize>> {
        let at = self.sel.head;
        let block = &self.doc.blocks[at.block];
        block
            .marks()
            .iter()
            .find(|s| s.mark.kind() == kind && s.start <= at.offset && at.offset <= s.end)
            .map(|s| s.range())
    }

    /// Links the selection to `href`, or with `None` unlinks it; at a
    /// caret, unlinks the link it is in.
    pub fn set_link(&mut self, href: Option<&str>) {
        self.set_carried(MarkKind::Link, href.map(|h| Mark::Link(h.into())));
    }

    /// Colors the selection `color`, or with `None` takes its color off.
    pub fn set_color(&mut self, color: Option<Rgba>) {
        self.set_carried(MarkKind::Color, color.map(Mark::Color));
    }

    fn set_carried(&mut self, kind: MarkKind, mark: Option<Mark>) {
        if self.sel.is_caret() {
            if mark.is_none()
                && let Some(r) = self.span_at_caret(kind)
            {
                let at = self.sel.head;
                self.change(StepKind::Other, at.block..at.block + 1, |blocks, _| {
                    blocks[0].remove_mark(r, kind);
                    DocSelection::caret(at)
                });
            }
            return;
        }
        self.mark_pieces(kind, mark);
    }

    /// Makes each block the selection touches a `kind`; a list item made
    /// another list item keeps its depth.
    pub fn set_block_kind(&mut self, kind: BlockKind) {
        let sel = self.sel;
        self.change(StepKind::Other, self.touched(), |blocks, _| {
            for b in blocks.iter_mut() {
                let k = match b.kind.depth() {
                    Some(d) if kind.is_list() => kind.with_depth(d),
                    _ => kind.clone(),
                };
                b.set_kind(k);
            }
            sel
        });
    }

    /// Nests each list item the selection touches a level deeper; whether
    /// it touches one.
    pub fn indent(&mut self) -> bool {
        self.nest(1)
    }

    /// Brings each list item the selection touches a level out, one at the
    /// top level out of its list; whether it touches one.
    pub fn outdent(&mut self) -> bool {
        self.nest(-1)
    }

    fn nest(&mut self, by: i8) -> bool {
        let touched = self.touched();
        if !self.doc.blocks[touched.clone()]
            .iter()
            .any(|b| b.kind.is_list())
        {
            return false;
        }
        let sel = self.sel;
        self.change(StepKind::Other, touched, |blocks, _| {
            for b in blocks.iter_mut() {
                let Some(d) = b.kind.depth() else {
                    continue;
                };
                if by < 0 && d == 0 {
                    b.set_kind(BlockKind::Paragraph);
                } else {
                    let d = (d as i8 + by).clamp(0, BlockKind::MAX_DEPTH as i8) as u8;
                    b.set_kind(b.kind.with_depth(d));
                }
            }
            sel
        });
        true
    }

    /// Checks task item `block`, or unchecks it.
    pub fn toggle_task(&mut self, block: usize) {
        let Some(BlockKind::Task { depth, checked }) =
            self.doc.blocks.get(block).map(|b| b.kind.clone())
        else {
            return;
        };
        let sel = self.sel;
        self.change(StepKind::Other, block..block + 1, |blocks, _| {
            blocks[0].set_kind(BlockKind::Task {
                depth,
                checked: !checked,
            });
            sel
        });
    }

    /// Moves the caret by `motion`, or with `extend` the selection's end. A
    /// selection a motion collapses goes to its end that way.
    pub fn move_by(&mut self, motion: Motion, extend: bool) {
        let doc = &self.doc;
        let head = self.sel.head;
        let (s, e) = self.sel.ordered();
        let text = &doc.blocks[head.block].text;
        let to = match motion {
            Motion::Left if !extend && !self.sel.is_caret() => s,
            Motion::Right if !extend && !self.sel.is_caret() => e,
            Motion::Left | Motion::WordLeft if head.offset == 0 => {
                if head.block == 0 {
                    head
                } else {
                    let b = head.block - 1;
                    DocPos::new(b, doc.blocks[b].text.len())
                }
            }
            Motion::Right | Motion::WordRight if head.offset >= text.len() => {
                if head.block + 1 >= doc.len() {
                    head
                } else {
                    DocPos::new(head.block + 1, 0)
                }
            }
            Motion::Left => DocPos::new(head.block, prev_grapheme(text, head.offset)),
            Motion::Right => DocPos::new(head.block, next_grapheme(text, head.offset)),
            Motion::WordLeft => DocPos::new(head.block, prev_word_start(text, head.offset)),
            Motion::WordRight => DocPos::new(head.block, next_word_end(text, head.offset)),
            Motion::BlockStart => DocPos::new(head.block, 0),
            Motion::BlockEnd => DocPos::new(head.block, text.len()),
            Motion::DocStart => doc.start(),
            Motion::DocEnd => doc.end(),
        };
        self.place(to, extend);
    }

    pub fn select_all(&mut self) {
        self.set_selection(DocSelection::new(self.doc.start(), self.doc.end()));
    }

    /// Selects the word at `at`.
    pub fn select_word(&mut self, at: DocPos) {
        let at = self.doc.clamp(at);
        let r = word_at(&self.doc.blocks[at.block].text, at.offset);
        self.set_selection(DocSelection::new(
            DocPos::new(at.block, r.start),
            DocPos::new(at.block, r.end),
        ));
    }

    /// Selects the block at `at`.
    pub fn select_block(&mut self, at: DocPos) {
        let b = self.doc.clamp(at).block;
        let len = self.doc.blocks[b].text.len();
        self.set_selection(DocSelection::new(DocPos::new(b, 0), DocPos::new(b, len)));
    }

    /// What is selected, as blocks: the first and last cut to the
    /// selection. A selection within one block is a paragraph of it.
    pub fn selected_blocks(&self) -> Vec<Block> {
        if self.sel.is_caret() {
            return Vec::new();
        }
        let pieces = self.pieces();
        let one = pieces.len() == 1;
        pieces
            .into_iter()
            .map(|(b, r)| {
                let mut block = self.doc.blocks[b].clone();
                block.id = super::model::BlockId::NEW;
                let len = block.text.len();
                block.delete(r.end..len);
                block.delete(0..r.start);
                if one && block.kind.holds_text() {
                    block.set_kind(BlockKind::Paragraph);
                }
                block
            })
            .collect()
    }

    /// What is selected as plain text, its blocks a line each.
    pub fn selected_text(&self) -> String {
        let blocks = self.selected_blocks();
        let mut out = String::new();
        for (i, b) in blocks.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(&b.text);
        }
        out
    }

    /// What is selected as Markdown.
    pub fn selected_markdown(&self) -> String {
        crate::markdown::to_markdown(&self.selected_blocks())
    }

    /// Inserts `text` as plain text in place of the selection.
    pub fn paste_text(&mut self, text: &str) {
        self.insert_text(&text.replace("\r\n", "\n"));
    }

    /// Inserts `markdown`, parsed, in place of the selection.
    pub fn paste_markdown(&mut self, markdown: &str) {
        let blocks = crate::markdown::parse(markdown);
        self.insert_fragment(blocks);
    }
}

/// `at` in the run of blocks from `base`.
fn local(at: DocPos, base: usize) -> DocPos {
    DocPos::new(at.block - base, at.offset)
}

/// `at`, in the run of blocks from `base`, in the document.
fn global(at: DocPos, base: usize) -> DocPos {
    DocPos::new(at.block + base, at.offset)
}

/// Deletes `s..e` from `blocks`; returns where it was.
fn delete_in(blocks: &mut Vec<Block>, s: DocPos, e: DocPos) -> DocPos {
    if s == e {
        return s;
    }
    if s.block == e.block {
        blocks[s.block].delete(s.offset..e.offset);
        return s;
    }
    let last_kind = blocks[e.block].kind.clone();
    let tail = blocks[e.block].split_off(e.offset, last_kind);
    blocks.drain(s.block + 1..=e.block);
    let first = &mut blocks[s.block];
    if !first.kind.holds_text() {
        blocks[s.block] = tail;
        return DocPos::new(s.block, 0);
    }
    let len = first.text.len();
    first.delete(s.offset..len);
    first.append(tail);
    s
}

/// Splits the block at `at` in two, the second of the kind that follows the
/// first; at the start of a block that holds text, an empty one goes before
/// it. Returns the caret after.
fn split_at(blocks: &mut Vec<Block>, at: DocPos) -> DocPos {
    let block = &mut blocks[at.block];
    if !block.kind.holds_text() {
        blocks.insert(at.block + 1, Block::paragraph(""));
        return DocPos::new(at.block + 1, 0);
    }
    if let BlockKind::Code { .. } = block.kind {
        if at.offset == block.text.len() && block.text.ends_with('\n') {
            // A second Enter on an empty last line leaves the block.
            let len = block.text.len();
            block.delete(len - 1..len);
            blocks.insert(at.block + 1, Block::paragraph(""));
            return DocPos::new(at.block + 1, 0);
        }
        block.insert(at.offset, "\n", &[]);
        return DocPos::new(at.block, at.offset + 1);
    }
    if at.offset == 0 && !block.text.is_empty() {
        let kind = match block.kind {
            BlockKind::Heading(_) => BlockKind::Paragraph,
            ref k => k.next(),
        };
        blocks.insert(at.block, Block::new(kind, ""));
        return DocPos::new(at.block + 1, 0);
    }
    let next = block.kind.next();
    let tail = block.split_off(at.offset, next);
    blocks.insert(at.block + 1, tail);
    DocPos::new(at.block + 1, 0)
}

/// Joins the second of two blocks to the first; a rule between goes.
/// Returns the caret after, in the run.
fn join_blocks(blocks: &mut Vec<Block>) -> DocPos {
    if !blocks[0].kind.holds_text() {
        blocks.remove(0);
        return DocPos::new(0, 0);
    }
    if !blocks[1].kind.holds_text() {
        blocks.remove(1);
        let len = blocks[0].text.len();
        return DocPos::new(0, len);
    }
    let second = blocks.remove(1);
    let len = blocks[0].text.len();
    blocks[0].append(second);
    DocPos::new(0, len)
}

/// Puts `fragment` in at `at`; returns the caret after.
fn splice_fragment(blocks: &mut Vec<Block>, at: DocPos, fragment: Vec<Block>) -> DocPos {
    let target = &blocks[at.block];
    if !target.kind.holds_text() {
        let n = fragment.len();
        let last_len = fragment.last().map_or(0, Block::len);
        blocks.splice(at.block + 1..at.block + 1, fragment);
        return DocPos::new(at.block + n, last_len);
    }
    let inline = fragment.len() == 1
        && fragment[0].kind.holds_text()
        && (fragment[0].kind == BlockKind::Paragraph || !target.is_empty());
    if inline {
        let piece = fragment.into_iter().next().expect("one block");
        let block = &mut blocks[at.block];
        let n = piece.text.len();
        insert_piece(block, at.offset, piece);
        return DocPos::new(at.block, at.offset + n);
    }
    let kind = blocks[at.block].kind.clone();
    let tail = blocks[at.block].split_off(at.offset, kind);
    let mut frag = fragment.into_iter();
    let first = frag.next().expect("a block");
    let head = &mut blocks[at.block];
    if head.is_empty() && (head.kind == BlockKind::Paragraph || !first.kind.holds_text()) {
        *head = first;
    } else {
        head.append(first);
    }
    let mut i = at.block;
    for b in frag {
        i += 1;
        blocks.insert(i, b);
    }
    let last = &mut blocks[i];
    let caret = DocPos::new(i, last.text.len());
    if !tail.is_empty() {
        if last.kind.holds_text() {
            last.append(tail);
        } else {
            blocks.insert(i + 1, tail);
        }
    }
    caret
}

/// Inserts `piece`'s text and marks into `block` at `at`.
fn insert_piece(block: &mut Block, at: usize, piece: Block) {
    block.insert(at, &piece.text, &[]);
    if block.kind.takes_marks() {
        for s in piece.marks {
            block.add_mark(s.start + at..s.end + at, s.mark);
        }
    }
}
