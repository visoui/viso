//! The drawn lines of a text node, for a control that draws its own caret
//! and selection over text it lays out as ordinary text nodes — a rich text
//! editor whose paragraphs are each a wrapping text run.
//!
//! A text field's caret and selection come from its buffer, resolved against
//! the lines its text was drawn with. A control that keeps its own document
//! has no buffer, so it asks here instead: a node that
//! [keeps its lines](NodeStore::keep_text_lines) is given, each time its text
//! is shaped or wrapped again, where each of its lines lies and the x of each
//! caret stop along it. A watch with [`NoticeKinds::TEXT_LINES`] on the node
//! or an ancestor of it hears of each new set
//! ([`Notice::TextLines`](crate::Notice::TextLines)), after the frame's layout.
//!
//! The table is cold: one entry for each node that keeps its lines, in slot
//! order, holding the lines as last drawn. Nodes that keep none pay nothing.
//!
//! [`NoticeKinds::TEXT_LINES`]: crate::NoticeKinds::TEXT_LINES

use std::ops::Range;

use crate::component::NodeStore;
use crate::node::NodeId;
use crate::text_edit::EditLayout;
use viso_text::{CaretAffinity, TextOffset, TextPosition};

/// The lines a text node was last drawn with, in the node's own space.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TextLines {
    /// The text the lines were laid out from: they hold for the node's text
    /// only while it is this.
    pub text: String,
    /// Its lines, top first.
    pub lines: Vec<TextLine>,
}

/// One drawn line of a text.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TextLine {
    /// The byte range of the text it draws, a hard break ending it included.
    pub range: Range<usize>,
    /// Its top and bottom, in the node's space.
    pub top: f32,
    pub bottom: f32,
    /// Its caret stops, left to right: the byte offset of each grapheme
    /// boundary it draws and the x a caret there stands at.
    pub stops: Vec<(usize, f32)>,
}

impl TextLines {
    /// The lines of `layout`, the drawn geometry of a text.
    pub fn from_layout(layout: &EditLayout<'_>) -> TextLines {
        let mut lines = Vec::with_capacity(layout.lines.len());
        for (row, line) in layout.lines.iter().enumerate() {
            let offset = layout.offsets.get(row).copied().unwrap_or(0.0);
            let top = layout.rows.get(row).copied().unwrap_or(0.0);
            let bottom = layout.rows.get(row + 1).copied().unwrap_or(top);
            let mut stops: Vec<(usize, f32)> = line
                .runs
                .iter()
                .flat_map(|run| run.caret_stops.iter())
                .map(|stop| (stop.offset.0, stop.inline_x * layout.font_size + offset))
                .collect();
            stops.sort_by(|a, b| a.1.total_cmp(&b.1).then(a.0.cmp(&b.0)));
            stops.dedup_by(|a, b| a.0 == b.0 && (a.1 - b.1).abs() < 0.01);
            let (start, end) = line.logical_range;
            if stops.is_empty() {
                // An empty line, a hard break alone, has its caret at its start.
                let x = line
                    .caret_x(TextPosition {
                        offset: TextOffset(start.0),
                        affinity: CaretAffinity::Downstream,
                    })
                    .unwrap_or(0.0);
                stops.push((start.0, x * layout.font_size + offset));
            }
            lines.push(TextLine {
                range: start.0..end.0,
                top,
                bottom,
                stops,
            });
        }
        TextLines {
            text: layout.text.to_owned(),
            lines,
        }
    }
}

/// The nodes that keep their lines, in slot order.
#[derive(Debug, Default)]
pub(crate) struct KeptLines {
    entries: Vec<(u32, Option<TextLines>)>,
    /// The nodes whose text was shaped again since the lines were last
    /// copied, waiting for the runtime to copy them.
    due: Vec<NodeId>,
    /// The nodes given new lines since the watches were last told.
    told: Vec<NodeId>,
}

impl KeptLines {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.due.clear();
        self.told.clear();
    }

    /// Forgets the slot `index`, freed or reused.
    pub(crate) fn forget(&mut self, index: u32) {
        if let Ok(at) = self.find(index) {
            self.entries.remove(at);
        }
    }

    fn find(&self, index: u32) -> Result<usize, usize> {
        self.entries.binary_search_by_key(&index, |e| e.0)
    }

    /// Whether slot `index` keeps its lines.
    #[inline]
    pub(crate) fn keeps(&self, index: u32) -> bool {
        !self.entries.is_empty() && self.find(index).is_ok()
    }

    /// Notes that `id`'s text was shaped again, when it keeps its lines.
    #[inline]
    pub(crate) fn shaped(&mut self, id: NodeId) {
        if self.keeps(id.index()) {
            self.due.push(id);
        }
    }

    /// The nodes given new lines since this was last asked.
    pub(crate) fn take_told(&mut self) -> Vec<NodeId> {
        let mut told = std::mem::take(&mut self.told);
        told.sort_unstable_by_key(|id| id.index());
        told.dedup();
        told
    }
}

impl NodeStore {
    /// Keep the lines text node `id` is drawn with, from its next shaping
    /// on ([`text_lines`](Self::text_lines)); a watch with
    /// [`NoticeKinds::TEXT_LINES`](crate::NoticeKinds::TEXT_LINES) on it or an
    /// ancestor hears of each new set.
    pub fn keep_text_lines(&mut self, id: NodeId) {
        if !self.arena().is_live(id) {
            return;
        }
        let kept = &mut self.text_lines;
        if let Err(at) = kept.find(id.index()) {
            kept.entries.insert(at, (id.index(), None));
        }
        // Lines already drawn are copied with the next shaping's.
        kept.due.push(id);
    }

    /// The lines text node `id` was last drawn with, if it keeps them and has
    /// been drawn.
    pub fn text_lines(&self, id: NodeId) -> Option<&TextLines> {
        if !self.arena().is_live(id) {
            return None;
        }
        let kept = &self.text_lines;
        let at = kept.find(id.index()).ok()?;
        kept.entries[at].1.as_ref()
    }

    /// Whether a node that keeps its lines was shaped again since they were
    /// last copied ([`take_text_lines_due`](Self::take_text_lines_due)).
    pub fn has_text_lines_due(&self) -> bool {
        !self.text_lines.due.is_empty()
    }

    /// The nodes that keep their lines and were shaped again since this was
    /// last asked: the runtime copies each one's drawn lines with
    /// [`set_text_lines`](Self::set_text_lines).
    pub fn take_text_lines_due(&mut self) -> Vec<NodeId> {
        let mut due = std::mem::take(&mut self.text_lines.due);
        due.sort_unstable_by_key(|id| id.index());
        due.dedup();
        due
    }

    /// Give node `id`, which keeps its lines, the lines it is now drawn with.
    /// Lines like those it holds change nothing; new ones are told to the
    /// watches after the frame's layout.
    pub fn set_text_lines(&mut self, id: NodeId, lines: TextLines) {
        if !self.arena().is_live(id) {
            return;
        }
        let kept = &mut self.text_lines;
        let Ok(at) = kept.find(id.index()) else {
            return;
        };
        if kept.entries[at].1.as_ref() == Some(&lines) {
            return;
        }
        kept.entries[at].1 = Some(lines);
        kept.told.push(id);
    }
}
