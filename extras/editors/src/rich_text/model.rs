//! The document a rich text editor edits: a sequence of blocks, each owning
//! its text and the marks over it.
//!
//! The text store is a rope whose leaves are blocks: an edit touches the
//! string of the one block it lands in (a paragraph is short), a split or a
//! merge touches two, and a block inserted or removed moves only the block
//! table, not the text of the others. Marks are byte ranges over their
//! block's text, kept sorted, disjoint per mark and merged when they touch;
//! an insertion or deletion shifts and trims them. Every offset an edit leaves
//! is a grapheme boundary.

use std::ops::Range;
use std::sync::Arc;

use unicode_segmentation::UnicodeSegmentation;
use viso_ui::Rgba;

/// A block's identity, unique within its document for as long as it lives;
/// undo brings a block back with its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BlockId(pub u64);

impl BlockId {
    /// The id of a block not yet in a document; it is given one when it
    /// joins.
    pub const NEW: BlockId = BlockId(0);
}

/// What a block is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockKind {
    Paragraph,
    /// A heading of level 1 to 6.
    Heading(u8),
    /// A bulleted list item, `depth` levels in.
    Bullet {
        depth: u8,
    },
    /// A numbered list item, `depth` levels in; the first of a run of them
    /// counts from `start`.
    Ordered {
        depth: u8,
        start: u32,
    },
    /// A list item with a check box.
    Task {
        depth: u8,
        checked: bool,
    },
    Quote,
    /// Preformatted text in a monospace face, in `language`; it takes no
    /// marks and its line breaks are its own.
    Code {
        language: String,
    },
    /// A horizontal rule: it holds no text.
    Rule,
}

impl BlockKind {
    /// The deepest a list item nests.
    pub const MAX_DEPTH: u8 = 7;

    /// A list item's depth.
    pub fn depth(&self) -> Option<u8> {
        match *self {
            BlockKind::Bullet { depth }
            | BlockKind::Ordered { depth, .. }
            | BlockKind::Task { depth, .. } => Some(depth),
            _ => None,
        }
    }

    /// Whether it is a list item.
    pub fn is_list(&self) -> bool {
        self.depth().is_some()
    }

    /// It at `depth`, when it is a list item.
    pub fn with_depth(&self, depth: u8) -> BlockKind {
        let depth = depth.min(Self::MAX_DEPTH);
        match *self {
            BlockKind::Bullet { .. } => BlockKind::Bullet { depth },
            BlockKind::Ordered { start, .. } => BlockKind::Ordered { depth, start },
            BlockKind::Task { checked, .. } => BlockKind::Task { depth, checked },
            ref other => other.clone(),
        }
    }

    /// Whether its text takes marks.
    pub fn takes_marks(&self) -> bool {
        !matches!(self, BlockKind::Code { .. } | BlockKind::Rule)
    }

    /// Whether it holds text.
    pub fn holds_text(&self) -> bool {
        !matches!(self, BlockKind::Rule)
    }

    /// The kind a block split off the end of this one takes: a list item
    /// another like it, unchecked; a heading or a rule a paragraph.
    pub fn next(&self) -> BlockKind {
        match *self {
            BlockKind::Bullet { depth } => BlockKind::Bullet { depth },
            BlockKind::Ordered { depth, .. } => BlockKind::Ordered { depth, start: 1 },
            BlockKind::Task { depth, .. } => BlockKind::Task {
                depth,
                checked: false,
            },
            BlockKind::Quote => BlockKind::Quote,
            BlockKind::Code { ref language } => BlockKind::Code {
                language: language.clone(),
            },
            _ => BlockKind::Paragraph,
        }
    }
}

/// What a stretch of text is drawn as.
#[derive(Debug, Clone, PartialEq)]
pub enum Mark {
    Bold,
    Italic,
    Underline,
    Strike,
    /// Inline code, in a monospace face.
    Code,
    /// A link to `href`.
    Link(Arc<str>),
    /// Text in a color of its own.
    Color(Rgba),
}

/// A mark's kind, whatever it carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MarkKind {
    Bold,
    Italic,
    Underline,
    Strike,
    Code,
    Link,
    Color,
}

impl Mark {
    pub fn kind(&self) -> MarkKind {
        match self {
            Mark::Bold => MarkKind::Bold,
            Mark::Italic => MarkKind::Italic,
            Mark::Underline => MarkKind::Underline,
            Mark::Strike => MarkKind::Strike,
            Mark::Code => MarkKind::Code,
            Mark::Link(_) => MarkKind::Link,
            Mark::Color(_) => MarkKind::Color,
        }
    }

    /// The mark of `kind` that carries nothing; `None` for a link or a
    /// color.
    pub fn plain(kind: MarkKind) -> Option<Mark> {
        Some(match kind {
            MarkKind::Bold => Mark::Bold,
            MarkKind::Italic => Mark::Italic,
            MarkKind::Underline => Mark::Underline,
            MarkKind::Strike => Mark::Strike,
            MarkKind::Code => Mark::Code,
            MarkKind::Link | MarkKind::Color => return None,
        })
    }
}

/// A mark over the bytes `start..end` of its block's text.
#[derive(Debug, Clone, PartialEq)]
pub struct MarkSpan {
    pub start: usize,
    pub end: usize,
    pub mark: Mark,
}

impl MarkSpan {
    pub fn new(range: Range<usize>, mark: Mark) -> MarkSpan {
        MarkSpan {
            start: range.start,
            end: range.end,
            mark,
        }
    }

    pub fn range(&self) -> Range<usize> {
        self.start..self.end
    }
}

/// One block: its kind, its text and the marks over it.
#[derive(Debug, Clone, PartialEq)]
pub struct Block {
    pub(crate) id: BlockId,
    pub kind: BlockKind,
    pub(crate) text: String,
    pub(crate) marks: Vec<MarkSpan>,
}

impl Block {
    /// A block of `kind` holding `text`, unmarked.
    pub fn new(kind: BlockKind, text: impl Into<String>) -> Block {
        let mut text = text.into();
        if !kind.holds_text() {
            text.clear();
        }
        Block {
            id: BlockId::NEW,
            kind,
            text,
            marks: Vec::new(),
        }
    }

    /// A paragraph holding `text`.
    pub fn paragraph(text: impl Into<String>) -> Block {
        Block::new(BlockKind::Paragraph, text)
    }

    /// It with `mark` over `range` of its text.
    pub fn with_mark(mut self, range: Range<usize>, mark: Mark) -> Block {
        self.add_mark(range, mark);
        self
    }

    pub fn id(&self) -> BlockId {
        self.id
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// Its marks, by start.
    pub fn marks(&self) -> &[MarkSpan] {
        &self.marks
    }

    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The marks over the byte at `at`.
    pub fn marks_over(&self, at: usize) -> impl Iterator<Item = &Mark> {
        self.marks
            .iter()
            .filter(move |s| s.start <= at && at < s.end)
            .map(|s| &s.mark)
    }

    /// Whether every byte of `range` carries a mark of `kind`; an empty
    /// range never does.
    pub fn has_mark(&self, range: Range<usize>, kind: MarkKind) -> bool {
        if range.is_empty() {
            return false;
        }
        let mut at = range.start;
        let mut spans: Vec<&MarkSpan> = self
            .marks
            .iter()
            .filter(|s| s.mark.kind() == kind && s.end > range.start && s.start < range.end)
            .collect();
        spans.sort_by_key(|s| s.start);
        for s in spans {
            if s.start > at {
                return false;
            }
            at = at.max(s.end);
        }
        at >= range.end
    }

    /// Puts `mark` over `range`, in place of any mark of its kind there.
    pub fn add_mark(&mut self, range: Range<usize>, mark: Mark) {
        let range = range.start.min(self.text.len())..range.end.min(self.text.len());
        if range.is_empty() || !self.kind.takes_marks() {
            return;
        }
        self.remove_mark(range.clone(), mark.kind());
        self.marks.push(MarkSpan::new(range, mark));
        self.normalize();
    }

    /// [`add_mark`](Self::add_mark) of each of `spans` in turn, at once
    /// where no two of a kind overlap, as a parse makes them.
    pub(crate) fn add_marks(&mut self, mut spans: Vec<MarkSpan>) {
        if !self.kind.takes_marks() {
            return;
        }
        let len = self.text.len();
        for s in &mut spans {
            s.start = s.start.min(len);
            s.end = s.end.min(len);
        }
        spans.retain(|s| s.start < s.end);
        let mut by_kind: Vec<(MarkKind, usize, usize)> = spans
            .iter()
            .chain(&self.marks)
            .map(|s| (s.mark.kind(), s.start, s.end))
            .collect();
        by_kind.sort_unstable();
        let apart = by_kind
            .windows(2)
            .all(|w| w[0].0 != w[1].0 || w[0].2 <= w[1].1);
        if !apart {
            for s in spans {
                self.add_mark(s.range(), s.mark);
            }
            return;
        }
        self.marks.extend(spans);
        self.normalize();
    }

    /// Takes every mark of `kind` off `range`.
    pub fn remove_mark(&mut self, range: Range<usize>, kind: MarkKind) {
        if range.is_empty() {
            return;
        }
        let mut out = Vec::with_capacity(self.marks.len() + 1);
        for s in self.marks.drain(..) {
            if s.mark.kind() != kind || s.end <= range.start || s.start >= range.end {
                out.push(s);
                continue;
            }
            if s.start < range.start {
                out.push(MarkSpan::new(s.start..range.start, s.mark.clone()));
            }
            if s.end > range.end {
                out.push(MarkSpan::new(range.end..s.end, s.mark));
            }
        }
        self.marks = out;
        self.normalize();
    }

    /// Inserts `text` at byte `at`, carrying `marks`, and shifts the marks
    /// after it.
    pub(crate) fn insert(&mut self, at: usize, text: &str, marks: &[Mark]) {
        if text.is_empty() || !self.kind.holds_text() {
            return;
        }
        let at = at.min(self.text.len());
        self.text.insert_str(at, text);
        let n = text.len();
        for s in &mut self.marks {
            if s.start >= at {
                s.start += n;
            }
            if s.end > at {
                s.end += n;
            }
        }
        // A mark that ended at `at` and is carried on joins its new part.
        for mark in marks {
            if self.kind.takes_marks() {
                self.add_mark(at..at + n, mark.clone());
            }
        }
        self.normalize();
    }

    /// Deletes the bytes `range`, shifting and trimming the marks.
    pub(crate) fn delete(&mut self, range: Range<usize>) {
        let range = range.start.min(self.text.len())..range.end.min(self.text.len());
        if range.is_empty() {
            return;
        }
        self.text.replace_range(range.clone(), "");
        let n = range.len();
        let shift = |x: usize| {
            if x <= range.start {
                x
            } else if x >= range.end {
                x - n
            } else {
                range.start
            }
        };
        for s in &mut self.marks {
            s.start = shift(s.start);
            s.end = shift(s.end);
        }
        self.normalize();
    }

    /// Splits it at `at`: it keeps the text before, and the block returned
    /// holds the rest, of kind `kind`.
    pub(crate) fn split_off(&mut self, at: usize, kind: BlockKind) -> Block {
        let at = at.min(self.text.len());
        let tail = self.text.split_off(at);
        let mut marks = Vec::new();
        let mut kept = Vec::with_capacity(self.marks.len());
        for s in self.marks.drain(..) {
            if s.end > at {
                marks.push(MarkSpan::new(
                    s.start.max(at) - at..s.end - at,
                    s.mark.clone(),
                ));
            }
            if s.start < at {
                kept.push(MarkSpan::new(s.start..s.end.min(at), s.mark));
            }
        }
        self.marks = kept;
        let mut block = Block::new(kind, tail);
        if block.kind.takes_marks() {
            block.marks = marks;
            block.normalize();
        }
        block
    }

    /// Appends `other`'s text and marks to its own.
    pub(crate) fn append(&mut self, other: Block) {
        if !self.kind.holds_text() {
            return;
        }
        let at = self.text.len();
        self.text.push_str(&other.text);
        if self.kind.takes_marks() {
            for s in other.marks {
                self.marks
                    .push(MarkSpan::new(s.start + at..s.end + at, s.mark));
            }
        }
        self.normalize();
    }

    /// Makes it a block of `kind`: a code block drops its marks, a rule its
    /// text.
    pub(crate) fn set_kind(&mut self, kind: BlockKind) {
        if !kind.holds_text() {
            self.text.clear();
        }
        if !kind.takes_marks() {
            self.marks.clear();
        }
        self.kind = kind;
    }

    /// Sorts the marks, drops the empty ones and merges those of one mark
    /// that touch.
    fn normalize(&mut self) {
        let len = self.text.len();
        self.marks.retain_mut(|s| {
            s.end = s.end.min(len);
            s.start < s.end
        });
        self.marks.sort_by_key(|s| (s.mark.kind(), s.start));
        let mut out: Vec<MarkSpan> = Vec::with_capacity(self.marks.len());
        for s in self.marks.drain(..) {
            match out.last_mut() {
                Some(last) if last.mark == s.mark && s.start <= last.end => {
                    last.end = last.end.max(s.end);
                }
                _ => out.push(s),
            }
        }
        out.sort_by_key(|s| (s.start, s.mark.kind()));
        self.marks = out;
    }
}

/// A place in a document: a block and a byte offset into its text, on a
/// grapheme boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct DocPos {
    pub block: usize,
    pub offset: usize,
}

impl DocPos {
    pub const fn new(block: usize, offset: usize) -> DocPos {
        DocPos { block, offset }
    }
}

/// A selection: where it was started and where it ends now, the caret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct DocSelection {
    pub anchor: DocPos,
    pub head: DocPos,
}

impl DocSelection {
    /// A caret at `at`.
    pub const fn caret(at: DocPos) -> DocSelection {
        DocSelection {
            anchor: at,
            head: at,
        }
    }

    pub const fn new(anchor: DocPos, head: DocPos) -> DocSelection {
        DocSelection { anchor, head }
    }

    pub fn is_caret(&self) -> bool {
        self.anchor == self.head
    }

    /// Its ends, the first first.
    pub fn ordered(&self) -> (DocPos, DocPos) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }
}

/// A run of the document's blocks replaced since the widget last drew it:
/// `removed` blocks from `at` gave way to `inserted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Splice {
    pub at: usize,
    pub removed: usize,
    pub inserted: usize,
}

/// A rich text document: its blocks, never none.
#[derive(Debug, Clone)]
pub struct Document {
    pub(crate) blocks: Vec<Block>,
    next_id: u64,
    /// What changed since the widget last drew, in order.
    splices: Vec<Splice>,
    /// Advances on every change.
    version: u64,
    /// How many blocks the last take took out.
    pending_take: usize,
}

impl Default for Document {
    fn default() -> Self {
        Document::new(Vec::new())
    }
}

impl PartialEq for Document {
    fn eq(&self, other: &Self) -> bool {
        self.blocks.len() == other.blocks.len()
            && self
                .blocks
                .iter()
                .zip(&other.blocks)
                .all(|(a, b)| a.kind == b.kind && a.text == b.text && a.marks == b.marks)
    }
}

impl Document {
    /// A document of `blocks`; an empty one holds an empty paragraph.
    pub fn new(blocks: Vec<Block>) -> Document {
        let mut doc = Document {
            blocks: Vec::new(),
            next_id: 1,
            splices: Vec::new(),
            version: 0,
            pending_take: 0,
        };
        doc.put(0, blocks);
        doc.splices.clear();
        doc
    }

    /// The blocks, top first.
    pub fn blocks(&self) -> &[Block] {
        &self.blocks
    }

    pub fn block(&self, i: usize) -> &Block {
        &self.blocks[i]
    }

    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.len() == 1 && self.blocks[0].text.is_empty()
    }

    /// Advances on every change.
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The index of the block `id`, if the document holds it.
    pub fn index_of(&self, id: BlockId) -> Option<usize> {
        self.blocks.iter().position(|b| b.id == id)
    }

    /// The document's text: its blocks' joined by line breaks.
    pub fn plain_text(&self) -> String {
        let mut out = String::new();
        for (i, b) in self.blocks.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            out.push_str(&b.text);
        }
        out
    }

    /// The first place in it.
    pub fn start(&self) -> DocPos {
        DocPos::new(0, 0)
    }

    /// The last place in it.
    pub fn end(&self) -> DocPos {
        let last = self.blocks.len() - 1;
        DocPos::new(last, self.blocks[last].text.len())
    }

    /// `at` held to the document: a block it has, a grapheme boundary of
    /// that block's text.
    pub fn clamp(&self, at: DocPos) -> DocPos {
        let block = at.block.min(self.blocks.len() - 1);
        let text = &self.blocks[block].text;
        let mut offset = at.offset.min(text.len());
        while !text.is_char_boundary(offset) {
            offset -= 1;
        }
        DocPos::new(block, offset)
    }

    /// Takes the blocks `range` out, for [`put`](Self::put) to replace.
    /// Their places stay, empty, so a put of as many blocks moves none
    /// after them.
    pub(crate) fn take(&mut self, range: Range<usize>) -> Vec<Block> {
        self.pending_take = range.len();
        self.blocks[range]
            .iter_mut()
            .map(|b| std::mem::replace(b, Block::paragraph("")))
            .collect()
    }

    /// Puts `blocks` in at `at`, where [`take`](Self::take) took the last
    /// run out; a block new to the document is given an id. The document
    /// keeps a block.
    pub(crate) fn put(&mut self, at: usize, mut blocks: Vec<Block>) {
        let removed = std::mem::take(&mut self.pending_take);
        for b in &mut blocks {
            if b.id == BlockId::NEW {
                b.id = BlockId(self.next_id);
                self.next_id += 1;
            } else {
                self.next_id = self.next_id.max(b.id.0 + 1);
            }
        }
        let mut inserted = blocks.len();
        self.blocks.splice(at..at + removed, blocks);
        if self.blocks.is_empty() {
            let mut b = Block::paragraph("");
            b.id = BlockId(self.next_id);
            self.next_id += 1;
            self.blocks.push(b);
            inserted += 1;
        }
        self.version += 1;
        self.splices.push(Splice {
            at,
            removed,
            inserted,
        });
    }

    /// What changed since this was last asked, in order.
    pub fn take_splices(&mut self) -> Vec<Splice> {
        std::mem::take(&mut self.splices)
    }
}

/// The grapheme boundary after `at` in `text`.
pub(crate) fn next_grapheme(text: &str, at: usize) -> usize {
    text[at..]
        .grapheme_indices(true)
        .nth(1)
        .map_or(text.len(), |(i, _)| at + i)
}

/// The grapheme boundary before `at` in `text`.
pub(crate) fn prev_grapheme(text: &str, at: usize) -> usize {
    text[..at]
        .grapheme_indices(true)
        .next_back()
        .map_or(0, |(i, _)| i)
}

/// Whether `s` is a word: it holds a letter or a digit.
fn is_word(s: &str) -> bool {
    s.chars().any(char::is_alphanumeric)
}

/// The end of the word at or after `at` in `text`.
pub(crate) fn next_word_end(text: &str, at: usize) -> usize {
    for (i, w) in text[at..].split_word_bound_indices() {
        if is_word(w) {
            return at + i + w.len();
        }
    }
    text.len()
}

/// The start of the word at or before `at` in `text`.
pub(crate) fn prev_word_start(text: &str, at: usize) -> usize {
    for (i, w) in text[..at].split_word_bound_indices().rev() {
        if is_word(w) {
            return i;
        }
    }
    0
}

/// The word around `at` in `text`, or the run of space or punctuation
/// there.
pub(crate) fn word_at(text: &str, at: usize) -> Range<usize> {
    let mut last = 0..0;
    for (i, w) in text.split_word_bound_indices() {
        let r = i..i + w.len();
        if r.contains(&at) {
            // Between a word and what follows, the word.
            if r.start == at && !is_word(w) && is_word(&text[last.clone()]) {
                return last;
            }
            return r;
        }
        last = r;
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_added_at_once_are_those_added_one_by_one() {
        let text = "abcdefghijklmnopqrstuvwxyz";
        let link = |u: &str| Mark::Link(u.into());
        let cases: Vec<Vec<MarkSpan>> = vec![
            // Apart, touching, nested of other kinds, past the end.
            vec![
                MarkSpan::new(0..3, Mark::Bold),
                MarkSpan::new(3..6, Mark::Bold),
                MarkSpan::new(1..8, Mark::Italic),
                MarkSpan::new(10..12, link("a")),
                MarkSpan::new(12..14, link("b")),
                MarkSpan::new(20..40, Mark::Strike),
                MarkSpan::new(5..5, Mark::Code),
            ],
            // Of a kind, overlapping: the later over the earlier.
            vec![
                MarkSpan::new(2..10, link("a")),
                MarkSpan::new(5..15, link("b")),
                MarkSpan::new(0..4, Mark::Bold),
            ],
        ];
        for spans in cases {
            let mut one = Block::paragraph(text);
            one.add_mark(15..18, Mark::Bold);
            let mut all = one.clone();
            for s in spans.clone() {
                one.add_mark(s.range(), s.mark);
            }
            all.add_marks(spans);
            assert_eq!(one.marks(), all.marks());
        }
    }
}
