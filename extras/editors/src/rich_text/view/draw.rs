//! Drawing the document: a keyed virtual list with a row of nodes for each
//! block it mounts, declared again only when its block changed, and the
//! selection and the caret drawn over the lines each block's text was laid
//! out with. A block's row is keyed by its id and the shape it is built in,
//! so an edit that shifts the blocks keeps every mounted row, and only the
//! blocks in view hold nodes, lines and a copy of what they draw.

use std::collections::HashMap;
use std::sync::Arc;

use viso_render::{Border, Quad};
use viso_ui::{
    Align, Alignment2D, Axis, BoxStyle, BuildCx, Drawing, FlexStyle, FontSize, FontSlant,
    FontWeight, InputKind, Inset, LeafStyle, Length, LengthTerms, NodeId, PathCmd, Point,
    Primitive, Rect, Rgba, Role, ScrollRequest, Semantics, Sizing, SpanStyle, StackStyle, Stroke,
    StructureCx, TextAlign, TextEntryRequest, TextRequest, TextSpan, TextStyle, Vec2,
};

use super::pieces::{self, Line, Lines, Piece};
use super::{Cover, Parts, RichTextStyle};
use crate::rich_text::model::{Block, BlockId, BlockKind, DocPos, DocSelection, Mark};
use viso_ui::virtual_list::ItemKey;

/// What a block's text ends with when it would end on no character of a
/// line of its own: an empty block, or one ending in a line break, still
/// draws a line, and a caret stop on it.
const END: &str = "\u{200B}";

/// What stands beside a block's text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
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

/// The key of block `i`'s row: its id, the shape its row is built in and
/// whether it is the first or the last, which take the page's padding.
pub(crate) fn key_of(blocks: &[Block], i: usize) -> ItemKey {
    let Some(b) = blocks.get(i) else {
        return ItemKey(u64::MAX - i as u64);
    };
    let s = Shape::of(&b.kind);
    let bits = (u64::from(s.depth) << 8)
        | ((s.gutter as u64) << 4)
        | (u64::from(s.code) << 3)
        | (u64::from(s.rule) << 2)
        | (u64::from(i == 0) << 1)
        | u64::from(i + 1 == blocks.len());
    ItemKey((b.id().0 << 16) | bits)
}

/// The views of the blocks whose rows the list mounts, by block.
#[derive(Debug, Default)]
pub(crate) struct Views {
    by_id: HashMap<BlockId, BlockView>,
}

impl Views {
    /// Block `i`'s view, while its row is mounted.
    pub fn at(&self, blocks: &[Block], i: usize) -> Option<&BlockView> {
        let v = self.by_id.get(&blocks.get(i)?.id())?;
        (v.at == i).then_some(v)
    }

    /// The views, by block.
    pub fn ordered(&self) -> Vec<&BlockView> {
        let mut out: Vec<&BlockView> = self.by_id.values().collect();
        out.sort_unstable_by_key(|v| v.at);
        out
    }

    pub fn len(&self) -> usize {
        self.by_id.len()
    }
}

/// One block as drawn: its nodes and what they show.
#[derive(Debug)]
pub(crate) struct BlockView {
    pub id: BlockId,
    /// The block it draws, as of the last draw.
    pub at: usize,
    /// Its row's key.
    pub key: ItemKey,
    /// The block's row: the room round it, its gutter and its body.
    pub row: NodeId,
    /// The bullet, the number or the check box.
    pub marker: Option<NodeId>,
    /// The drawing over the text holding the selection and the caret.
    pub marks: NodeId,
    /// The column of the text's pieces; a rule's body.
    pub text: NodeId,
    /// The pieces of what the text draws, a text node each, in order.
    pub pieces: Vec<Piece>,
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
    /// Whether its drawing holds anything.
    pub marked: bool,
}

impl BlockView {
    /// Whether it draws a rule, which holds no text.
    pub fn shape_is_rule(&self) -> bool {
        self.shape.rule
    }

    /// Its lines, while they are those of the text it draws.
    pub fn lines(&self) -> Option<Lines<'_>> {
        Lines::of(&self.pieces)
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
pub(crate) fn line_of(lines: &Lines<'_>, drawn: &str, c: usize, upstream: bool) -> usize {
    let k = lines.ending_past(c);
    if upstream && k > 0 && c == lines.get(k).start() && !hard_end(drawn, &lines.get(k - 1)) {
        k - 1
    } else {
        k
    }
}

/// Whether `line` of `drawn` ends at a line break rather than a wrap.
pub(crate) fn hard_end(drawn: &str, line: &Line<'_>) -> bool {
    drawn.get(..line.end()).is_some_and(|t| t.ends_with('\n'))
}

/// The x a caret at drawn offset `o` stands at on `line`.
pub(crate) fn x_at(line: &Line<'_>, o: usize) -> f32 {
    if let Some((_, x)) = line.stops().find(|s| s.0 == o) {
        return x;
    }
    line.stops()
        .filter(|s| s.0 <= o)
        .max_by_key(|s| s.0)
        .or(line.stops().next())
        .map_or(0.0, |s| s.1)
}

/// The rightmost x on `line`.
fn end_x(line: &Line<'_>) -> f32 {
    line.stops().map(|s| s.1).fold(0.0, f32::max)
}

/// The drawn offset on `line` nearest `x`, and whether it is the line's
/// wrapped end.
pub(crate) fn offset_at(line: &Line<'_>, drawn: &str, x: f32, last: bool) -> (usize, bool) {
    let mut o = line
        .stops()
        .min_by(|a, b| (a.1 - x).abs().total_cmp(&(b.1 - x).abs()))
        .map_or(line.start(), |s| s.0);
    // A press past a broken line's end lands before its break.
    if hard_end(drawn, line) && o >= line.end() {
        o = line.end() - 1;
    }
    let wrapped_end = !last && o >= line.end() && !hard_end(drawn, line);
    (o, wrapped_end)
}

/// The line of `lines` nearest `y`.
pub(crate) fn line_at(lines: &Lines<'_>, y: f32) -> usize {
    lines.below(y)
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
    // The marks over each stretch between cuts, swept along: those started
    // by its start and not ended, in the order the block keeps them.
    let mut order: Vec<usize> = (0..marked.len()).collect();
    order.sort_by_key(|&i| (marked[i].0, i));
    let mut next = 0;
    let mut over: Vec<usize> = Vec::new();
    let mut out: Vec<TextSpan> = Vec::new();
    for w in cuts.windows(2) {
        let (a, b) = (w[0], w[1]);
        over.retain(|&i| marked[i].1 > a);
        while let Some(&i) = order.get(next).filter(|&&i| marked[i].0 <= a) {
            let at = over.partition_point(|&j| j < i);
            over.insert(at, i);
            next += 1;
        }
        let mut style = SpanStyle::default();
        for &(_, _, m) in over.iter().map(|&i| &marked[i]).filter(|m| b <= m.1) {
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

/// The text request drawing `drawn`, the text of `block` or a piece of it.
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

/// Builds the row of block `i` of `blocks` into `cx`: the page's room
/// round it, its gutter and its body.
fn build_row(st: &RichTextStyle, cx: &mut BuildCx<'_>, blocks: &[Block], i: usize) -> BlockView {
    let block = &blocks[i];
    let shape = Shape::of(&block.kind);
    let line = st.line_of(&block.kind);
    let gw = gutter_width(st);
    let mut marker = None;
    let mut text = None;
    let mut marks = None;
    let room = Inset {
        left: st.padding,
        top: if i == 0 { st.padding } else { 0.0 },
        right: st.padding,
        bottom: if i + 1 == blocks.len() {
            st.padding
        } else {
            st.block_gap
        },
    };
    let row = cx
        .flex(
            FlexStyle {
                axis: Axis::Column,
                padding: room,
                size: Sizing {
                    width: Length::fill(),
                    height: Length::Fit,
                },
                ..FlexStyle::default()
            },
            |cx| {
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
                                    let t = cx.flex(
                                        FlexStyle {
                                            axis: Axis::Column,
                                            size: Sizing {
                                                width: Length::fill(),
                                                height: Length::Fit,
                                            },
                                            ..FlexStyle::default()
                                        },
                                        |_| {},
                                    );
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
                );
            },
        )
        .id();
    BlockView {
        id: block.id(),
        at: i,
        key: key_of(blocks, i),
        row,
        marker,
        marks: marks.expect("built"),
        text: text.expect("built"),
        pieces: Vec::new(),
        shape,
        shown: block.clone(),
        drawn: String::new(),
        preedit: None,
        number: 0,
        marked: false,
    }
}

/// Gives `view` `block` to draw, with number `number` and the composition
/// `pre`.
fn declare(
    st: &RichTextStyle,
    s: &mut StructureCx<'_>,
    view: &mut BlockView,
    block: &Block,
    number: u32,
    pre: Option<(usize, String)>,
) {
    let drawn = drawn_text(block, pre.as_ref());
    if !view.shape.rule {
        let spans = spans(st, block, pre.as_ref());
        lay_pieces(st, s, view, block, &drawn, &spans);
    }
    let store = &mut *s.store;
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

/// Gives `view`'s pieces `drawn`, what `block` draws now, with `spans`:
/// the pieces the change reaches are cut again and drawn again, a node
/// added or freed as there are more or fewer, the rest keep their nodes
/// and lines, drawn again only when what they draw in changed.
fn lay_pieces(
    st: &RichTextStyle,
    s: &mut StructureCx<'_>,
    view: &mut BlockView,
    block: &Block,
    drawn: &str,
    spans: &[TextSpan],
) {
    let restyled = view.pieces.is_empty() || view.shown.kind != block.kind;
    let (front, back, between) = pieces::recut(&view.drawn, drawn, &view.pieces, |p| &p.range);
    let grew = drawn.len() as isize - view.drawn.len() as isize;
    let old = std::mem::take(&mut view.pieces);
    let mut old = old.into_iter();
    let mut out: Vec<Piece> = Vec::with_capacity(front + between.len() + (old.len() - back));
    out.extend(old.by_ref().take(front));
    let mut gone: Vec<Piece> = old.by_ref().take(back - front).collect();
    let after: Vec<Piece> = old
        .map(|mut p| {
            p.range =
                p.range.start.wrapping_add_signed(grew)..p.range.end.wrapping_add_signed(grew);
            p
        })
        .collect();
    let before = after.first().map(|p| p.node);
    gone.reverse();
    for range in between {
        let node = match gone.pop() {
            Some(p) => p.node,
            None => {
                let node = {
                    let mut cx = BuildCx::with_parent(s.store, s.states, s.bindings, view.text);
                    cx.leaf(LeafStyle {
                        size: Sizing {
                            width: Length::fill(),
                            height: Length::Fit,
                        },
                        style: BoxStyle::NONE,
                    })
                    .id()
                };
                if before.is_some() {
                    s.store.arena_detach(node);
                    s.store.arena_insert_before(view.text, node, before);
                }
                s.store.keep_text_lines(node);
                node
            }
        };
        out.push(Piece {
            node,
            range,
            spans: Vec::new(),
            lines: None,
            top: 0.0,
            first: 0,
        });
        // A piece cut again is drawn again whatever it held.
        out.last_mut().expect("pushed").first = usize::MAX;
    }
    let mut scratch = Vec::new();
    for p in gone {
        s.store.free_tree(p.node, s.effects, &mut scratch);
    }
    out.extend(after);
    let mut next = 0;
    for p in &mut out {
        let own = pieces::spans_over(spans, &p.range, &mut next);
        if !restyled && p.first != usize::MAX && own == p.spans {
            continue;
        }
        let text = pieces::node_text(drawn, &p.range, END).to_owned();
        let len = text.len();
        let given = own
            .iter()
            .filter(|s| s.range.start < len)
            .map(|s| TextSpan {
                range: s.range.start..s.range.end.min(len),
                style: s.style.clone(),
            })
            .collect();
        s.store.set_text(p.node, request(st, block, text, given));
        p.spans = own;
        p.lines = None;
        p.first = usize::MAX;
    }
    view.pieces = out;
}

/// The composition block `i` draws: the input method's text at the
/// selection's start, in the block it starts in.
fn composition(rt: &crate::rich_text::RichText, i: usize) -> Option<(usize, String)> {
    let (sp, _) = rt.selection().ordered();
    rt.preedit()
        .filter(|_| i == sp.block)
        .map(|(t, _)| (sp.offset, t.to_owned()))
}

/// Builds block `i`'s row into `cx`, as the list mounts it, and keeps its
/// view.
pub(crate) fn mount(parts: &Parts, i: usize, cx: &mut BuildCx<'_>) {
    let Ok(rt) = parts.rt.try_borrow() else {
        return;
    };
    let doc = rt.document();
    let blocks = doc.blocks();
    if i >= blocks.len() {
        return;
    }
    let st = &parts.style;
    let number = parts.number_of(doc, i);
    let mut v = build_row(st, cx, blocks, i);
    let list = parts.nodes.get().map(|n| n.list);
    let mut views = parts.views.borrow_mut();
    cx.structure(|s| {
        declare(st, s, &mut v, &blocks[i], number, composition(&rt, i));
        // Rows the list parked since are dropped now and then, so a long
        // scroll with nothing else to draw keeps no more than it shows.
        if views.len() >= parts.prune_at.get()
            && let Some(list) = list
        {
            views.by_id.retain(|_, v| s.store.within(v.row, list));
            parts.prune_at.set((views.len() * 2).max(PRUNE_AT));
        }
    });
    views.by_id.insert(v.id, v);
    parts.relaid.set(parts.relaid.get() + 1);
}

/// How many views are kept before the rows parked are looked for.
pub(crate) const PRUNE_AT: usize = 256;

/// Tells the list the blocks `cover` says changed, and moves the views of
/// the blocks after them with them; the views of blocks gone are dropped.
fn tell_list(
    s: &mut StructureCx<'_>,
    list: NodeId,
    views: &mut Views,
    blocks: &[Block],
    cover: Cover,
) {
    let old_len = s.lists.get(list).map_or(0, |l| l.item_count());
    let len = blocks.len();
    let start = cover.start.min(old_len).min(len);
    let keep = cover.keep.min(old_len - start).min(len - start);
    let (old_end, new_end) = (old_len - keep, len - keep);
    if old_end == new_end {
        // As many blocks as there were: each keeps its extent, a block
        // changed in view is measured again as it is laid out again.
        if let Some(l) = s.lists.get_mut(list) {
            l.mark_data_dirty();
        }
    } else {
        viso_ui::virtual_list::splice_estimated(
            s.lists,
            list,
            start,
            old_end - start,
            new_end - start,
        );
    }
    let mut lost = false;
    for v in views.by_id.values_mut() {
        if v.at >= old_end {
            v.at = v.at - old_end + new_end;
        } else if v.at >= start {
            v.at = usize::MAX;
            lost = true;
        }
    }
    if lost {
        for (i, b) in blocks.iter().enumerate().take(new_end).skip(start) {
            if let Some(v) = views.by_id.get_mut(&b.id()) {
                v.at = i;
            }
        }
        views.by_id.retain(|_, v| v.at != usize::MAX);
    }
}

/// Drops the views of rows the list no longer mounts, and of blocks whose
/// row is to be built again: their key changed.
fn prune(parts: &Parts, s: &StructureCx<'_>, list: NodeId, views: &mut Views, blocks: &[Block]) {
    let Some(l) = s.lists.get(list) else {
        return;
    };
    let mut keys = parts.keys.borrow_mut();
    keys.clear();
    keys.extend(l.mounted_keys().map(|(k, _)| k.0));
    keys.sort_unstable();
    views.by_id.retain(|_, v| {
        v.at < blocks.len() && key_of(blocks, v.at) == v.key && keys.binary_search(&v.key.0).is_ok()
    });
}

/// How many characters `sel` holds in `blocks`, a line break between
/// blocks one.
fn selected_chars(blocks: &[Block], sel: DocSelection) -> usize {
    let (s, e) = sel.ordered();
    (s.block..=e.block)
        .map(|i| {
            let text = blocks[i].text();
            let from = if i == s.block { s.offset } else { 0 };
            let to = if i == e.block { e.offset } else { text.len() };
            text.get(from.min(to)..to).map_or(0, |t| t.chars().count()) + usize::from(i > s.block)
        })
        .sum()
}

/// The most blocks, and bytes, of a document assistive technology is told
/// of round the caret, in place of all its text.
const SAID_BLOCKS: usize = 2000;
const SAID_BYTES: usize = 64 << 10;

/// What assistive technology reads as the editor's value: the document's
/// text, or past [`SAID_BLOCKS`] blocks or [`SAID_BYTES`] bytes the blocks
/// round the caret, a block longer than that cut round it.
fn said_text(blocks: &[Block], head: DocPos) -> String {
    let Some(last) = blocks.len().checked_sub(1) else {
        return String::new();
    };
    let at = head.block.min(last);
    let own = blocks[at].text();
    let mut part = 0..own.len();
    if own.len() > SAID_BYTES {
        let floor = |mut i: usize| {
            while !own.is_char_boundary(i) {
                i -= 1;
            }
            i
        };
        let from = floor(head.offset.min(own.len()).saturating_sub(SAID_BYTES / 2));
        part = from..floor((from + SAID_BYTES).min(own.len()));
    }
    // Out from the caret's block, a block a side at a time, while they fit.
    let (mut lo, mut hi, mut size) = (at, at + 1, part.len());
    loop {
        let mut grew = false;
        for after in [true, false] {
            let next = if after { hi } else { lo.wrapping_sub(1) };
            if hi - lo < SAID_BLOCKS
                && next <= last
                && size + 1 + blocks[next].text().len() <= SAID_BYTES
            {
                size += 1 + blocks[next].text().len();
                if after {
                    hi += 1
                } else {
                    lo -= 1
                }
                grew = true;
            }
        }
        if !grew {
            break;
        }
    }
    let mut out = String::with_capacity(size);
    for (i, b) in blocks.iter().enumerate().take(hi).skip(lo) {
        if i > lo {
            out.push('\n');
        }
        let text = b.text();
        out.push_str(if i == at { &text[part.clone()] } else { text });
    }
    out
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
        for (k, line) in lines.from(lines.ending_past(from).saturating_sub(1)) {
            let (ls, le) = (line.start(), line.end());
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
            let x0 = x_at(&line, a);
            let x1 = if past {
                end_x(&line) + em * 0.35
            } else if b == le && k < last {
                end_x(&line)
            } else {
                x_at(&line, b)
            };
            if x1 > x0 {
                out.push(quad(
                    Rect::new(x0, line.top(), x1 - x0, line.bottom() - line.top()),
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
        let line = lines.get(line_of(&lines, &view.drawn, c, upstream));
        let x = x_at(&line, c);
        out.push(quad(
            Rect::new(x - 0.75, line.top(), 1.5, line.bottom() - line.top()),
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
    let line = lines.get(line_of(&lines, &view.drawn, c, upstream));
    Rect::new(x_at(&line, c), line.top(), 1.0, line.bottom() - line.top())
}

/// Draws the editor again: tells the list the blocks that changed, gives
/// the mounted rows of those that changed or were renumbered what they draw
/// now, and draws the selection, the caret, what an input method and
/// assistive technology are told, and the caret scrolled into view.
pub(crate) fn update(parts: &Parts, s: &mut StructureCx<'_>) {
    let Some(nodes) = parts.nodes.get() else {
        return;
    };
    let st = &parts.style;
    let rt = parts.rt.borrow();
    let doc = rt.document();
    let blocks = doc.blocks();
    let sel = rt.selection();
    let (sp, ep) = sel.ordered();
    let head = sel.head;
    let mut views = parts.views.borrow_mut();
    let mut relaid = None;
    if let Some(cover) = parts.cover.take() {
        tell_list(s, nodes.list, &mut views, blocks, cover);
        viso_ui::virtual_list::set_item_count(s.lists, nodes.list, blocks.len());
        relaid = Some(0);
    }
    prune(parts, s, nodes.list, &mut views, blocks);
    // The rows of blocks that changed, were renumbered, or began, changed
    // or ended a composition.
    for v in views.by_id.values_mut() {
        let i = v.at;
        let number = parts.number_of(doc, i);
        let composing = v.preedit.is_some() || (rt.preedit().is_some() && i == sp.block);
        if v.shown == blocks[i] && v.number == number && !composing {
            continue;
        }
        let p = composition(&rt, i);
        if v.shown != blocks[i] || v.number != number || v.preedit != p {
            declare(st, s, v, &blocks[i], number, p);
            *relaid.get_or_insert(0) += 1;
        }
    }
    if let Some(count) = relaid {
        parts.relaid.set(count);
    }
    // The lines laid out since the last draw.
    let due = std::mem::take(&mut *parts.lines_due.borrow_mut());
    if !due.is_empty() {
        for v in views.by_id.values_mut() {
            let mut told = false;
            for p in &mut v.pieces {
                if due.contains(&p.node)
                    && let Some(lines) = s
                        .store
                        .text_lines(p.node)
                        .filter(|l| l.text == pieces::node_text(&v.drawn, &p.range, END))
                {
                    p.lines = Some(pieces::fit(lines.clone(), &v.drawn[p.range.clone()]));
                    told = true;
                }
            }
            if told {
                pieces::stack(&mut v.pieces);
            }
        }
    }
    // The selection and the caret.
    let caret = parts.focused.get() && parts.blink_on.get() && sel.is_caret();
    let upstream = parts.upstream.get();
    let mut pending = false;
    for v in views.by_id.values_mut() {
        let i = v.at;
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
    let caret_at = views.at(blocks, head.block).map(|v| {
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
            format!("{} characters selected", selected_chars(blocks, sel))
        };
        s.store.set_semantics(
            nodes.root,
            Semantics::role(Role::TextField)
                .with_label(parts.label.clone())
                .with_value(said_text(blocks, head))
                .with_hint(hint),
        );
    }
    // The caret into view: its block's row first, then its line once that
    // is laid out.
    if parts.reveal.get() && !pending {
        match views.at(blocks, head.block) {
            None => {
                if let Some(l) = s.lists.get_mut(nodes.list) {
                    l.show_index(head.block);
                }
            }
            Some(v) if v.shape.rule || v.lines().is_some() => {
                let b = caret_box(v, head.offset, upstream, line_h);
                let text = s.store.world(v.text);
                let canvas = s.lists.get(nodes.list).map(|l| s.store.world(l.canvas()));
                let view = s.store.world(nodes.list);
                if let Some(page) = canvas
                    && text.h > 0.0
                    && view.h > 0.0
                {
                    parts.reveal.set(false);
                    let top = text.y - page.y + b.y;
                    let bottom = top + b.h;
                    let offset = s.store.scroll(nodes.list).y;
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
                            .request_scroll(nodes.list, ScrollRequest::To(Vec2::new(0.0, y)));
                    }
                }
            }
            Some(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assistive_text_is_the_document_round_the_caret_within_its_bounds() {
        let blocks: Vec<Block> = ["one", "two", "three"].map(Block::paragraph).into();
        assert_eq!(said_text(&blocks, DocPos::new(1, 0)), "one\ntwo\nthree");
        // Many blocks: those round the caret.
        let many: Vec<Block> = (0..5000).map(|i| Block::paragraph(i.to_string())).collect();
        let said = said_text(&many, DocPos::new(4000, 0));
        assert_eq!(said.lines().count(), SAID_BLOCKS);
        assert!(said.lines().any(|l| l == "4000"));
        // A long block: cut round the caret, on a character boundary.
        let long = vec![Block::paragraph("é".repeat(SAID_BYTES))];
        let said = said_text(&long, DocPos::new(0, SAID_BYTES));
        assert!(said.len() <= SAID_BYTES && said.len() > SAID_BYTES - 4);
        // Long blocks beside the caret's are left out.
        let mixed = vec![
            Block::paragraph("x".repeat(SAID_BYTES)),
            Block::paragraph("here"),
        ];
        assert_eq!(said_text(&mixed, DocPos::new(1, 0)), "here");
    }
}
