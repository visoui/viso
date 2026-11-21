//! Drawing the document: a row of nodes for each block, declared again only
//! when its block changed, and the selection and the caret drawn over the
//! lines each block's text was laid out with.

use std::collections::HashMap;
use std::sync::Arc;

use viso_render::{Border, Quad};
use viso_ui::{
    Align, Alignment2D, Axis, BoxStyle, BuildCx, Drawing, FlexStyle, FontSize, FontSlant,
    FontWeight, InputKind, Inset, LeafStyle, Length, LengthTerms, NodeId, NodeStore, PathCmd,
    Point, Primitive, Rect, Rgba, Role, ScrollRequest, Semantics, Sizing, SpanStyle, StackStyle,
    Stroke, StructureCx, TextAlign, TextEntryRequest, TextLine, TextLines, TextRequest, TextSpan,
    TextStyle, Vec2,
};

use super::{Cover, Parts, RichTextStyle};
use crate::rich_text::model::{Block, BlockId, BlockKind, DocPos, Mark};

/// What a block's text ends with when it would end on no character of a
/// line of its own: an empty block, or one ending in a line break, still
/// draws a line, and a caret stop on it.
const END: &str = "\u{200B}";

/// What stands beside a block's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gutter {
    None,
    Bullet,
    Number,
    Check,
    /// A quote's bar.
    Bar,
}

/// The nodes a block's row is built of: a block whose kind changes its
/// shape is built again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Shape {
    gutter: Gutter,
    depth: u8,
    code: bool,
    rule: bool,
}

impl Shape {
    fn of(kind: &BlockKind) -> Shape {
        let gutter = match kind {
            BlockKind::Bullet { .. } => Gutter::Bullet,
            BlockKind::Ordered { .. } => Gutter::Number,
            BlockKind::Task { .. } => Gutter::Check,
            BlockKind::Quote => Gutter::Bar,
            _ => Gutter::None,
        };
        Shape {
            gutter,
            depth: kind.depth().unwrap_or(0),
            code: matches!(kind, BlockKind::Code { .. }),
            rule: *kind == BlockKind::Rule,
        }
    }
}

/// One block as drawn: its nodes and what they show.
#[derive(Debug)]
pub(crate) struct BlockView {
    pub id: BlockId,
    /// The block's row: its gutter and its body.
    pub row: NodeId,
    /// The bullet, the number or the check box.
    pub marker: Option<NodeId>,
    /// The drawing over the text holding the selection and the caret.
    pub marks: NodeId,
    /// The text node; a rule's body.
    pub text: NodeId,
    pub shape: Shape,
    /// The block as last drawn.
    pub shown: Block,
    /// What the text node was last given to draw.
    pub drawn: String,
    /// An input method's composition drawn in it: where in the block's text
    /// and what.
    pub preedit: Option<(usize, String)>,
    /// The number a numbered item shows.
    pub number: u32,
    /// The lines the text was last laid out with.
    pub lines: Option<TextLines>,
    /// Whether its drawing holds anything.
    pub marked: bool,
}

impl BlockView {
    /// Whether it draws a rule, which holds no text.
    pub fn shape_is_rule(&self) -> bool {
        self.shape.rule
    }

    /// Its lines, while they are those of the text it draws.
    pub fn lines(&self) -> Option<&[TextLine]> {
        self.lines
            .as_ref()
            .filter(|l| l.text == self.drawn && !l.lines.is_empty())
            .map(|l| l.lines.as_slice())
    }

    /// The offset into what it draws of offset `o` of its block's text.
    pub fn to_drawn(&self, o: usize) -> usize {
        match &self.preedit {
            Some((at, t)) if o > *at => o + t.len(),
            _ => o,
        }
    }

    /// The offset into its block's text of offset `d` into what it draws: a
    /// composition's inside is where it stands.
    pub fn to_block(&self, d: usize) -> usize {
        let d = match &self.preedit {
            Some((at, t)) if d > *at => d.saturating_sub(t.len()).max(*at),
            _ => d,
        };
        let len = self.shown.len();
        let mut d = d.min(len);
        while !self.shown.text().is_char_boundary(d) {
            d -= 1;
        }
        d
    }
}

/// The line of `lines` a caret at drawn offset `c` stands on; at a wrap,
/// the line before when `upstream`.
pub(crate) fn line_of(lines: &[TextLine], drawn: &str, c: usize, upstream: bool) -> usize {
    let last = lines.len() - 1;
    let k = lines
        .iter()
        .position(|l| c < l.range.end)
        .unwrap_or(last)
        .min(last);
    if upstream && k > 0 && c == lines[k].range.start && !hard_end(drawn, &lines[k - 1]) {
        k - 1
    } else {
        k
    }
}

/// Whether `line` of `drawn` ends at a line break rather than a wrap.
pub(crate) fn hard_end(drawn: &str, line: &TextLine) -> bool {
    drawn
        .get(..line.range.end)
        .is_some_and(|t| t.ends_with('\n'))
}

/// The x a caret at drawn offset `o` stands at on `line`.
pub(crate) fn x_at(line: &TextLine, o: usize) -> f32 {
    if let Some(&(_, x)) = line.stops.iter().find(|s| s.0 == o) {
        return x;
    }
    line.stops
        .iter()
        .filter(|s| s.0 <= o)
        .max_by_key(|s| s.0)
        .or(line.stops.first())
        .map_or(0.0, |s| s.1)
}

/// The rightmost x on `line`.
fn end_x(line: &TextLine) -> f32 {
    line.stops.iter().map(|s| s.1).fold(0.0, f32::max)
}

/// The drawn offset on `line` nearest `x`, and whether it is the line's
/// wrapped end.
pub(crate) fn offset_at(line: &TextLine, drawn: &str, x: f32, last: bool) -> (usize, bool) {
    let mut o = line
        .stops
        .iter()
        .min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs()))
        .map_or(line.range.start, |s| s.0);
    // A press past a broken line's end lands before its break.
    if hard_end(drawn, line) && o >= line.range.end {
        o = line.range.end - 1;
    }
    let wrapped_end = !last && o >= line.range.end && !hard_end(drawn, line);
    (o, wrapped_end)
}

/// The line of `lines` nearest `y`.
pub(crate) fn line_at(lines: &[TextLine], y: f32) -> usize {
    lines
        .iter()
        .position(|l| y < l.bottom)
        .unwrap_or(lines.len() - 1)
}

/// What block `block` draws, with the composition `pre` at its offset, and
/// the text request drawing it.
fn drawn_text(block: &Block, pre: Option<&(usize, String)>) -> String {
    let text = block.text();
    let mut out = String::with_capacity(text.len() + END.len());
    match pre {
        Some((at, t)) => {
            out.push_str(&text[..*at]);
            out.push_str(t);
            out.push_str(&text[*at..]);
        }
        None => out.push_str(text),
    }
    if out.is_empty() || out.ends_with('\n') {
        out.push_str(END);
    }
    out
}

/// The spans drawing `block`'s marks, and the composition `pre`, over
/// what it draws.
fn spans(st: &RichTextStyle, block: &Block, pre: Option<&(usize, String)>) -> Vec<TextSpan> {
    let shift = |o: usize, start: bool| match pre {
        Some((at, t)) if o > *at || (start && o == *at) => o + t.len(),
        _ => o,
    };
    let mut marked: Vec<(usize, usize, &Mark)> = Vec::new();
    if block.kind.takes_marks() {
        for s in block.marks() {
            let (a, b) = (shift(s.start, true), shift(s.end, false));
            if a < b {
                marked.push((a, b, &s.mark));
            }
        }
    }
    let composing = pre.map(|(at, t)| (*at, *at + t.len()));
    if marked.is_empty() && composing.is_none() {
        return Vec::new();
    }
    let mut cuts: Vec<usize> = marked.iter().flat_map(|m| [m.0, m.1]).collect();
    if let Some((a, b)) = composing {
        cuts.extend([a, b]);
    }
    cuts.sort_unstable();
    cuts.dedup();
    let mut out: Vec<TextSpan> = Vec::new();
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let mut style = SpanStyle::default();
        for &(_, _, m) in marked.iter().filter(|m| m.0 <= a && b <= m.1) {
            match m {
                Mark::Bold => style.weight = Some(FontWeight::BOLD),
                Mark::Italic => style.slant = Some(FontSlant::Italic),
                Mark::Underline => style.underline = true,
                Mark::Strike => style.strikethrough = true,
                Mark::Code => {
                    style.family = Some(st.code_family.clone());
                    style.background = Some(st.code_background);
                    style.size = Some(LengthTerms::em(0.9));
                }
                Mark::Link(_) => {
                    style.color = Some(st.accent);
                    style.underline = true;
                }
                Mark::Color(c) => {
                    if style.color.is_none() {
                        style.color = Some(*c);
                    }
                }
            }
        }
        if composing.is_some_and(|(ca, cb)| ca <= a && b <= cb) {
            style.underline = true;
        }
        if style == SpanStyle::default() {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.range.end == a && last.style == style => last.range.end = b,
            _ => out.push(TextSpan { range: a..b, style }),
        }
    }
    out
}

/// The text request drawing `drawn`, the text of `block`.
fn request(st: &RichTextStyle, block: &Block, drawn: String, spans: Vec<TextSpan>) -> TextRequest {
    let kind = &block.kind;
    let muted = matches!(
        kind,
        BlockKind::Quote | BlockKind::Task { checked: true, .. }
    );
    TextRequest {
        text: drawn,
        font_size: FontSize::Fixed(st.size_of(kind)),
        color: if muted { st.muted } else { st.text },
        soft_wrap: true,
        locale: None,
        style: TextStyle {
            weight: if matches!(kind, BlockKind::Heading(_)) {
                FontWeight::BOLD
            } else {
                FontWeight::default()
            },
            family: if matches!(kind, BlockKind::Code { .. }) {
                Some(st.code_family.clone())
            } else {
                st.family.clone()
            },
            line_height: Some(LengthTerms::dp(st.line_of(kind))),
            ..TextStyle::default()
        },
        spans,
    }
}

/// How wide a list item's gutter is.
fn gutter_width(st: &RichTextStyle) -> f32 {
    (st.font_size * 1.5).round()
}

/// Builds the row of block `block` under `page`, last.
fn build_row(
    st: &RichTextStyle,
    s: &mut StructureCx<'_>,
    page: NodeId,
    block: &Block,
) -> BlockView {
    let shape = Shape::of(&block.kind);
    let line = st.line_of(&block.kind);
    let gw = gutter_width(st);
    let mut marker = None;
    let mut text = None;
    let mut marks = None;
    let row = {
        let mut cx = BuildCx::with_parent(s.store, s.states, s.bindings, page);
        let indent = f32::from(shape.depth) * st.indent;
        let (padding, style) = if shape.code {
            (
                Inset {
                    left: indent + 10.0,
                    top: 8.0,
                    right: 10.0,
                    bottom: 8.0,
                },
                BoxStyle::solid(st.code_background).with_radius(4.0),
            )
        } else {
            (
                Inset {
                    left: indent,
                    top: if matches!(block.kind, BlockKind::Heading(_)) {
                        st.block_gap
                    } else {
                        0.0
                    },
                    right: 0.0,
                    bottom: 0.0,
                },
                BoxStyle::NONE,
            )
        };
        cx.flex(
            FlexStyle {
                axis: Axis::Row,
                gap: match shape.gutter {
                    Gutter::None => 0.0,
                    Gutter::Bar => 12.0,
                    _ => 6.0,
                },
                padding,
                align: if shape.gutter == Gutter::Bar {
                    Align::Stretch
                } else {
                    Align::Start
                },
                size: Sizing {
                    width: Length::fill(),
                    height: Length::Fit,
                },
                style,
                ..FlexStyle::default()
            },
            |cx| {
                match shape.gutter {
                    Gutter::None => {}
                    Gutter::Bar => {
                        cx.leaf(LeafStyle {
                            size: Sizing {
                                width: Length::Fixed(3.0),
                                height: Length::Fit,
                            },
                            style: BoxStyle::solid(st.muted).with_radius(1.5),
                        });
                    }
                    _ => {
                        let m = cx.leaf(LeafStyle {
                            size: Sizing::fixed(gw, line),
                            style: BoxStyle::NONE,
                        });
                        marker = Some(m.id());
                    }
                }
                let body = cx.stack(
                    StackStyle {
                        align: if shape.rule {
                            Alignment2D::Start
                        } else {
                            Alignment2D::TopStart
                        },
                        size: Sizing {
                            width: Length::fill(),
                            height: if shape.rule {
                                Length::Fixed(line)
                            } else {
                                Length::Fit
                            },
                        },
                        ..StackStyle::default()
                    },
                    |cx| {
                        if shape.rule {
                            cx.leaf(LeafStyle {
                                size: Sizing {
                                    width: Length::fill(),
                                    height: Length::Fixed(1.0),
                                },
                                style: BoxStyle::solid(st.muted),
                            });
                        } else {
                            let t = cx.leaf(LeafStyle {
                                size: Sizing {
                                    width: Length::fill(),
                                    height: Length::Fit,
                                },
                                style: BoxStyle::NONE,
                            });
                            text = Some(t.id());
                        }
                        let m = cx.leaf(LeafStyle {
                            size: Sizing::fill(),
                            style: BoxStyle::NONE,
                        });
                        marks = Some(m.id());
                    },
                );
                if shape.rule {
                    text = Some(body.id());
                }
            },
        )
        .id()
    };
    let text = text.expect("built");
    if !shape.rule {
        s.store.keep_text_lines(text);
    }
    BlockView {
        id: block.id(),
        row,
        marker,
        marks: marks.expect("built"),
        text,
        shape,
        shown: block.clone(),
        drawn: String::new(),
        preedit: None,
        number: 0,
        lines: None,
        marked: false,
    }
}

/// Gives `view` `block` to draw, with number `number` and the composition
/// `pre`.
fn declare(
    st: &RichTextStyle,
    store: &mut NodeStore,
    view: &mut BlockView,
    block: &Block,
    number: u32,
    pre: Option<(usize, String)>,
) {
    let drawn = drawn_text(block, pre.as_ref());
    if !view.shape.rule {
        let spans = spans(st, block, pre.as_ref());
        store.set_text(view.text, request(st, block, drawn.clone(), spans));
    }
    if let Some(marker) = view.marker {
        let gw = gutter_width(st);
        let line = st.line_of(&block.kind);
        match block.kind {
            BlockKind::Ordered { .. } => store.set_text(
                marker,
                TextRequest {
                    text: format!("{number}."),
                    font_size: FontSize::Fixed(st.font_size),
                    color: st.muted,
                    soft_wrap: false,
                    locale: None,
                    style: TextStyle {
                        align: TextAlign::End,
                        line_height: Some(LengthTerms::dp(line)),
                        ..TextStyle::default()
                    },
                    spans: Vec::new(),
                },
            ),
            BlockKind::Bullet { depth } => {
                let r = (st.font_size * 0.16).max(2.5);
                let at = Vec2::new(gw - r - 4.0, line * 0.5);
                let quad = |round: bool, filled: bool| {
                    Primitive::Quad(Quad {
                        rect: Rect::new(at.x - r, at.y - r, r * 2.0, r * 2.0),
                        color: if filled { st.muted } else { Rgba::TRANSPARENT },
                        radius: if round { r } else { 0.0 },
                        border: Border {
                            width: if filled { 0.0 } else { 1.2 },
                            color: st.muted,
                        },
                    })
                };
                let p = match depth % 3 {
                    0 => quad(true, true),
                    1 => quad(true, false),
                    _ => quad(false, true),
                };
                store.set_drawing(marker, Drawing::new(Arc::from([p]), Vec2::ZERO));
            }
            BlockKind::Task { checked, .. } => {
                let size = (st.font_size * 0.9).round();
                let rect = Rect::new(gw - size - 2.0, (line - size) * 0.5, size, size);
                let mut prims = vec![Primitive::Quad(Quad {
                    rect,
                    color: if checked {
                        st.accent
                    } else {
                        Rgba::TRANSPARENT
                    },
                    radius: 3.0,
                    border: Border {
                        width: if checked { 0.0 } else { 1.5 },
                        color: st.muted,
                    },
                })];
                if checked {
                    let p =
                        |fx: f32, fy: f32| Point::new(rect.x + rect.w * fx, rect.y + rect.h * fy);
                    let mut stroke = Stroke::new(2.0, st.background);
                    stroke.cap = viso_ui::LineCap::Round;
                    stroke.join = viso_ui::LineJoin::Round;
                    prims.push(Primitive::Path(Box::new(viso_render::Path {
                        cmds: vec![
                            PathCmd::MoveTo(p(0.22, 0.52)),
                            PathCmd::LineTo(p(0.42, 0.72)),
                            PathCmd::LineTo(p(0.78, 0.3)),
                        ],
                        fill: None,
                        stroke: Some(stroke),
                        shadow: None,
                        paint: Default::default(),
                    })));
                }
                store.set_drawing(marker, Drawing::new(Arc::from(prims), Vec2::ZERO));
            }
            _ => {}
        }
    }
    view.drawn = drawn;
    view.preedit = pre;
    view.shown = block.clone();
    view.number = number;
}

/// Replaces the rows `cover` says changed with rows for the blocks there
/// now, reusing the rows of blocks still there; how many it gave text to.
fn apply(
    parts: &Parts,
    s: &mut StructureCx<'_>,
    views: &mut Vec<BlockView>,
    blocks: &[Block],
    numbers: &[u32],
    cover: Cover,
    pre: &dyn Fn(usize) -> Option<(usize, String)>,
) -> usize {
    let st = &parts.style;
    let Some(page) = parts.nodes.get().map(|n| n.page) else {
        return 0;
    };
    let old_len = views.len();
    let start = cover.start.min(old_len).min(blocks.len());
    let keep = cover.keep.min(old_len - start).min(blocks.len() - start);
    let (old_end, new_end) = (old_len - keep, blocks.len() - keep);
    let mut gone: HashMap<BlockId, (usize, BlockView)> = views
        .drain(start..old_end)
        .enumerate()
        .map(|(i, v)| (v.id, (i, v)))
        .collect();
    let next = views.get(start).map(|v| v.row);
    let mut fresh = Vec::with_capacity(new_end - start);
    let mut count = 0;
    let mut relink = false;
    let mut last_place = None;
    let mut scratch = Vec::new();
    for (i, block) in blocks.iter().enumerate().take(new_end).skip(start) {
        let p = pre(i);
        let shape = Shape::of(&block.kind);
        let reused = match gone.remove(&block.id()) {
            Some((place, v)) if v.shape == shape => {
                relink |= last_place.is_some_and(|l| place < l);
                last_place = Some(place);
                Some(v)
            }
            Some((_, v)) => {
                s.store.free_tree(v.row, s.effects, &mut scratch);
                None
            }
            None => None,
        };
        let view = match reused {
            Some(mut v) => {
                if v.shown != *block || v.number != numbers[i] || v.preedit != p {
                    declare(st, s.store, &mut v, block, numbers[i], p);
                    count += 1;
                }
                v
            }
            None => {
                relink = true;
                let mut v = build_row(st, s, page, block);
                declare(st, s.store, &mut v, block, numbers[i], p);
                count += 1;
                v
            }
        };
        fresh.push(view);
    }
    for (_, (_, v)) in gone {
        s.store.free_tree(v.row, s.effects, &mut scratch);
    }
    if relink {
        for v in &fresh {
            s.store.arena_detach(v.row);
            s.store.arena_insert_before(page, v.row, next);
        }
    }
    views.splice(start..start, fresh);
    count
}

/// The quads of the selection and the caret over `view`'s lines; `None`
/// before the lines of what it draws are known.
#[allow(clippy::too_many_arguments)]
fn marks_of(
    st: &RichTextStyle,
    view: &BlockView,
    i: usize,
    sel: (DocPos, DocPos),
    head: DocPos,
    caret: bool,
    upstream: bool,
    width: f32,
) -> Option<Vec<Primitive>> {
    let (s, e) = sel;
    let quad = |rect: Rect, color: Rgba| {
        Primitive::Quad(Quad {
            rect,
            color,
            radius: 0.0,
            border: Border {
                width: 0.0,
                color: Rgba::TRANSPARENT,
            },
        })
    };
    let mut out = Vec::new();
    let selected = s != e && s.block <= i && i <= e.block;
    if view.shape.rule {
        let h = st.line_of(&BlockKind::Rule);
        if selected {
            out.push(quad(Rect::new(0.0, 0.0, width, h), st.selection));
        }
        if caret && head.block == i {
            out.push(quad(Rect::new(0.0, 0.0, 2.0, h), st.accent));
        }
        return Some(out);
    }
    let lines = view.lines()?;
    let em = st.size_of(&view.shown.kind);
    if selected {
        let from = view.to_drawn(if i == s.block { s.offset } else { 0 });
        let to = view.to_drawn(if i == e.block {
            e.offset
        } else {
            view.shown.len()
        });
        let extends = i < e.block;
        let last = lines.len() - 1;
        for (k, line) in lines.iter().enumerate() {
            let (ls, le) = (line.range.start, line.range.end);
            if from > le || (from == le && k < last) {
                continue;
            }
            if to < ls || (to == ls && k > 0) {
                break;
            }
            let a = from.max(ls);
            let b = to.min(le);
            let past = to > le || (k == last && extends);
            if a >= b && !past {
                continue;
            }
            let x0 = x_at(line, a);
            let x1 = if past {
                end_x(line) + em * 0.35
            } else if b == le && k < last {
                end_x(line)
            } else {
                x_at(line, b)
            };
            if x1 > x0 {
                out.push(quad(
                    Rect::new(x0, line.top, x1 - x0, line.bottom - line.top),
                    st.selection,
                ));
            }
        }
    }
    if caret && head.block == i {
        let c = match &view.preedit {
            Some((at, _)) => view.to_drawn(*at),
            None => view.to_drawn(head.offset),
        };
        let line = &lines[line_of(lines, &view.drawn, c, upstream)];
        let x = x_at(line, c);
        out.push(quad(
            Rect::new(x - 0.75, line.top, 1.5, line.bottom - line.top),
            st.accent,
        ));
    }
    Some(out)
}

/// The caret's line box in the space of `view`'s text, if its lines are
/// known.
pub(crate) fn caret_box(view: &BlockView, offset: usize, upstream: bool, line_h: f32) -> Rect {
    let Some(lines) = view.lines() else {
        return Rect::new(0.0, 0.0, 1.0, line_h);
    };
    let c = view.to_drawn(offset);
    let line = &lines[line_of(lines, &view.drawn, c, upstream)];
    Rect::new(x_at(line, c), line.top, 1.0, line.bottom - line.top)
}

/// Draws the editor again: the rows of the blocks that changed, the
/// numbers that changed, the selection, the caret, what an input method and
/// assistive technology are told, and the caret scrolled into view.
pub(crate) fn update(parts: &Parts, s: &mut StructureCx<'_>) {
    let Some(nodes) = parts.nodes.get() else {
        return;
    };
    let st = &parts.style;
    let rt = parts.rt.borrow();
    let doc = rt.document();
    let blocks = doc.blocks();
    let numbers = crate::markdown::list_numbers(blocks);
    let sel = rt.selection();
    let (sp, ep) = sel.ordered();
    let head = sel.head;
    let composing = rt.preedit().map(|(t, _)| t.to_owned());
    let pre = |i: usize| -> Option<(usize, String)> {
        composing
            .as_ref()
            .filter(|_| i == sp.block)
            .map(|t| (sp.offset, t.clone()))
    };
    let mut views = parts.views.borrow_mut();
    let mut relaid = None;
    if let Some(cover) = parts.cover.take() {
        relaid = Some(apply(parts, s, &mut views, blocks, &numbers, cover, &pre));
    }
    // Numbers that changed outside the edit, and a composition begun,
    // changed or ended.
    let mut count = relaid.unwrap_or(0);
    for (i, v) in views.iter_mut().enumerate() {
        let composed = v.preedit.is_some() || (composing.is_some() && i == sp.block);
        if v.number != numbers[i] || composed {
            let p = pre(i);
            if v.number != numbers[i] || v.preedit != p {
                declare(st, s.store, v, &blocks[i], numbers[i], p);
                count += 1;
                relaid.get_or_insert(0);
            }
        }
    }
    if relaid.is_some() {
        parts.relaid.set(count);
    }
    // The lines laid out since the last draw.
    let due = std::mem::take(&mut *parts.lines_due.borrow_mut());
    if !due.is_empty() {
        let at: HashMap<NodeId, usize> = if due.len() > 4 {
            views.iter().enumerate().map(|(i, v)| (v.text, i)).collect()
        } else {
            HashMap::new()
        };
        for id in due {
            let i = if at.is_empty() {
                views.iter().position(|v| v.text == id)
            } else {
                at.get(&id).copied()
            };
            if let Some(i) = i {
                views[i].lines = s.store.text_lines(id).cloned();
            }
        }
    }
    // The selection and the caret.
    let caret = parts.focused.get() && parts.blink_on.get() && sel.is_caret();
    let upstream = parts.upstream.get();
    let mut pending = false;
    for (i, v) in views.iter_mut().enumerate() {
        let wanted = (sp.block <= i && i <= ep.block) || i == head.block;
        if !wanted && !v.marked {
            continue;
        }
        let width = s.store.world(v.text).w;
        let prims = if wanted {
            match marks_of(st, v, i, (sp, ep), head, caret, upstream, width) {
                Some(p) => p,
                None => {
                    pending = true;
                    continue;
                }
            }
        } else {
            Vec::new()
        };
        if prims.is_empty() && !v.marked {
            continue;
        }
        v.marked = !prims.is_empty();
        s.store
            .set_drawing(v.marks, Drawing::new(Arc::from(prims), Vec2::ZERO));
    }
    // Where an input method's window goes.
    let root = s.store.world(nodes.root);
    let line_h = blocks
        .get(head.block)
        .map_or(st.font_size, |b| st.line_of(&b.kind));
    let caret_at = views.get(head.block).map(|v| {
        let b = caret_box(v, head.offset, upstream, line_h);
        let w = s.store.world(v.text);
        Rect::new(b.x + w.x - root.x, b.y + w.y - root.y, b.w, b.h)
    });
    s.store.set_text_entry(
        nodes.root,
        Some(TextEntryRequest {
            caret: caret_at.unwrap_or(Rect::new(0.0, 0.0, 1.0, line_h)),
            kind: InputKind::Text,
            multiline: true,
        }),
    );
    // What assistive technology reads.
    let said = (doc.version(), sel);
    if *parts.said.borrow() != said {
        *parts.said.borrow_mut() = said;
        let hint = if sel.is_caret() {
            let text = blocks[head.block].text();
            let col = text[..head.offset.min(text.len())].chars().count();
            format!("Block {}, character {}", head.block + 1, col + 1)
        } else {
            let n: usize = rt.selected_text().chars().count();
            format!("{n} characters selected")
        };
        s.store.set_semantics(
            nodes.root,
            Semantics::role(Role::TextField)
                .with_label(parts.label.clone())
                .with_value(doc.plain_text())
                .with_hint(hint),
        );
    }
    // The caret into view, once its line is laid out.
    if parts.reveal.get()
        && !pending
        && let Some(v) = views.get(head.block)
        && (v.shape.rule || v.lines().is_some())
    {
        let b = caret_box(v, head.offset, upstream, line_h);
        let text = s.store.world(v.text);
        let page = s.store.world(nodes.page);
        let view = s.store.world(nodes.scroll);
        if text.h > 0.0 && view.h > 0.0 {
            parts.reveal.set(false);
            let top = text.y - page.y + b.y;
            let bottom = top + b.h;
            let offset = s.store.scroll(nodes.scroll).y;
            let margin = st.padding;
            let to = if top < offset + margin {
                Some((top - margin).max(0.0))
            } else if bottom > offset + view.h - margin {
                Some(bottom - view.h + margin)
            } else {
                None
            };
            if let Some(y) = to {
                s.store
                    .request_scroll(nodes.scroll, ScrollRequest::To(Vec2::new(0.0, y)));
            }
        }
    }
}
