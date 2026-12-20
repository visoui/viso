//! A block's text drawn in pieces: a long text is cut at line breaks into
//! pieces of about [`PIECE_BYTES`], each a text node of its own, so an edit
//! lays out and draws again the pieces it falls in alone. The lines of the
//! pieces read as the block's one run of lines.

use std::ops::Range;

use viso_ui::{NodeId, TextLine, TextLines, TextSpan};

/// About how much of a block's text a piece holds before the next line
/// break ends it.
pub(crate) const PIECE_BYTES: usize = 4 << 10;

/// One piece of what a block draws.
#[derive(Debug)]
pub(crate) struct Piece {
    /// Its text node.
    pub node: NodeId,
    /// Where it runs in what the block draws.
    pub range: Range<usize>,
    /// The spans it was last given, in its own offsets.
    pub spans: Vec<TextSpan>,
    /// Its lines, once laid out from the text it draws now.
    pub lines: Option<TextLines>,
    /// Its top in the space of the block's text, and its first line's index
    /// among the block's, as of the last time its lines and those before it
    /// were known.
    pub top: f32,
    pub first: usize,
}

/// Where the pieces of a text `drawn` go once it replaces `old`, which
/// pieces over `ranges` drew: the pieces at the front and at the back the change does
/// not reach are kept, the back ones moved by how much the text grew; the
/// stretch between them is cut again. Returns the pieces kept at the front,
/// the index of the first kept at the back, and the ranges, in `drawn`, of
/// the pieces between.
pub(crate) fn recut<T>(
    old: &str,
    drawn: &str,
    pieces: &[T],
    range: impl Fn(&T) -> &Range<usize>,
) -> (usize, usize, Vec<Range<usize>>) {
    let (a, b) = (old.as_bytes(), drawn.as_bytes());
    let short = a.len().min(b.len());
    let same_front = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let same_back = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take(short - same_front)
        .take_while(|(x, y)| x == y)
        .count();
    // A piece kept at the back starts past the change's end, so the line
    // break ending the piece before it is unchanged too.
    let front = pieces.partition_point(|p| range(p).end <= same_front);
    let back = pieces[front..]
        .iter()
        .position(|p| range(p).start > a.len() - same_back)
        .map_or(pieces.len(), |k| front + k);
    let from = front.checked_sub(1).map_or(0, |k| range(&pieces[k]).end);
    let to = pieces
        .get(back)
        .map_or(b.len(), |p| range(p).start + b.len() - a.len());
    (front, back, cut(drawn, from..to))
}

/// The pieces `range` of `text` is cut in: each ends at the first line
/// break past [`PIECE_BYTES`] from its start, the last at the range's end.
pub(crate) fn cut(text: &str, range: Range<usize>) -> Vec<Range<usize>> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut at = range.start;
    while at < range.end {
        let past = at + PIECE_BYTES;
        let mut end = if past >= range.end {
            range.end
        } else {
            bytes[past..range.end]
                .iter()
                .position(|&c| c == b'\n')
                .map_or(range.end, |k| past + k + 1)
        };
        // A short tail goes with the piece before it.
        if range.end - end < PIECE_BYTES / 2 {
            end = range.end;
        }
        out.push(at..end);
        at = end;
    }
    out
}

/// What the node of the piece over `range` of `drawn` draws: a piece
/// before another ends at a line break, which would end its node's text
/// on a line of its own, so the node draws it without; a piece of a lone
/// line break draws `end`, so it still has a line.
pub(crate) fn node_text<'t>(drawn: &'t str, range: &Range<usize>, end: &'t str) -> &'t str {
    let text = &drawn[range.clone()];
    match text.strip_suffix('\n') {
        Some("") => end,
        Some(t) => t,
        None => text,
    }
}

/// The lines `lines`, laid out from the node text [`node_text`] made of
/// `piece`, as lines of `piece`: the line break its node leaves out ends
/// its last line again.
pub(crate) fn fit(mut lines: TextLines, piece: &str) -> TextLines {
    if piece.ends_with('\n')
        && let Some(last) = lines.lines.last_mut()
    {
        if piece.len() == 1 {
            last.range = 0..1;
            last.stops.retain(|s| s.0 == 0);
        } else {
            last.range.end += 1;
        }
    }
    lines
}

/// The spans of `spans` over `range`, in its own offsets, from the
/// `*next`th on; `*next` is left at the first that runs past it.
pub(crate) fn spans_over(
    spans: &[TextSpan],
    range: &Range<usize>,
    next: &mut usize,
) -> Vec<TextSpan> {
    while spans.get(*next).is_some_and(|s| s.range.end <= range.start) {
        *next += 1;
    }
    let mut out = Vec::new();
    for s in &spans[*next..] {
        if s.range.start >= range.end {
            break;
        }
        let a = s.range.start.max(range.start) - range.start;
        let b = s.range.end.min(range.end) - range.start;
        if a < b {
            out.push(TextSpan {
                range: a..b,
                style: s.style.clone(),
            });
        }
    }
    out
}

/// Gives each piece its top and its first line's index, from the heights
/// of the lines of those before it; `false`, and nothing changed, unless
/// every piece's lines are known.
pub(crate) fn stack(pieces: &mut [Piece]) -> bool {
    if pieces
        .iter()
        .any(|p| p.lines.as_ref().is_none_or(|l| l.lines.is_empty()))
    {
        return false;
    }
    let (mut top, mut first) = (0.0, 0);
    for p in pieces {
        p.top = top;
        p.first = first;
        let lines = &p.lines.as_ref().expect("known").lines;
        top += lines.last().map_or(0.0, |l| l.bottom);
        first += lines.len();
    }
    true
}

/// One line of a block's text, in the block's offsets and space.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Line<'a> {
    line: &'a TextLine,
    at: usize,
    top: f32,
}

impl<'a> Line<'a> {
    /// The offset of the first byte it draws.
    pub fn start(&self) -> usize {
        self.line.range.start + self.at
    }

    /// The offset past the last byte it draws, a line break ending it
    /// included.
    pub fn end(&self) -> usize {
        self.line.range.end + self.at
    }

    pub fn top(&self) -> f32 {
        self.line.top + self.top
    }

    pub fn bottom(&self) -> f32 {
        self.line.bottom + self.top
    }

    /// Its caret stops, left to right: an offset and the x a caret there
    /// stands at.
    pub fn stops(&self) -> impl Iterator<Item = (usize, f32)> + 'a {
        let at = self.at;
        self.line.stops.iter().map(move |&(o, x)| (o + at, x))
    }
}

/// The lines of a block's text, across its pieces.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Lines<'a> {
    pieces: &'a [Piece],
    len: usize,
}

impl<'a> Lines<'a> {
    /// The lines of `pieces`, stacked as [`stack`] left them; `None` unless
    /// each is known.
    pub fn of(pieces: &'a [Piece]) -> Option<Lines<'a>> {
        let last = pieces.last()?;
        let mut first = 0;
        for p in pieces {
            let lines = p.lines.as_ref().filter(|l| !l.lines.is_empty())?;
            if p.first != first {
                return None;
            }
            first += lines.lines.len();
        }
        Some(Lines {
            pieces,
            len: last.first + last.lines.as_ref().map_or(0, |l| l.lines.len()),
        })
    }

    pub fn len(&self) -> usize {
        self.len
    }

    fn line(&self, p: &'a Piece, k: usize) -> Line<'a> {
        Line {
            line: &p.lines.as_ref().expect("known").lines[k],
            at: p.range.start,
            top: p.top,
        }
    }

    fn lines_of(p: &Piece) -> &[TextLine] {
        &p.lines.as_ref().expect("known").lines
    }

    /// Line `k`, the last past them.
    pub fn get(&self, k: usize) -> Line<'a> {
        let k = k.min(self.len - 1);
        let i = self.pieces.partition_point(|p| p.first <= k) - 1;
        let p = &self.pieces[i];
        self.line(p, k - p.first)
    }

    /// The index of the first line ending past offset `c`, the last when
    /// none does.
    pub fn ending_past(&self, c: usize) -> usize {
        let i = self
            .pieces
            .partition_point(|p| p.range.end <= c)
            .min(self.pieces.len() - 1);
        let p = &self.pieces[i];
        let lines = Self::lines_of(p);
        let k = lines
            .partition_point(|l| l.range.end + p.range.start <= c)
            .min(lines.len() - 1);
        p.first + k
    }

    /// The index of the first line whose bottom is below `y`, the last when
    /// none is.
    pub fn below(&self, y: f32) -> usize {
        let i = self
            .pieces
            .partition_point(|p| {
                Self::lines_of(p)
                    .last()
                    .is_some_and(|l| l.bottom + p.top <= y)
            })
            .min(self.pieces.len() - 1);
        let p = &self.pieces[i];
        let lines = Self::lines_of(p);
        let k = lines
            .partition_point(|l| l.bottom + p.top <= y)
            .min(lines.len() - 1);
        p.first + k
    }

    /// The lines from `k` on.
    pub fn from(&self, k: usize) -> impl Iterator<Item = (usize, Line<'a>)> + '_ {
        (k..self.len).map(|k| (k, self.get(k)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(lines: usize) -> String {
        (0..lines)
            .map(|i| format!("line {i:05} of the block\n"))
            .collect()
    }

    #[test]
    fn pieces_end_at_line_breaks_past_their_size() {
        let t = text(1000);
        let cuts = cut(&t, 0..t.len());
        assert!(cuts.len() > 4);
        assert_eq!(cuts.first().unwrap().start, 0);
        assert_eq!(cuts.last().unwrap().end, t.len());
        for w in cuts.windows(2) {
            assert_eq!(w[0].end, w[1].start);
            assert!(t[..w[0].end].ends_with('\n'));
            assert!(w[0].len() >= PIECE_BYTES);
        }
    }

    #[test]
    fn an_edit_cuts_again_only_the_pieces_it_falls_in() {
        let old = text(3000);
        let pieces = cut(&old, 0..old.len());
        let recut = |new: &str| recut(&old, new, &pieces, |r| r);
        let mid = pieces[3].start + 7;
        let mut new = old.clone();
        new.insert_str(mid, "typed");
        let (front, back, between) = recut(&new);
        assert_eq!((front, back), (3, 4));
        assert_eq!(between, vec![pieces[3].start..pieces[3].end + 5]);
        // A line break taken out from between two pieces joins them.
        let joint = pieces[5].start - 1;
        let mut joined = old.clone();
        joined.remove(joint);
        let (front, back, between) = recut(&joined);
        assert_eq!((front, back), (4, 6));
        assert_eq!(between.first().unwrap().start, pieces[4].start);
        assert_eq!(between.last().unwrap().end, pieces[6].start - 1);
        assert!(between.iter().all(|r| joined[..r.end].ends_with('\n')));
        // Text added at the very end, after a last break.
        let mut grown = old.clone();
        grown.push_str("more");
        let (front, back, between) = recut(&grown);
        assert_eq!((front, back), (pieces.len(), pieces.len()));
        assert_eq!(between, vec![old.len()..grown.len()]);
    }
}
