//! Bidirectional text (UAX#9): resolve per-character embedding levels for a
//! paragraph, split logical direction runs for shaping, and reorder a *line*
//! from logical to visual order at display time.
//!
//! The UAX#9 algorithm — explicit embeddings and overrides, the isolate
//! initiators [`LRI`/`RLI`/`FSI`/`PDI`], paired-bracket resolution, neutral and
//! number handling — is standards-heavy, conformance-tested Unicode data, so
//! this module *wraps* `unicode-bidi` rather than reimplementing the rules (the
//! Ownership Ladder: prefer a proven algorithm for a Unicode primitive). What
//! this module owns is the typing — levels and offsets are typed
//! ([`BidiLevel`], [`TextOffset`]), base direction is an explicit enum rather
//! than a UI-locale guess — and the contract with the layers on either side.
//!
//! [`LRI`/`RLI`/`FSI`/`PDI`]: BaseDirection
//!
//! # Base direction is explicit, never guessed from the UI locale
//!
//! Each paragraph resolves under one [`BaseDirection`]: [`LeftToRight`],
//! [`RightToLeft`], or [`Auto`]. `Auto` is UAX#9 first-strong (rules P2/P3) —
//! the first strong directional character decides — *not* "the UI locale is
//! Arabic, so force RTL". Paragraph separators split the text into paragraphs,
//! each resolving its own base direction independently.
//!
//! [`LeftToRight`]: BaseDirection::LeftToRight
//! [`RightToLeft`]: BaseDirection::RightToLeft
//! [`Auto`]: BaseDirection::Auto
//!
//! # The boundary with shaping, and with line layout
//!
//! Shaping consumes *logical-order* direction runs: [`Self::direction_runs`]
//! yields runs keyed to source [`TextOffset`]s with their resolved level and
//! direction, and the source is never reversed before shaping — an RTL run is
//! handed to the shaper as-is with [`Direction::RightToLeft`], and the shaper
//! (not this layer) produces glyphs in visual order. Control characters
//! (embeddings, overrides, isolates) participate in resolution and stay in the
//! source; they are never deleted, so logical offsets remain stable for
//! copy/paste, IME, and the cluster mapping.
//!
//! Visual reordering is a *line* concern, applied only after line formation:
//! [`Self::visual_order`] reorders one line's characters (UAX#9 rule L2) on
//! demand. This module never eagerly reorders the whole paragraph, because a
//! paragraph spans many lines and each line reorders independently.

use unicode_bidi::{BidiClass, BidiInfo as UnicodeBidiInfo, Level};

use crate::shaping::Direction;
use crate::text_position::TextOffset;

/// The base direction a paragraph resolves under.
///
/// This is a deliberate input, not an inference: an editor or layout box states
/// the base direction it wants, and `Auto` defers to the text's own first
/// strong character (UAX#9 P2/P3) rather than to any ambient UI locale.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseDirection {
    /// First-strong: the first strong directional character in each paragraph
    /// sets its base level; a paragraph with no strong character is LTR.
    Auto,
    /// First-strong as [`Auto`](Self::Auto), but a paragraph with no strong
    /// character is RTL: the base of text laid out right to left.
    AutoRightToLeft,
    /// Force left-to-right base level for every paragraph.
    LeftToRight,
    /// Force right-to-left base level for every paragraph.
    RightToLeft,
}

impl BaseDirection {
    /// The `default_para_level` this base direction hands to `unicode-bidi`:
    /// `None` requests first-strong auto-detection, `Some(level)` forces it.
    fn default_level(self) -> Option<Level> {
        match self {
            BaseDirection::Auto | BaseDirection::AutoRightToLeft => None,
            BaseDirection::LeftToRight => Some(Level::ltr()),
            BaseDirection::RightToLeft => Some(Level::rtl()),
        }
    }

    /// The level a paragraph with no strong character takes.
    fn neutral_level(self) -> Level {
        match self {
            BaseDirection::Auto | BaseDirection::LeftToRight => Level::ltr(),
            BaseDirection::AutoRightToLeft | BaseDirection::RightToLeft => Level::rtl(),
        }
    }
}

/// A resolved UAX#9 embedding level. Even levels are left-to-right, odd levels
/// right-to-left; the value is the nesting depth of directional context.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BidiLevel(pub u8);

impl BidiLevel {
    /// Whether this level is right-to-left (odd).
    pub fn is_rtl(self) -> bool {
        self.0 % 2 == 1
    }

    /// The run direction this level implies.
    pub fn direction(self) -> Direction {
        if self.is_rtl() {
            Direction::RightToLeft
        } else {
            Direction::LeftToRight
        }
    }
}

/// One paragraph within the resolved text: its byte range and its base level.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paragraph {
    /// The paragraph's byte range in the source, `[start, end)`.
    pub start: TextOffset,
    pub end: TextOffset,
    /// The resolved base embedding level of the paragraph.
    pub base_level: BidiLevel,
}

/// A maximal logical-order run of one embedding level: the unit shaping splits
/// on. The range is a slice of the source in logical order — never reversed —
/// and `direction` tells the shaper which way to shape it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DirectionRun {
    /// The run's byte range in the source, `[start, end)`, in logical order.
    pub start: TextOffset,
    pub end: TextOffset,
    /// The run's resolved embedding level.
    pub level: BidiLevel,
    /// The direction the run shapes in, derived from `level`.
    pub direction: Direction,
}

/// Resolved bidirectional levels for a run of paragraph source text.
///
/// Holds the per-byte embedding levels and paragraph boundaries `unicode-bidi`
/// resolved, keyed back to typed [`TextOffset`]s. Cheap to query; visual
/// reordering is deferred to [`Self::visual_order`] per line.
#[derive(Debug)]
pub struct BidiInfo {
    /// Owned source, so levels/paragraphs outlive the caller's borrow.
    text: String,
    /// Per-byte resolved embedding levels *before* rule L1, one per byte of
    /// `text`. L1 (resetting separators and trailing whitespace to the paragraph
    /// level) is a per-line rule, applied on demand in line queries.
    levels: Vec<Level>,
    /// Per-byte bidi classes, retained so rule L1 can be applied per line.
    /// Empty when every level is 0 under a left-to-right base, where L1 has
    /// nothing to reset.
    original_classes: Vec<unicode_bidi::BidiClass>,
    /// Paragraph boundaries and base levels, in logical order.
    paragraphs: Vec<Paragraph>,
    /// Whether any character resolved to an RTL level. When false, the text is
    /// pure LTR and both shaping and line reorder can take the trivial path.
    has_rtl: bool,
}

impl BidiInfo {
    /// Resolve embedding levels for `text` under `base`.
    ///
    /// Splits into paragraphs on paragraph separators, resolves each paragraph's
    /// base direction (first-strong for [`BaseDirection::Auto`]) and every
    /// character's level, and retains the result for level and reorder queries.
    pub fn resolve(text: &str, base: BaseDirection) -> Self {
        // ASCII has no right-to-left letter and no embedding control, so
        // under a left-to-right or first-strong base each of its paragraphs
        // resolves to level 0 throughout; they part after each paragraph
        // separator, as the full algorithm parts them.
        if !text.is_empty()
            && text.is_ascii()
            && matches!(base, BaseDirection::Auto | BaseDirection::LeftToRight)
        {
            let bytes = text.as_bytes();
            let mut paragraphs = Vec::new();
            let mut start = 0;
            for (i, &b) in bytes.iter().enumerate() {
                if matches!(b, b'\n' | b'\r' | 0x1c..=0x1e) {
                    paragraphs.push(Paragraph {
                        start: TextOffset(start),
                        end: TextOffset(i + 1),
                        base_level: BidiLevel(0),
                    });
                    start = i + 1;
                }
            }
            if start < text.len() {
                paragraphs.push(Paragraph {
                    start: TextOffset(start),
                    end: TextOffset(text.len()),
                    base_level: BidiLevel(0),
                });
            }
            return Self {
                text: text.to_owned(),
                levels: vec![Level::ltr(); text.len()],
                original_classes: Vec::new(),
                paragraphs,
                has_rtl: false,
            };
        }
        Self::resolve_full(text, base)
    }

    /// [`Self::resolve`] by the full algorithm.
    fn resolve_full(text: &str, base: BaseDirection) -> Self {
        let info = UnicodeBidiInfo::new(text, base.default_level());
        let mut has_rtl = info.has_rtl();
        let mut levels = info.levels;
        let mut paragraphs: Vec<Paragraph> = info
            .paragraphs
            .iter()
            .map(|p| Paragraph {
                start: TextOffset(p.range.start),
                end: TextOffset(p.range.end),
                base_level: BidiLevel(p.level.number()),
            })
            .collect();
        // A paragraph with no strong character resolves again right to left;
        // paragraphs split the same at any base, so its levels carry over.
        if base == BaseDirection::AutoRightToLeft {
            let neutral = |p: &Paragraph| {
                unicode_bidi::get_base_direction(&text[p.start.0..p.end.0])
                    == unicode_bidi::Direction::Mixed
            };
            if paragraphs.iter().any(neutral) {
                let rtl = UnicodeBidiInfo::new(text, Some(Level::rtl()));
                for p in paragraphs.iter_mut().filter(|p| neutral(p)) {
                    levels[p.start.0..p.end.0].copy_from_slice(&rtl.levels[p.start.0..p.end.0]);
                    p.base_level = BidiLevel(Level::rtl().number());
                    has_rtl |= levels[p.start.0..p.end.0].iter().any(|l| l.is_rtl());
                }
            }
        }
        // Empty text still presents as one empty paragraph: a caret must have a
        // paragraph to sit in. `unicode-bidi` yields none, so synthesize it under
        // the requested base (LTR for auto, per P3).
        if paragraphs.is_empty() {
            let base_level = base.neutral_level();
            paragraphs.push(Paragraph {
                start: TextOffset(0),
                end: TextOffset(0),
                base_level: BidiLevel(base_level.number()),
            });
        }
        Self {
            text: text.to_owned(),
            levels,
            original_classes: info.original_classes,
            paragraphs,
            has_rtl,
        }
    }

    /// Bring the resolution of the text before an edit up to `text`, the
    /// text after it, resolving again only its paragraphs
    /// `[start, new_end)`, which stood at `[start, old_end)`: everything
    /// before `start` is as it was, everything after moves by the edit's
    /// length. `start` and `new_end` lie on paragraph boundaries of `text`,
    /// `start` and `old_end` on the old text's. UAX #9 resolves each
    /// paragraph alone, so this equals resolving `text` whole.
    /// [`Self::splice`] for an edit of a text resolved by the ASCII path that
    /// leaves it one and touches no paragraph separator: every level stays 0
    /// and only the edited paragraph's extent moves. The edit replaced
    /// `[from, old_to)` with `text[from..to]`. `false`, touching nothing,
    /// for any other edit.
    pub(crate) fn splice_ascii(
        &mut self,
        text: &str,
        from: usize,
        old_to: usize,
        to: usize,
        base: BaseDirection,
    ) -> bool {
        let separator = |b: &u8| matches!(b, b'\n' | b'\r' | 0x1c..=0x1e);
        let inserted = &text.as_bytes()[from..to];
        if !self.plain()
            || text.is_empty()
            || self.text.is_empty()
            || !matches!(base, BaseDirection::Auto | BaseDirection::LeftToRight)
            || !inserted.is_ascii()
            || inserted.iter().any(separator)
            || self.text.as_bytes()[from..old_to].iter().any(separator)
        {
            return false;
        }
        let mut at = self.paragraphs.partition_point(|p| p.end.0 <= from);
        if at == self.paragraphs.len() {
            // Past a separator ending the text, the edit opens a paragraph.
            if self.text.as_bytes().last().is_some_and(separator) {
                return false;
            }
            at -= 1;
        }
        let delta = to as isize - old_to as isize;
        let edited = self.paragraphs[at];
        if edited.end.0 as isize + delta <= edited.start.0 as isize {
            // The edit empties its paragraph.
            return false;
        }
        let shift = |o: &mut TextOffset| *o = TextOffset((o.0 as isize + delta) as usize);
        shift(&mut self.paragraphs[at].end);
        for later in &mut self.paragraphs[at + 1..] {
            shift(&mut later.start);
            shift(&mut later.end);
        }
        self.levels
            .splice(from..old_to, std::iter::repeat_n(Level::ltr(), to - from));
        self.text.replace_range(from..old_to, &text[from..to]);
        true
    }

    pub(crate) fn splice(
        &mut self,
        text: &str,
        start: TextOffset,
        old_end: TextOffset,
        new_end: TextOffset,
        base: BaseDirection,
    ) {
        let (start, old_end, new_end) = (start.0, old_end.0, new_end.0);
        let sub = Self::resolve(&text[start..new_end], base);
        let delta = new_end as isize - old_end as isize;
        // Classes are kept by a text with a level not 0 or not under a
        // left-to-right base; when one side kept them and the other did not,
        // the other's are read from its characters.
        let classes_of = |t: &str| -> Vec<BidiClass> {
            let mut out = Vec::with_capacity(t.len());
            for c in t.chars() {
                let class = unicode_bidi::bidi_class(c);
                out.extend(std::iter::repeat_n(class, c.len_utf8()));
            }
            out
        };
        match (
            self.original_classes.is_empty(),
            sub.original_classes.is_empty(),
        ) {
            (true, true) => {}
            (false, false) => {
                self.original_classes
                    .splice(start..old_end, sub.original_classes.iter().copied());
            }
            (false, true) => {
                self.original_classes
                    .splice(start..old_end, classes_of(&text[start..new_end]));
            }
            (true, false) => self.original_classes = classes_of(text),
        }
        self.levels
            .splice(start..old_end, sub.levels.iter().copied());
        self.text
            .replace_range(start..old_end, &text[start..new_end]);
        // An empty text's one paragraph is a caret's place, not text: it
        // goes, and comes back if the text is empty again.
        self.paragraphs.retain(|p| p.end > p.start);
        let first = self.paragraphs.partition_point(|p| p.end.0 <= start);
        let after = self.paragraphs.partition_point(|p| p.start.0 < old_end);
        let shift = |o: TextOffset| TextOffset((o.0 as isize + delta) as usize);
        let moved: Vec<Paragraph> = self.paragraphs[after..]
            .iter()
            .map(|p| Paragraph {
                start: shift(p.start),
                end: shift(p.end),
                base_level: p.base_level,
            })
            .collect();
        self.paragraphs.truncate(first);
        // An empty text's one paragraph is a caret's place, not text.
        self.paragraphs
            .extend(
                sub.paragraphs
                    .iter()
                    .filter(|p| p.end > p.start)
                    .map(|p| Paragraph {
                        start: TextOffset(p.start.0 + start),
                        end: TextOffset(p.end.0 + start),
                        base_level: p.base_level,
                    }),
            );
        self.paragraphs.extend(moved);
        if self.paragraphs.is_empty() {
            self.paragraphs.push(Paragraph {
                start: TextOffset(0),
                end: TextOffset(0),
                base_level: BidiLevel(base.neutral_level().number()),
            });
        }
        // Only a text that had a right-to-left level can still have one
        // outside the paragraphs resolved again.
        self.has_rtl = sub.has_rtl
            || (self.has_rtl
                && (self.levels[..start].iter().any(|l| l.is_rtl())
                    || self.levels[start + sub.levels.len()..]
                        .iter()
                        .any(|l| l.is_rtl())));
    }

    /// Whether every byte resolves to level 0 in a left-to-right paragraph.
    pub(crate) fn plain(&self) -> bool {
        self.original_classes.is_empty()
    }

    /// The level every byte of `para` resolves to when that is the
    /// paragraph's own base level throughout; `None` when any byte embeds
    /// deeper. Lines of such a paragraph hold one level whatever breaks them.
    pub(crate) fn uniform_level(&self, para: &Paragraph) -> Option<BidiLevel> {
        if self.original_classes.is_empty() {
            return Some(para.base_level);
        }
        let level = Level::new(para.base_level.0).ok()?;
        let hi = para.end.0.min(self.levels.len());
        let lo = para.start.0.min(hi);
        self.levels[lo..hi]
            .iter()
            .all(|&l| l == level)
            .then_some(para.base_level)
    }

    /// The paragraph containing `[start, end)` — the paragraph a line belongs
    /// to. A line never spans paragraphs, so the paragraph of `start` governs.
    fn paragraph_of(&self, start: TextOffset) -> Option<&Paragraph> {
        // The paragraphs are in order: a binary search, not a scan per line.
        let at = self.paragraphs.partition_point(|p| p.end <= start);
        self.paragraphs
            .get(at)
            .filter(|p| start >= p.start)
            .or_else(|| self.paragraphs.last())
    }

    /// The source text these levels were resolved over.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The paragraphs, in logical order, each with its base direction.
    pub fn paragraphs(&self) -> &[Paragraph] {
        &self.paragraphs
    }

    /// Whether the paragraph holding `offset` runs right to left; past the
    /// end, whether the last one does.
    pub fn base_rtl_at(&self, offset: TextOffset) -> bool {
        self.paragraph_of(offset)
            .is_some_and(|p| p.base_level.is_rtl())
    }

    /// Whether any character resolved to a right-to-left level.
    ///
    /// When this is false the whole text is left-to-right and the reorder step
    /// is the identity — the fast path shaping and line layout take.
    pub fn has_rtl(&self) -> bool {
        self.has_rtl
    }

    /// The line levels of `[start, end)` with UAX#9 rule L1 applied — separators
    /// and trailing whitespace reset to the paragraph level.
    ///
    /// Returns *only* the line's per-byte levels (length `end - start`), not the
    /// whole document: rule L1 is a per-line rule, so it is applied over the
    /// line's own byte slice against the paragraph's base level. This is O(line),
    /// never O(document) — a single line query in a ten-thousand-line paragraph
    /// costs the same as one in a ten-line note.
    fn line_levels(&self, start: TextOffset, end: TextOffset) -> Vec<Level> {
        let lo = start.0.min(self.levels.len());
        let hi = end.0.min(self.levels.len());
        if lo >= hi {
            return Vec::new();
        }
        let para_level = self
            .paragraph_of(start)
            .map(|p| Level::new(p.base_level.0).unwrap_or(Level::ltr()))
            .unwrap_or(Level::ltr());
        // Clone only the line's slice (line-sized, not document-sized), then apply
        // rule L1 in place over it. The class slice and text slice are borrowed.
        let mut levels = self.levels[lo..hi].to_vec();
        if self.original_classes.is_empty() {
            return levels;
        }
        reorder_line_levels_l1(
            &self.original_classes[lo..hi],
            &mut levels,
            &self.text[lo..hi],
            para_level,
        );
        levels
    }

    /// The resolved embedding level of the byte at `offset`, with rule L1 applied
    /// over the offset's paragraph (treated as a single line, as line layout will
    /// re-apply L1 per line). Falls back to the trailing context level at the end
    /// of the text.
    pub fn level_at(&self, offset: TextOffset) -> BidiLevel {
        let Some(para) = self.paragraph_of(offset) else {
            return BidiLevel(0);
        };
        let (start, end) = (para.start, para.end);
        let levels = self.line_levels(start, end);
        // `line_levels` is now paragraph-local; index relative to the paragraph
        // start, clamped to the trailing context level at the paragraph end.
        let rel = offset.0.saturating_sub(start.0);
        let idx = rel.min(levels.len().saturating_sub(1));
        BidiLevel(levels.get(idx).copied().unwrap_or_else(Level::ltr).number())
    }

    /// The maximal logical-order direction runs the shaping stage splits on,
    /// across the whole text.
    ///
    /// A run is a maximal span of equal embedding level; runs are emitted in
    /// *logical* order with their source byte range intact, so the shaper
    /// receives an RTL run unreversed and shapes it into visual order itself.
    pub fn direction_runs(&self) -> Vec<DirectionRun> {
        self.direction_runs_in(TextOffset(0), TextOffset(self.text.len()))
    }

    /// The logical-order direction runs within one byte range (typically a
    /// line): maximal spans of equal embedding level, clipped to `[start, end)`.
    ///
    /// The levels are the line's, with rule L1 applied: a segment separator
    /// and the whitespace before it or the line's end take the paragraph's
    /// level, so a tab between two right-to-left words parts them into two
    /// runs that draw in the order the line reorders them, not one run drawn
    /// backwards.
    pub fn direction_runs_in(&self, start: TextOffset, end: TextOffset) -> Vec<DirectionRun> {
        let lo = start.0.min(self.levels.len());
        let hi = end.0.min(self.levels.len());
        let mut runs = Vec::new();
        if self.original_classes.is_empty() {
            push_direction_runs(&mut runs, lo, &self.levels[lo..hi]);
            return runs;
        }
        // Rule L1 resets to each paragraph's own level.
        let mut at = lo;
        while at < hi {
            let to = self
                .paragraph_of(TextOffset(at))
                .map_or(hi, |p| p.end.0)
                .clamp(at + 1, hi);
            let levels = self.line_levels(TextOffset(at), TextOffset(to));
            push_direction_runs(&mut runs, at, &levels);
            at = to;
        }
        runs
    }

    /// The visual left-to-right order of the byte offsets in one line, applying
    /// UAX#9 rule L2.
    ///
    /// `line` is a byte range within the resolved text corresponding to one
    /// laid-out line; the result lists each character's logical byte offset in
    /// the order it is drawn left to right. Reordering is per line because a
    /// paragraph's lines each reorder independently — this is never applied to a
    /// whole paragraph eagerly.
    pub fn visual_order(&self, start: TextOffset, end: TextOffset) -> Vec<TextOffset> {
        let lo = start.0.min(self.text.len());
        let hi = end.0.min(self.text.len());
        if lo >= hi {
            return Vec::new();
        }
        // Apply rule L1 to this line (resetting separators and trailing
        // whitespace to the paragraph level), then rule L2 to reorder. The
        // corpus reorder is post-L1, and line layout applies L1 per line — so
        // this is exactly the per-line reorder line formation will invoke.
        // `line_levels` returns the line-local levels (length hi-lo), so
        // `reorder_visual` maps visual position -> line-relative index; rebase
        // those back to absolute byte offsets.
        let levels = self.line_levels(TextOffset(lo), TextOffset(hi));
        let visual = UnicodeBidiInfo::reorder_visual(&levels);
        visual.into_iter().map(|rel| TextOffset(lo + rel)).collect()
    }
}

/// Push the maximal spans of equal level in `levels`, the levels of the
/// bytes from `from` on, as direction runs.
fn push_direction_runs(runs: &mut Vec<DirectionRun>, from: usize, levels: &[Level]) {
    let mut i = 0;
    while i < levels.len() {
        let level = levels[i];
        let run_start = i;
        i += 1;
        while i < levels.len() && levels[i] == level {
            i += 1;
        }
        let level = BidiLevel(level.number());
        runs.push(DirectionRun {
            start: TextOffset(from + run_start),
            end: TextOffset(from + i),
            level,
            direction: level.direction(),
        });
    }
}

/// UAX#9 rule L1 over a single line's byte slice, in place.
///
/// Resets to the paragraph level: (1) segment/paragraph separators, and (2) any
/// sequence of whitespace and isolate-formatting characters preceding a
/// separator or the end of the line. `line_classes`, `line_levels`, and
/// `line_text` are all indexed by byte offset *within the line* (0-based); the
/// caller has already sliced them to the line and cloned `line_levels`.
///
/// This mirrors `unicode-bidi`'s private `reorder_levels`, kept line-local so a
/// line query never clones the whole document's level/class vectors (rule L1 is
/// defined per line, and the paragraph base level is the only cross-line input).
/// <https://www.unicode.org/reports/tr9/#L1>
fn reorder_line_levels_l1(
    line_classes: &[BidiClass],
    line_levels: &mut [Level],
    line_text: &str,
    para_level: Level,
) {
    use BidiClass::{B, BN, FSI, LRE, LRI, LRO, PDF, PDI, RLE, RLI, RLO, S, WS};

    let mut reset_from: Option<usize> = Some(0);
    let mut reset_to: Option<usize> = None;
    let mut prev_level = para_level;
    for (i, c) in line_text.char_indices() {
        let length = c.len_utf8();
        match line_classes[i] {
            // Segment separator, paragraph separator: reset the separator itself.
            B | S => {
                reset_to = Some(i + length);
                if reset_from.is_none() {
                    reset_from = Some(i);
                }
            }
            // Whitespace and isolate initiators/terminators: candidates for a
            // trailing-whitespace reset if a separator or line end follows.
            WS | FSI | LRI | RLI | PDI => {
                if reset_from.is_none() {
                    reset_from = Some(i);
                }
            }
            // Retained explicit formatting characters: same reset candidacy, and
            // their own level is pinned to the preceding level.
            // <https://www.unicode.org/reports/tr9/#Retaining_Explicit_Formatting_Characters>
            RLE | LRE | RLO | LRO | PDF | BN => {
                if reset_from.is_none() {
                    reset_from = Some(i);
                }
                for level in &mut line_levels[i..i + length] {
                    *level = prev_level;
                }
            }
            _ => {
                reset_from = None;
            }
        }
        if let (Some(from), Some(to)) = (reset_from, reset_to) {
            for level in &mut line_levels[from..to] {
                *level = para_level;
            }
            reset_from = None;
            reset_to = None;
        }
        prev_level = line_levels[i];
    }
    if let Some(from) = reset_from {
        for level in &mut line_levels[from..] {
            *level = para_level;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_resolves_as_the_full_algorithm_does() {
        let texts = [
            "Count: 12",
            "1234",
            "a b  ",
            "  \t lead and trail \t ",
            "(a)[b]{c} <d>",
            "1+2=3, 4.5% $6 #7",
            "x\u{7f}y\u{1}z",
            "-12 / 3",
            "a\nb",
            "one\ntwo\n",
            "\n",
            "\n\nx",
            "a\r\nb\rc",
            "x\u{1c}y\u{1d}z\u{1e}",
            "  lead\n\ttab \n",
        ];
        for text in texts {
            for base in [BaseDirection::Auto, BaseDirection::LeftToRight] {
                let fast = BidiInfo::resolve(text, base);
                let full = BidiInfo::resolve_full(text, base);
                assert!(
                    fast.original_classes.is_empty(),
                    "{text:?} took the fast path"
                );
                assert_eq!(fast.levels, full.levels, "{text:?}");
                assert_eq!(fast.paragraphs, full.paragraphs, "{text:?}");
                assert_eq!(fast.has_rtl, full.has_rtl, "{text:?}");
                let n = text.len();
                for (a, b) in [(0, n), (0, n / 2), (n / 3, n), (1, n - 1)] {
                    let (a, b) = (TextOffset(a), TextOffset(b));
                    assert_eq!(fast.line_levels(a, b), full.line_levels(a, b), "{text:?}");
                    assert_eq!(fast.visual_order(a, b), full.visual_order(a, b), "{text:?}");
                }
            }
        }
        assert!(
            !BidiInfo::resolve("12", BaseDirection::AutoRightToLeft)
                .original_classes
                .is_empty()
        );
    }

    /// One parsed `BidiCharacterTest.txt` case: the source text, the base
    /// direction input, the expected resolved paragraph level, the expected
    /// per-character levels (`None` for characters removed under rule X9), and
    /// the expected visual order (logical indices of non-removed characters,
    /// left to right).
    struct CharCase {
        text: String,
        base: BaseDirection,
        paragraph_level: u8,
        char_levels: Vec<Option<u8>>,
        visual_order: Vec<usize>,
        /// Byte offset of each character's start, parallel to `char_levels`.
        char_byte_starts: Vec<usize>,
    }

    /// Parse one `BidiCharacterTest.txt` line into a case, or `None` for a
    /// comment or blank line. The five `;`-separated fields are: hex code
    /// points, base-direction input (0=LTR, 1=RTL, 2=auto), resolved paragraph
    /// level, per-character resolved levels (`x` = removed under X9), and the
    /// visual reorder order (logical indices, removed characters skipped).
    fn parse_char_case(line: &str) -> Option<CharCase> {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            return None;
        }
        let mut fields = line.split(';');
        let cps = fields.next()?;
        let base = fields.next()?.trim();
        let para_level = fields.next()?.trim();
        let levels = fields.next()?.trim();
        let order = fields.next()?.trim();

        let mut text = String::new();
        let mut char_byte_starts = Vec::new();
        for hex in cps.split_whitespace() {
            let cp = u32::from_str_radix(hex, 16).ok()?;
            char_byte_starts.push(text.len());
            text.push(char::from_u32(cp)?);
        }
        let base = match base {
            "0" => BaseDirection::LeftToRight,
            "1" => BaseDirection::RightToLeft,
            "2" => BaseDirection::Auto,
            _ => return None,
        };
        let paragraph_level = para_level.parse().ok()?;
        let char_levels = levels
            .split_whitespace()
            .map(|t| {
                if t == "x" {
                    // 'x' = removed under rule X9: present but level-less.
                    Some(None)
                } else {
                    t.parse::<u8>().ok().map(Some)
                }
            })
            .collect::<Option<Vec<Option<u8>>>>()?;
        let visual_order = order
            .split_whitespace()
            .map(|t| t.parse().ok())
            .collect::<Option<Vec<usize>>>()?;
        Some(CharCase {
            text,
            base,
            paragraph_level,
            char_levels,
            visual_order,
            char_byte_starts,
        })
    }

    const CHAR_CORPUS: &str = include_str!("../tests/fixtures/BidiCharacterTest.txt");

    #[test]
    fn resolves_paragraph_level_and_char_levels_against_uax9_corpus() {
        // Every single-paragraph case in the official Unicode 16.0.0
        // BidiCharacterTest must reproduce exactly: the resolved paragraph level
        // and every non-removed character's embedding level. Characters removed
        // under rule X9 (marked 'x') carry no independent level in the corpus, so
        // they are not level-checked here; the reorder test covers them.
        let mut cases = 0;
        for line in CHAR_CORPUS.lines() {
            let Some(case) = parse_char_case(line) else {
                continue;
            };
            cases += 1;
            let info = BidiInfo::resolve(&case.text, case.base);
            // Each corpus case is exactly one paragraph.
            assert_eq!(
                info.paragraphs().len(),
                1,
                "corpus case is a single paragraph: {:?}",
                case.text
            );
            assert_eq!(
                info.paragraphs()[0].base_level.0,
                case.paragraph_level,
                "paragraph level diverges for {:?}",
                case.text
            );
            for (i, expected) in case.char_levels.iter().enumerate() {
                let Some(expected) = expected else {
                    continue;
                };
                let got = info.level_at(TextOffset(case.char_byte_starts[i])).0;
                assert_eq!(
                    got, *expected,
                    "level at char {i} diverges for {:?}",
                    case.text
                );
            }
        }
        assert!(cases > 90_000, "corpus should carry the full sample set");
    }

    #[test]
    fn visual_reorder_matches_uax9_corpus() {
        // Rule L2: the visual left-to-right order of the whole (single-line)
        // paragraph must match the corpus exactly, once removed (X9) characters
        // are dropped — the corpus reorder skips them.
        let mut cases = 0;
        for line in CHAR_CORPUS.lines() {
            let Some(case) = parse_char_case(line) else {
                continue;
            };
            cases += 1;
            let info = BidiInfo::resolve(&case.text, case.base);
            // Map the crate's byte-offset visual order to character indices,
            // dropping characters the corpus removed under X9.
            let removed: Vec<bool> = case.char_levels.iter().map(|l| l.is_none()).collect();
            let byte_to_char: std::collections::HashMap<usize, usize> = case
                .char_byte_starts
                .iter()
                .enumerate()
                .map(|(ci, &b)| (b, ci))
                .collect();
            let got: Vec<usize> = info
                .visual_order(TextOffset(0), TextOffset(case.text.len()))
                .into_iter()
                .filter_map(|off| byte_to_char.get(&off.0).copied())
                .filter(|&ci| !removed[ci])
                .collect();
            assert_eq!(
                got, case.visual_order,
                "visual order diverges for {:?}",
                case.text
            );
        }
        assert!(cases > 90_000, "corpus should carry the full sample set");
    }

    #[test]
    fn auto_base_direction_is_first_strong_not_locale() {
        // Auto = UAX#9 first-strong. Leading Latin -> LTR base even with RTL
        // content after it; leading Hebrew -> RTL base. Nothing consults a
        // locale.
        let ltr_first = BidiInfo::resolve("a\u{05D0}", BaseDirection::Auto);
        assert!(!ltr_first.paragraphs()[0].base_level.is_rtl());

        let rtl_first = BidiInfo::resolve("\u{05D0}a", BaseDirection::Auto);
        assert!(rtl_first.paragraphs()[0].base_level.is_rtl());

        // Forcing the base overrides first-strong.
        let forced = BidiInfo::resolve("a\u{05D0}", BaseDirection::RightToLeft);
        assert!(forced.paragraphs()[0].base_level.is_rtl());
    }

    #[test]
    fn direction_runs_keep_logical_order_and_split_on_level() {
        // "abc" + Hebrew "אבג" under LTR base: an even-level LTR run followed by
        // an odd-level RTL run, both in logical (source) order, source unreversed.
        let info = BidiInfo::resolve("abc\u{05D0}\u{05D1}\u{05D2}", BaseDirection::LeftToRight);
        let runs = info.direction_runs();
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0].start, TextOffset(0));
        assert_eq!(runs[0].direction, Direction::LeftToRight);
        assert!(!runs[0].level.is_rtl());
        assert_eq!(runs[1].direction, Direction::RightToLeft);
        assert!(runs[1].level.is_rtl());
        // Runs are contiguous and cover the text, in logical order.
        assert_eq!(runs[0].end, runs[1].start);
        assert_eq!(runs[1].end, TextOffset(info.text().len()));
    }

    #[test]
    fn control_characters_stay_in_source() {
        // An RLI...PDI isolate wraps LTR text. The control characters are not
        // deleted: logical offsets still span the whole source including them.
        let text = "a\u{2067}b\u{2069}c";
        let info = BidiInfo::resolve(text, BaseDirection::LeftToRight);
        assert_eq!(info.text().len(), text.len());
        // The reorder covers every non-removed offset; the source is intact.
        let order = info.visual_order(TextOffset(0), TextOffset(text.len()));
        assert!(!order.is_empty());
    }

    #[test]
    fn pure_ltr_reorder_is_identity() {
        let info = BidiInfo::resolve("hello world", BaseDirection::LeftToRight);
        assert!(!info.has_rtl());
        let order = info.visual_order(TextOffset(0), TextOffset(info.text().len()));
        let identity: Vec<TextOffset> = (0..info.text().len()).map(TextOffset).collect();
        assert_eq!(order, identity);
    }

    /// A representative code point for each UAX#9 bidi class the class-based
    /// `BidiTest.txt` corpus uses as input. Every choice is pinned to Unicode
    /// 16.0.0 (the version `unicode-bidi 0.3.18` implements) and verified by
    /// [`class_representatives_have_expected_bidi_class`], so a class-string test
    /// case can be materialized into real characters.
    fn class_representative(class: &str) -> Option<char> {
        Some(match class {
            "L" => '\u{0041}',
            "R" => '\u{05D0}',
            "AL" => '\u{0627}',
            "EN" => '\u{0030}',
            "ES" => '\u{002B}',
            "ET" => '\u{0024}',
            "AN" => '\u{0660}',
            "CS" => '\u{002C}',
            "NSM" => '\u{0300}',
            "BN" => '\u{200B}',
            "B" => '\u{2029}',
            "S" => '\u{0009}',
            "WS" => '\u{0020}',
            "ON" => '\u{0021}',
            "LRE" => '\u{202A}',
            "RLE" => '\u{202B}',
            "PDF" => '\u{202C}',
            "LRO" => '\u{202D}',
            "RLO" => '\u{202E}',
            "LRI" => '\u{2066}',
            "RLI" => '\u{2067}',
            "FSI" => '\u{2068}',
            "PDI" => '\u{2069}',
            _ => return None,
        })
    }

    #[test]
    fn class_representatives_have_expected_bidi_class() {
        // The class-based corpus test is only sound if each representative code
        // point actually carries the bidi class it stands for in this Unicode
        // version. Verify every mapping against `unicode-bidi`'s own table.
        use unicode_bidi::BidiClass::*;
        let expected: &[(&str, unicode_bidi::BidiClass)] = &[
            ("L", L),
            ("R", R),
            ("AL", AL),
            ("EN", EN),
            ("ES", ES),
            ("ET", ET),
            ("AN", AN),
            ("CS", CS),
            ("NSM", NSM),
            ("BN", BN),
            ("B", B),
            ("S", S),
            ("WS", WS),
            ("ON", ON),
            ("LRE", LRE),
            ("RLE", RLE),
            ("PDF", PDF),
            ("LRO", LRO),
            ("RLO", RLO),
            ("LRI", LRI),
            ("RLI", RLI),
            ("FSI", FSI),
            ("PDI", PDI),
        ];
        for (class, want) in expected {
            let c = class_representative(class).expect("known class");
            let s = c.to_string();
            let info = UnicodeBidiInfo::new(&s, Some(Level::ltr()));
            assert_eq!(
                info.original_classes[0], *want,
                "representative U+{:04X} for {class} has the wrong bidi class",
                c as u32
            );
        }
    }

    const CLASS_CORPUS: &str = include_str!("../tests/fixtures/BidiTest.txt");

    #[test]
    fn class_based_reorder_matches_uax9_corpus() {
        // The class-based BidiTest corpus: `@Levels`/`@Reorder` directives set the
        // expected per-input-item levels and visual order for the data lines that
        // follow, each of which lists bidi classes plus a bitset of paragraph
        // directions to test (1 = auto, 2 = LTR, 4 = RTL). Materialize each class
        // string into representative characters, resolve under every direction the
        // bitset selects, and check the resolved levels and the rule-L1+L2 reorder
        // exactly. Items with no assigned level (`x`) are skipped in both checks.
        let mut expected_levels: Vec<Option<u8>> = Vec::new();
        let mut expected_order: Vec<usize> = Vec::new();
        let mut cases = 0usize;
        for line in CLASS_CORPUS.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if let Some(rest) = line.strip_prefix("@Levels:") {
                expected_levels = rest
                    .split_whitespace()
                    .map(|t| if t == "x" { None } else { t.parse().ok() })
                    .collect();
                continue;
            }
            if let Some(rest) = line.strip_prefix("@Reorder:") {
                expected_order = rest
                    .split_whitespace()
                    .filter_map(|t| t.parse().ok())
                    .collect();
                continue;
            }
            if line.starts_with('@') {
                continue;
            }
            let mut fields = line.split(';');
            let classes: Vec<&str> = fields.next().unwrap_or("").split_whitespace().collect();
            let bitset = u32::from_str_radix(fields.next().unwrap_or("").trim(), 16).unwrap_or(0);

            // Build the input string; track each item's byte start and whether it
            // is level-less (`x`) in the expected output.
            let mut text = String::new();
            let mut byte_starts = Vec::with_capacity(classes.len());
            for class in &classes {
                byte_starts.push(text.len());
                text.push(class_representative(class).expect("corpus uses known classes"));
            }
            let removed: Vec<bool> = expected_levels.iter().map(|l| l.is_none()).collect();
            let byte_to_item: std::collections::HashMap<usize, usize> = byte_starts
                .iter()
                .enumerate()
                .map(|(i, &b)| (b, i))
                .collect();

            for (bit, base) in [
                (1, BaseDirection::Auto),
                (2, BaseDirection::LeftToRight),
                (4, BaseDirection::RightToLeft),
            ] {
                if bitset & bit == 0 {
                    continue;
                }
                cases += 1;
                let info = BidiInfo::resolve(&text, base);
                for (i, expected) in expected_levels.iter().enumerate() {
                    let Some(expected) = expected else { continue };
                    let got = info.level_at(TextOffset(byte_starts[i])).0;
                    assert_eq!(
                        got, *expected,
                        "level of item {i} ({}) diverges for {classes:?} base {base:?}",
                        classes[i]
                    );
                }
                let got_order: Vec<usize> = info
                    .visual_order(TextOffset(0), TextOffset(text.len()))
                    .into_iter()
                    .filter_map(|off| byte_to_item.get(&off.0).copied())
                    .filter(|&i| !removed[i])
                    .collect();
                assert_eq!(
                    got_order, expected_order,
                    "reorder diverges for {classes:?} base {base:?}"
                );
            }
        }
        assert!(
            cases > 400_000,
            "class corpus should carry the full sample set"
        );
    }

    #[test]
    fn a_paragraph_with_no_strong_character_takes_the_right_to_left_base() {
        let info = BidiInfo::resolve("123 + 4\nab 12\n%", BaseDirection::AutoRightToLeft);
        let bases: Vec<u8> = info.paragraphs().iter().map(|p| p.base_level.0).collect();
        assert_eq!(bases, [1, 0, 1], "the neutral paragraphs only");
        assert!(info.has_rtl());
        let auto = BidiInfo::resolve("123 + 4\nab 12\n%", BaseDirection::Auto);
        let bases: Vec<u8> = auto.paragraphs().iter().map(|p| p.base_level.0).collect();
        assert_eq!(bases, [0, 0, 0]);
        let empty = BidiInfo::resolve("", BaseDirection::AutoRightToLeft);
        assert_eq!(empty.paragraphs()[0].base_level, BidiLevel(1));
    }

    #[test]
    fn empty_text_resolves_to_one_empty_paragraph() {
        let info = BidiInfo::resolve("", BaseDirection::Auto);
        assert_eq!(info.paragraphs().len(), 1);
        assert!(info.visual_order(TextOffset(0), TextOffset(0)).is_empty());
        assert!(info.direction_runs().is_empty());
    }
}
