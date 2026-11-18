//! Diffs: the fewest lines removed and added that turn one text into
//! another, the words that changed within a changed line, and the rows a
//! diff view lays them out in.
//!
//! Lines are compared as numbers: each distinct line is given one, once.
//! What the texts start and end with in common is set aside, and so are the
//! lines found on one side only — they cannot be part of what the texts
//! share — before Myers' algorithm finds the longest common subsequence of
//! what is left, in linear space, by the middle snake of each part. Both
//! keep the result minimal. A run of lines added or removed whole is then
//! slid, where the lines around it allow, to end on a blank line, as a
//! reader would cut it.
//!
//! In a changed run, removed and added lines are paired by how alike they
//! are, in order; a pair's words — runs of letters and digits, runs of
//! space, single other characters — are diffed the same way, and the bytes
//! of the words that differ are what a view highlights.

use std::collections::HashMap;
use std::hash::Hash;
use std::ops::Range;

/// What a run of a diff does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OpKind {
    /// The same on both sides.
    Equal,
    /// Only in the old text.
    Delete,
    /// Only in the new text.
    Insert,
}

/// A run of `len` items: of the old sequence from `old`, of the new from
/// `new` (where an insert's or a delete's other side stands).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Op {
    pub kind: OpKind,
    pub old: usize,
    pub new: usize,
    pub len: usize,
}

impl Op {
    /// The old items it covers: none for an insert.
    pub fn old_range(&self) -> Range<usize> {
        match self.kind {
            OpKind::Insert => self.old..self.old,
            _ => self.old..self.old + self.len,
        }
    }

    /// The new items it covers: none for a delete.
    pub fn new_range(&self) -> Range<usize> {
        match self.kind {
            OpKind::Delete => self.new..self.new,
            _ => self.new..self.new + self.len,
        }
    }
}

/// The runs that turn `a` into `b`, removing and adding as few items as can
/// be: equal runs, then deletes before inserts in each change.
pub fn diff<T: Eq + Hash>(a: &[T], b: &[T]) -> Vec<Op> {
    // Each distinct item a number.
    let mut ids: HashMap<&T, u32> = HashMap::with_capacity(a.len() + b.len());
    let mut id = |x| {
        let n = ids.len() as u32;
        *ids.entry(x).or_insert(n)
    };
    let a: Vec<u32> = a.iter().map(&mut id).collect();
    let b: Vec<u32> = b.iter().map(&mut id).collect();
    diff_ids(&a, &b, ids.len())
}

/// [`diff`] over numbered items, `count` numbers in all.
fn diff_ids(a: &[u32], b: &[u32], count: usize) -> Vec<Op> {
    let matches = lcs(a, b, count);
    ops_from(&matches, a.len(), b.len())
}

/// The matched runs of an LCS of `a` and `b`: `(old, new, len)`, in order.
fn lcs(a: &[u32], b: &[u32], count: usize) -> Vec<(usize, usize, usize)> {
    let mut out = Vec::new();
    // The common ends first.
    let pre = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let (ra, rb) = (&a[pre..], &b[pre..]);
    let suf = ra
        .iter()
        .rev()
        .zip(rb.iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (ma, mb) = (&ra[..ra.len() - suf], &rb[..rb.len() - suf]);
    if pre > 0 {
        out.push((0, 0, pre));
    }
    if !ma.is_empty() && !mb.is_empty() {
        // The items on one side only can match nothing: set aside.
        let mut in_a = vec![false; count];
        let mut in_b = vec![false; count];
        for &x in ma {
            in_a[x as usize] = true;
        }
        for &y in mb {
            in_b[y as usize] = true;
        }
        let (fa, ia): (Vec<u32>, Vec<usize>) = ma
            .iter()
            .enumerate()
            .filter(|(_, x)| in_b[**x as usize])
            .map(|(i, x)| (*x, i))
            .unzip();
        let (fb, ib): (Vec<u32>, Vec<usize>) = mb
            .iter()
            .enumerate()
            .filter(|(_, y)| in_a[**y as usize])
            .map(|(i, y)| (*y, i))
            .unzip();
        let mut pairs = Vec::new();
        let max = fa.len() + fb.len() + 2;
        let mut vf = vec![0isize; 2 * max + 2];
        let mut vb = vec![0isize; 2 * max + 2];
        myers(&fa, &fb, 0, 0, &mut vf, &mut vb, &mut pairs);
        // Back to the items' places, adjacent matches merged into runs.
        for (x, y, len) in pairs {
            for k in 0..len {
                let (i, j) = (pre + ia[x + k], pre + ib[y + k]);
                match out.last_mut() {
                    Some((pi, pj, pl)) if *pi + *pl == i && *pj + *pl == j => *pl += 1,
                    _ => out.push((i, j, 1)),
                }
            }
        }
    }
    if suf > 0 {
        let (i, j) = (a.len() - suf, b.len() - suf);
        match out.last_mut() {
            Some((pi, pj, pl)) if *pi + *pl == i && *pj + *pl == j => *pl += suf,
            _ => out.push((i, j, suf)),
        }
    }
    out
}

/// Finds the matched runs of `a` and `b` (at `ox`, `oy` in the whole) into
/// `out`, by their middle snake and the parts either side of it.
fn myers(
    a: &[u32],
    b: &[u32],
    ox: usize,
    oy: usize,
    vf: &mut [isize],
    vb: &mut [isize],
    out: &mut Vec<(usize, usize, usize)>,
) {
    // The common ends.
    let pre = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    if pre > 0 {
        out.push((ox, oy, pre));
    }
    let (a, b) = (&a[pre..], &b[pre..]);
    let suf = a
        .iter()
        .rev()
        .zip(b.iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    let (a, b) = (&a[..a.len() - suf], &b[..b.len() - suf]);
    let (ox, oy) = (ox + pre, oy + pre);
    if !a.is_empty() && !b.is_empty() {
        let (x0, y0, x1, y1) = middle_snake(a, b, vf, vb);
        myers(&a[..x0], &b[..y0], ox, oy, vf, vb, out);
        if x1 > x0 {
            out.push((ox + x0, oy + y0, x1 - x0));
        }
        myers(&a[x1..], &b[y1..], ox + x1, oy + y1, vf, vb, out);
    }
    if suf > 0 {
        out.push((ox + a.len(), oy + b.len(), suf));
    }
}

/// The middle snake of a shortest edit path from `a` to `b`, neither empty
/// and differing at both ends: from `(x0, y0)` to `(x1, y1)`.
fn middle_snake(
    a: &[u32],
    b: &[u32],
    vf: &mut [isize],
    vb: &mut [isize],
) -> (usize, usize, usize, usize) {
    let n = a.len() as isize;
    let m = b.len() as isize;
    let delta = n - m;
    let odd = delta & 1 != 0;
    let max = (n + m + 1) / 2 + 1;
    let off = max;
    let at = |k: isize| (k + off) as usize;
    vf[at(1)] = 0;
    vb[at(1)] = 0;
    for d in 0..=max {
        // Forward, from the top left.
        let mut k = -d;
        while k <= d {
            let mut x = if k == -d || (k != d && vf[at(k - 1)] < vf[at(k + 1)]) {
                vf[at(k + 1)]
            } else {
                vf[at(k - 1)] + 1
            };
            let mut y = x - k;
            let (sx, sy) = (x, y);
            while x < n && y < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            vf[at(k)] = x;
            let kr = delta - k;
            if odd && kr > -d && kr < d && x + vb[at(kr)] >= n {
                return (sx as usize, sy as usize, x as usize, y as usize);
            }
            k += 2;
        }
        // Backward, from the bottom right, in reversed places.
        let mut k = -d;
        while k <= d {
            let mut x = if k == -d || (k != d && vb[at(k - 1)] < vb[at(k + 1)]) {
                vb[at(k + 1)]
            } else {
                vb[at(k - 1)] + 1
            };
            let mut y = x - k;
            let (sx, sy) = (x, y);
            while x < n && y < m && a[(n - x - 1) as usize] == b[(m - y - 1) as usize] {
                x += 1;
                y += 1;
            }
            vb[at(k)] = x;
            let kf = delta - k;
            if !odd && kf >= -d && kf <= d && x + vf[at(kf)] >= n {
                return (
                    (n - x) as usize,
                    (m - y) as usize,
                    (n - sx) as usize,
                    (m - sy) as usize,
                );
            }
            k += 2;
        }
    }
    // A path always meets by `max`; this is not reached.
    (0, 0, 0, 0)
}

/// The runs of a diff of sequences `n` and `m` long with `matches` in
/// common.
fn ops_from(matches: &[(usize, usize, usize)], n: usize, m: usize) -> Vec<Op> {
    let mut ops = Vec::with_capacity(matches.len() * 3 + 2);
    let (mut i, mut j) = (0, 0);
    let change = |ops: &mut Vec<Op>, i: usize, j: usize, x: usize, y: usize| {
        if x > i {
            ops.push(Op {
                kind: OpKind::Delete,
                old: i,
                new: j,
                len: x - i,
            });
        }
        if y > j {
            ops.push(Op {
                kind: OpKind::Insert,
                old: x,
                new: j,
                len: y - j,
            });
        }
    };
    for &(x, y, len) in matches {
        change(&mut ops, i, j, x, y);
        if len > 0 {
            ops.push(Op {
                kind: OpKind::Equal,
                old: x,
                new: y,
                len,
            });
        }
        i = x + len;
        j = y + len;
    }
    change(&mut ops, i, j, n, m);
    ops
}

/// A text's lines: the bytes of each, without its break.
#[derive(Debug, Clone, Default)]
pub struct Lines {
    text: String,
    lines: Vec<Range<usize>>,
}

impl Lines {
    /// The lines of `text`, split at `\n`, a `\r` before it left out; a
    /// text ending in a break has an empty last line.
    pub fn new(text: &str) -> Lines {
        let mut lines = Vec::with_capacity(text.len() / 32 + 1);
        let mut start = 0;
        for (i, b) in text.bytes().enumerate() {
            if b == b'\n' {
                let end = if i > start && text.as_bytes()[i - 1] == b'\r' {
                    i - 1
                } else {
                    i
                };
                lines.push(start..end);
                start = i + 1;
            }
        }
        lines.push(start..text.len());
        Lines {
            text: text.to_owned(),
            lines,
        }
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Line `i`.
    pub fn line(&self, i: usize) -> &str {
        &self.text[self.lines[i].clone()]
    }

    /// Every line, in order.
    pub fn iter(&self) -> impl Iterator<Item = &str> + '_ {
        self.lines.iter().map(|r| &self.text[r.clone()])
    }
}

/// A changed line paired with the line that replaced it, and the bytes of
/// each that changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pair {
    pub old: usize,
    pub new: usize,
    pub old_words: Vec<Range<usize>>,
    pub new_words: Vec<Range<usize>>,
}

/// Lines changed together: `old` replaced by `new`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hunk {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

/// What a row of a diff view shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowKind {
    /// A line the same on both sides.
    Same,
    /// A line removed.
    Removed,
    /// A line added.
    Added,
    /// A removed line beside the line that replaced it.
    Changed,
}

/// A row of a diff view: the old line and the new line it shows, either
/// missing where the row has none on that side.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Row {
    pub kind: RowKind,
    pub old: Option<usize>,
    pub new: Option<usize>,
    /// The hunk it is in, for a changed row.
    pub hunk: Option<usize>,
}

/// How alike lines must be, 0 to 1, to be shown as one changed into the
/// other rather than one removed and one added.
const ALIKE: f32 = 0.4;

/// The largest changed run whose lines are paired by the best alignment
/// rather than in order: the alignment costs the product of its sides.
const ALIGN_CELLS: usize = 4096;

/// A diff of two texts by line, with the words of changed lines.
#[derive(Debug, Clone)]
pub struct Diff {
    old: Lines,
    new: Lines,
    ops: Vec<Op>,
    hunks: Vec<Hunk>,
    pairs: Vec<Pair>,
    /// The pair of each old line and of each new line, by line.
    old_pair: HashMap<usize, usize>,
    new_pair: HashMap<usize, usize>,
}

impl Diff {
    /// The diff turning `old` into `new`.
    pub fn new(old: &str, new: &str) -> Diff {
        let old = Lines::new(old);
        let new = Lines::new(new);
        let a: Vec<&str> = old.iter().collect();
        let b: Vec<&str> = new.iter().collect();
        let mut ops = diff(&a, &b);
        slide(&mut ops, &a, &b);
        let hunks = hunks_of(&ops);
        let mut pairs = Vec::new();
        for h in &hunks {
            pair_lines(&a, &b, h, &mut pairs);
        }
        let old_pair = pairs.iter().enumerate().map(|(k, p)| (p.old, k)).collect();
        let new_pair = pairs.iter().enumerate().map(|(k, p)| (p.new, k)).collect();
        Diff {
            old,
            new,
            ops,
            hunks,
            pairs,
            old_pair,
            new_pair,
        }
    }

    /// The old text's lines.
    pub fn old(&self) -> &Lines {
        &self.old
    }

    /// The new text's lines.
    pub fn new_lines(&self) -> &Lines {
        &self.new
    }

    /// The runs, over lines.
    pub fn ops(&self) -> &[Op] {
        &self.ops
    }

    /// The runs of changed lines.
    pub fn hunks(&self) -> &[Hunk] {
        &self.hunks
    }

    /// The changed lines shown as changed into one another.
    pub fn pairs(&self) -> &[Pair] {
        &self.pairs
    }

    /// Whether the texts are the same, line for line.
    pub fn is_empty(&self) -> bool {
        self.hunks.is_empty()
    }

    /// The lines removed and the lines added.
    pub fn counts(&self) -> (usize, usize) {
        self.hunks
            .iter()
            .fold((0, 0), |(r, a), h| (r + h.old.len(), a + h.new.len()))
    }

    /// The bytes of old line `line` that changed, when it is paired.
    pub fn old_words(&self, line: usize) -> &[Range<usize>] {
        self.old_pair
            .get(&line)
            .map_or(&[], |&k| &self.pairs[k].old_words)
    }

    /// The bytes of new line `line` that changed, when it is paired.
    pub fn new_words(&self, line: usize) -> &[Range<usize>] {
        self.new_pair
            .get(&line)
            .map_or(&[], |&k| &self.pairs[k].new_words)
    }

    /// The new text, from the old one and the runs: what a diff must give
    /// back.
    pub fn apply(&self) -> String {
        let mut out: Vec<&str> = Vec::with_capacity(self.new.len());
        for op in &self.ops {
            match op.kind {
                OpKind::Equal => out.extend(op.old_range().map(|i| self.old.line(i))),
                OpKind::Insert => out.extend(op.new_range().map(|i| self.new.line(i))),
                OpKind::Delete => {}
            }
        }
        out.join("\n")
    }

    /// The rows of one column, old and new lines interleaved: a changed
    /// run's removed lines, then its added ones.
    pub fn unified_rows(&self) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.old.len().max(self.new.len()) + 8);
        let hunk = 0;
        for op in &self.ops {
            match op.kind {
                OpKind::Equal => rows.extend((0..op.len).map(|k| Row {
                    kind: RowKind::Same,
                    old: Some(op.old + k),
                    new: Some(op.new + k),
                    hunk: None,
                })),
                OpKind::Delete => rows.extend(op.old_range().map(|i| Row {
                    kind: RowKind::Removed,
                    old: Some(i),
                    new: None,
                    hunk: Some(hunk),
                })),
                OpKind::Insert => rows.extend(op.new_range().map(|j| Row {
                    kind: RowKind::Added,
                    old: None,
                    new: Some(j),
                    hunk: Some(hunk),
                })),
            }
        }
        number_hunks(&mut rows);
        rows
    }

    /// The rows of two columns side by side: a paired line beside the line
    /// that replaced it, a line with no pair beside a gap.
    pub fn side_rows(&self) -> Vec<Row> {
        let mut rows = Vec::with_capacity(self.old.len().max(self.new.len()) + 8);
        let mut k = 0;
        let mut ops = self.ops.iter().peekable();
        while let Some(op) = ops.next() {
            match op.kind {
                OpKind::Equal => rows.extend((0..op.len).map(|d| Row {
                    kind: RowKind::Same,
                    old: Some(op.old + d),
                    new: Some(op.new + d),
                    hunk: None,
                })),
                OpKind::Delete | OpKind::Insert => {
                    // The change's lines, both sides.
                    let mut old = op.old_range();
                    let mut new = op.new_range();
                    if op.kind == OpKind::Delete
                        && let Some(next) = ops.peek()
                        && next.kind == OpKind::Insert
                    {
                        new = next.new_range();
                        ops.next();
                    }
                    if op.kind == OpKind::Insert {
                        old = op.old..op.old;
                    }
                    let (mut i, mut j) = (old.start, new.start);
                    while k < self.pairs.len() && self.pairs[k].old < old.start {
                        k += 1;
                    }
                    // Up to each pair, the lines before it alone; then the
                    // pair on one row.
                    while k < self.pairs.len() && self.pairs[k].old < old.end {
                        let p = &self.pairs[k];
                        side_gap(&mut rows, &mut i, p.old, &mut j, p.new);
                        rows.push(Row {
                            kind: RowKind::Changed,
                            old: Some(p.old),
                            new: Some(p.new),
                            hunk: Some(0),
                        });
                        i = p.old + 1;
                        j = p.new + 1;
                        k += 1;
                    }
                    side_gap(&mut rows, &mut i, old.end, &mut j, new.end);
                }
            }
        }
        number_hunks(&mut rows);
        rows
    }
}

/// The rows for old lines `i..old_end` and new lines `j..new_end`, none
/// paired: each beside a gap, removed ones first.
fn side_gap(rows: &mut Vec<Row>, i: &mut usize, old_end: usize, j: &mut usize, new_end: usize) {
    while *i < old_end {
        rows.push(Row {
            kind: RowKind::Removed,
            old: Some(*i),
            new: None,
            hunk: Some(0),
        });
        *i += 1;
    }
    while *j < new_end {
        rows.push(Row {
            kind: RowKind::Added,
            old: None,
            new: Some(*j),
            hunk: Some(0),
        });
        *j += 1;
    }
}

/// Numbers the hunks of `rows`: each run of changed rows one more.
fn number_hunks(rows: &mut [Row]) {
    let mut n = 0;
    let mut in_hunk = false;
    for r in rows {
        if r.kind == RowKind::Same {
            if in_hunk {
                n += 1;
            }
            in_hunk = false;
            r.hunk = None;
        } else {
            in_hunk = true;
            r.hunk = Some(n);
        }
    }
}

/// The runs of changed lines of `ops`.
fn hunks_of(ops: &[Op]) -> Vec<Hunk> {
    let mut out: Vec<Hunk> = Vec::new();
    let mut open: Option<Hunk> = None;
    for op in ops {
        match op.kind {
            OpKind::Equal => {
                if let Some(h) = open.take() {
                    out.push(h);
                }
            }
            _ => {
                let h = open.get_or_insert(Hunk {
                    old: op.old..op.old,
                    new: op.new..op.new,
                });
                h.old.end = h.old.end.max(op.old_range().end);
                h.new.end = h.new.end.max(op.new_range().end);
            }
        }
    }
    out.extend(open);
    out
}

/// Slides each run added or removed whole as far as the equal lines
/// around it allow to where a reader cuts a block: ending on a blank line,
/// else ending at the end of the text, else as low as it goes.
fn slide(ops: &mut Vec<Op>, a: &[&str], b: &[&str]) {
    let mut k = 0;
    while k < ops.len() {
        let op = ops[k];
        k += 1;
        if op.kind == OpKind::Equal {
            continue;
        }
        let k = k - 1;
        let equal = |o: Option<&Op>| o.filter(|o| o.kind == OpKind::Equal).map_or(0, |o| o.len);
        let prev_len = equal(k.checked_sub(1).and_then(|p| ops.get(p)));
        let next_len = equal(ops.get(k + 1));
        // A change of both sides does not slide.
        let other = |o: Option<&Op>| o.is_some_and(|o| o.kind != OpKind::Equal);
        if other(k.checked_sub(1).and_then(|p| ops.get(p))) || other(ops.get(k + 1)) {
            continue;
        }
        let lines = if op.kind == OpKind::Delete { a } else { b };
        let start = if op.kind == OpKind::Delete {
            op.old
        } else {
            op.new
        };
        let mut down = 0;
        while down < next_len && lines[start + down] == lines[start + op.len + down] {
            down += 1;
        }
        let mut up = 0;
        while up < prev_len && lines[start + op.len - 1 - up] == lines[start - 1 - up] {
            up += 1;
        }
        if down == 0 && up == 0 {
            continue;
        }
        // The lines of the text past its last break's empty line.
        let real = lines.len() - usize::from(lines.last().is_some_and(|l| l.is_empty()));
        let score = |shift: isize| {
            let end = (start as isize + op.len as isize - 1 + shift) as usize;
            if end < real && lines[end].trim().is_empty() {
                2
            } else if end + 1 == real {
                1
            } else {
                0
            }
        };
        let mut shift = down as isize;
        for s in (-(up as isize)..down as isize).rev() {
            if score(s) > score(shift) {
                shift = s;
            }
        }
        if shift == 0 {
            continue;
        }
        let move_by = |op: &mut Op, by: isize| {
            op.old = (op.old as isize + by) as usize;
            op.new = (op.new as isize + by) as usize;
        };
        move_by(&mut ops[k], shift);
        let moved = ops[k];
        // The equal lines the run moved past go to its other side, in a run
        // of their own when there was none there.
        if prev_len > 0 {
            ops[k - 1].len = (prev_len as isize + shift) as usize;
        } else {
            ops.insert(
                k,
                Op {
                    kind: OpKind::Equal,
                    old: op.old,
                    new: op.new,
                    len: shift as usize,
                },
            );
        }
        let k = if prev_len > 0 { k } else { k + 1 };
        if next_len > 0 {
            move_by(&mut ops[k + 1], shift);
            ops[k + 1].len = (next_len as isize - shift) as usize;
        } else {
            ops.insert(
                k + 1,
                Op {
                    kind: OpKind::Equal,
                    old: moved.old_range().end,
                    new: moved.new_range().end,
                    len: (-shift) as usize,
                },
            );
        }
    }
    ops.retain(|o| o.len > 0);
}

/// How alike two lines are, 0 to 1: the bytes they share, as a multiset,
/// over the longer's, their indentation left out.
fn alike(a: &str, b: &str) -> f32 {
    let (a, b) = (a.trim(), b.trim());
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut counts = [0i32; 256];
    for &c in a.as_bytes() {
        counts[c as usize] += 1;
    }
    let mut shared = 0;
    for &c in b.as_bytes() {
        let n = &mut counts[c as usize];
        if *n > 0 {
            *n -= 1;
            shared += 1;
        }
    }
    shared as f32 / a.len().max(b.len()) as f32
}

/// Pairs the removed and added lines of hunk `h` that are alike enough, in
/// order, the most alike first, into `out`.
fn pair_lines(a: &[&str], b: &[&str], h: &Hunk, out: &mut Vec<Pair>) {
    let (p, q) = (h.old.len(), h.new.len());
    if p == 0 || q == 0 {
        return;
    }
    let mut chosen: Vec<(usize, usize)> = Vec::new();
    if p * q <= ALIGN_CELLS {
        // The pairing, in order, whose likeness adds up the most.
        let w = q + 1;
        let mut best = vec![0f32; (p + 1) * w];
        let score = |i: usize, j: usize| {
            let s = alike(a[h.old.start + i], b[h.new.start + j]);
            if s >= ALIKE { s } else { f32::NEG_INFINITY }
        };
        let mut scores = vec![0f32; p * q];
        for i in 0..p {
            for j in 0..q {
                scores[i * q + j] = score(i, j);
            }
        }
        for i in (0..p).rev() {
            for j in (0..q).rev() {
                let take = scores[i * q + j] + best[(i + 1) * w + j + 1];
                best[i * w + j] = take.max(best[(i + 1) * w + j]).max(best[i * w + j + 1]);
            }
        }
        let (mut i, mut j) = (0, 0);
        while i < p && j < q {
            let here = best[i * w + j];
            let take = scores[i * q + j] + best[(i + 1) * w + j + 1];
            if scores[i * q + j].is_finite() && take >= here {
                chosen.push((i, j));
                i += 1;
                j += 1;
            } else if best[(i + 1) * w + j] >= here {
                i += 1;
            } else {
                j += 1;
            }
        }
    } else {
        for k in 0..p.min(q) {
            if alike(a[h.old.start + k], b[h.new.start + k]) >= ALIKE {
                chosen.push((k, k));
            }
        }
    }
    for (i, j) in chosen {
        let (old, new) = (h.old.start + i, h.new.start + j);
        let (old_words, new_words) = words(a[old], b[new]);
        out.push(Pair {
            old,
            new,
            old_words,
            new_words,
        });
    }
}

/// The words of `line`: runs of letters, digits and `_`, runs of space,
/// and single other characters, as byte ranges.
fn split_words(line: &str) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut chars = line.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        let class = |c: char| {
            if c.is_alphanumeric() || c == '_' {
                0
            } else if c.is_whitespace() {
                1
            } else {
                2
            }
        };
        let k = class(c);
        let mut end = i + c.len_utf8();
        if k != 2 {
            while let Some(&(j, d)) = chars.peek() {
                if class(d) != k {
                    break;
                }
                end = j + d.len_utf8();
                chars.next();
            }
        }
        out.push(i..end);
    }
    out
}

/// The bytes of `old` and of `new` in words that differ between them,
/// adjacent ones merged.
pub fn words(old: &str, new: &str) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let wa = split_words(old);
    let wb = split_words(new);
    let ta: Vec<&str> = wa.iter().map(|r| &old[r.clone()]).collect();
    let tb: Vec<&str> = wb.iter().map(|r| &new[r.clone()]).collect();
    let ops = diff(&ta, &tb);
    let mut ra: Vec<Range<usize>> = Vec::new();
    let mut rb: Vec<Range<usize>> = Vec::new();
    let push = |v: &mut Vec<Range<usize>>, r: Range<usize>| {
        if r.is_empty() {
            return;
        }
        match v.last_mut() {
            Some(l) if l.end == r.start => l.end = r.end,
            _ => v.push(r),
        }
    };
    for op in &ops {
        match op.kind {
            OpKind::Delete => {
                let r = op.old_range();
                push(&mut ra, wa[r.start].start..wa[r.end - 1].end);
            }
            OpKind::Insert => {
                let r = op.new_range();
                push(&mut rb, wb[r.start].start..wb[r.end - 1].end);
            }
            OpKind::Equal => {}
        }
    }
    (ra, rb)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The edit distance of `a` and `b` by the textbook table.
    fn distance(a: &[u8], b: &[u8]) -> usize {
        let mut t = vec![vec![0usize; b.len() + 1]; a.len() + 1];
        for i in (0..a.len()).rev() {
            for j in (0..b.len()).rev() {
                t[i][j] = if a[i] == b[j] {
                    t[i + 1][j + 1] + 1
                } else {
                    t[i + 1][j].max(t[i][j + 1])
                };
            }
        }
        a.len() + b.len() - 2 * t[0][0]
    }

    fn check(a: &[u8], b: &[u8]) {
        let ops = diff(a, b);
        let mut out = Vec::new();
        let (mut i, mut j) = (0, 0);
        let mut edits = 0;
        for op in &ops {
            assert_eq!(op.old, i, "{a:?} {b:?} {ops:?}");
            assert_eq!(op.new, j, "{a:?} {b:?} {ops:?}");
            match op.kind {
                OpKind::Equal => {
                    assert_eq!(&a[i..i + op.len], &b[j..j + op.len]);
                    out.extend_from_slice(&a[i..i + op.len]);
                    i += op.len;
                    j += op.len;
                }
                OpKind::Delete => {
                    i += op.len;
                    edits += op.len;
                }
                OpKind::Insert => {
                    out.extend_from_slice(&b[j..j + op.len]);
                    j += op.len;
                    edits += op.len;
                }
            }
        }
        assert_eq!((i, j), (a.len(), b.len()));
        assert_eq!(out, b);
        assert_eq!(edits, distance(a, b), "not minimal: {a:?} {b:?}");
    }

    #[test]
    fn the_runs_turn_one_into_the_other_with_the_fewest_edits() {
        check(b"", b"");
        check(b"abc", b"");
        check(b"", b"abc");
        check(b"abcabba", b"cbabac");
        check(b"abcdef", b"abcdef");
        check(b"xabcdefy", b"abcdef");
        check(b"aaaa", b"aa");
        let mut s = 7u64;
        let mut rand = |n: u64| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s % n
        };
        for _ in 0..2000 {
            let la = rand(14) as usize;
            let lb = rand(14) as usize;
            let a: Vec<u8> = (0..la).map(|_| b'a' + rand(4) as u8).collect();
            let b: Vec<u8> = (0..lb).map(|_| b'a' + rand(4) as u8).collect();
            check(&a, &b);
        }
    }

    #[test]
    fn a_text_diff_gives_the_new_text_back_minimally() {
        let mut s = 99u64;
        let mut rand = |n: u64| {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s % n
        };
        let pieces = ["", "}", "fn a() {", "x", "y", "  z", ""];
        for _ in 0..1500 {
            let text = |rand: &mut dyn FnMut(u64) -> u64| {
                let n = rand(12) as usize;
                let mut t: Vec<&str> = (0..n).map(|_| pieces[rand(7) as usize]).collect();
                let end = if rand(2) == 0 { "\n" } else { "" };
                t.push("");
                t.join("\n").trim_end_matches('\n').to_owned() + end
            };
            let old = text(&mut rand);
            let new = text(&mut rand);
            let d = Diff::new(&old, &new);
            assert_eq!(d.apply(), new, "{old:?} -> {new:?}");
            let (a, b): (Vec<&str>, Vec<&str>) =
                (d.old().iter().collect(), d.new_lines().iter().collect());
            let ids = |v: &[&str]| -> Vec<u8> {
                v.iter()
                    .map(|l| pieces.iter().position(|p| p == l).unwrap_or(9) as u8)
                    .collect()
            };
            let (removed, added) = d.counts();
            assert_eq!(
                removed + added,
                distance(&ids(&a), &ids(&b)),
                "{old:?} -> {new:?}"
            );
            // The runs follow one another over both texts.
            let (mut i, mut j) = (0, 0);
            for op in d.ops() {
                assert_eq!((op.old, op.new), (i, j), "{old:?} -> {new:?}");
                i = op.old_range().end;
                j = op.new_range().end;
                if op.kind == OpKind::Equal {
                    for k in 0..op.len {
                        assert_eq!(a[op.old + k], b[op.new + k]);
                    }
                }
            }
            assert_eq!((i, j), (a.len(), b.len()));
            // Every row of either layout shows each line once.
            for rows in [d.unified_rows(), d.side_rows()] {
                let olds: Vec<usize> = rows.iter().filter_map(|r| r.old).collect();
                let news: Vec<usize> = rows.iter().filter_map(|r| r.new).collect();
                assert_eq!(olds, (0..a.len()).collect::<Vec<_>>());
                assert_eq!(news, (0..b.len()).collect::<Vec<_>>());
            }
        }
    }

    #[test]
    fn a_block_added_after_another_is_cut_at_its_blank_line() {
        let old = "fn a() {\n}\n";
        let new = "fn a() {\n}\n\nfn b() {\n}\n";
        let d = Diff::new(old, new);
        assert_eq!(d.apply(), new);
        let added: Vec<&str> = d
            .ops()
            .iter()
            .filter(|o| o.kind == OpKind::Insert)
            .flat_map(|o| o.new_range().map(|j| d.new_lines().line(j)))
            .collect();
        assert_eq!(added, ["", "fn b() {", "}"]);
    }

    #[test]
    fn changed_lines_pair_and_their_words_differ() {
        let old = "let x = 1;\nkeep\nremoved entirely\n";
        let new = "let y = 1;\nkeep\n";
        let d = Diff::new(old, new);
        assert_eq!(d.counts(), (2, 1));
        assert_eq!(d.pairs().len(), 1);
        let p = &d.pairs()[0];
        assert_eq!((p.old, p.new), (0, 0));
        assert_eq!((p.old_words.len(), p.old_words[0].clone()), (1, 4..5));
        assert_eq!((p.new_words.len(), p.new_words[0].clone()), (1, 4..5));
        let side = d.side_rows();
        assert_eq!(side[0].kind, RowKind::Changed);
        assert_eq!(side[1].kind, RowKind::Same);
        assert_eq!(
            (side[2].kind, side[2].old, side[2].new),
            (RowKind::Removed, Some(2), None)
        );
        let unified = d.unified_rows();
        let kinds: Vec<RowKind> = unified.iter().map(|r| r.kind).collect();
        assert_eq!(
            kinds,
            [
                RowKind::Removed,
                RowKind::Added,
                RowKind::Same,
                RowKind::Removed,
                RowKind::Same
            ]
        );
        assert_eq!(unified[0].hunk, Some(0));
        assert_eq!(unified[3].hunk, Some(1));
    }
}
