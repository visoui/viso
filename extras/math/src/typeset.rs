//! A laid-out formula — its glyphs and rules placed — and the retained
//! drawing it paints as, made once per source, size and color and kept.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use ttf_parser::{GlyphId, OutlineBuilder};
use viso_render::{Path, PathPaint};
use viso_ui::{Drawing, PathCmd, Point, Primitive, Rgba, Vec2};

use crate::font::MathFont;
use crate::layout::{Engine, Style};
use crate::parse::{ParseError, parse};

/// A glyph of a laid-out formula.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MathGlyph {
    /// The glyph's id in the math font.
    pub glyph: u16,
    /// Its origin: `x` from the formula's left, `y` down from its baseline,
    /// in pixels.
    pub x: f32,
    pub y: f32,
    /// The size it draws at, in pixels per em.
    pub size: f32,
    /// Its color; the formula's own when `None`.
    pub color: Option<Rgba>,
    /// The part of it that draws, for a piece of a grown glyph; all of it
    /// when `None`.
    pub clip: Option<GlyphClip>,
}

/// The part of a glyph that draws: a piece of a grown delimiter, radical,
/// brace or arrow keeps to its stretch along the axis the glyph grows on,
/// so it abuts its neighbours rather than overlapping them, and the joint
/// fills as the inside of one glyph does.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GlyphClip {
    /// Between these `x`s, from the formula's left.
    Columns(f32, f32),
    /// Between these `y`s, down from the formula's baseline.
    Rows(f32, f32),
}

/// A filled rectangle of a laid-out formula: a fraction's bar, a
/// radical's vinculum, a frame's side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MathRule {
    /// Its top left: `x` from the formula's left, `y` down from its
    /// baseline, in pixels.
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub color: Option<Rgba>,
}

/// A laid-out formula: how wide it is, how far it reaches above and below
/// its baseline, and its glyphs and rules.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Typeset {
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
    pub glyphs: Vec<MathGlyph>,
    pub rules: Vec<MathRule>,
}

/// How a formula is set.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MathStyle {
    /// Its size, in pixels per em of the text it sits in.
    pub size: f32,
    /// Displayed, as `$$…$$` is, rather than inline: larger operators,
    /// limits over and under them, fractions in full size.
    pub display: bool,
    /// The ink of what is not colored otherwise.
    pub color: Rgba,
}

impl Default for MathStyle {
    fn default() -> Self {
        MathStyle {
            size: 16.0,
            display: false,
            color: Rgba::new(0.0, 0.0, 0.0, 1.0),
        }
    }
}

/// Lay out the formula `source` in `font`.
pub fn typeset(source: &str, font: &MathFont, size: f32, display: bool) -> Typeset {
    let formula = parse(source);
    lay_out(&formula.nodes, font, size, display)
}

fn lay_out(nodes: &[crate::parse::Node], font: &MathFont, size: f32, display: bool) -> Typeset {
    let style = if display { Style::DISPLAY } else { Style::TEXT };
    Engine::new(font, size).run(nodes, style)
}

impl Typeset {
    /// Its height: ascent and descent.
    pub fn height(&self) -> f32 {
        self.ascent + self.descent
    }

    /// The retained drawing of it in `font`, `color` its ink: a drawing
    /// space `width` by its height, the baseline its ascent down. Each
    /// color's glyph outlines and rules fill as one path, so pieces that
    /// overlap — a grown delimiter's, a radical's sign and its bar — fill
    /// as one shape.
    pub fn drawing(&self, font: &MathFont, color: Rgba) -> Drawing {
        let face = font.face();
        let upem = font.units_per_em();
        let mut groups: Vec<(Rgba, Vec<PathCmd>)> = Vec::new();
        let group = |groups: &mut Vec<(Rgba, Vec<PathCmd>)>, c: Rgba| -> usize {
            match groups.iter().position(|(g, _)| *g == c) {
                Some(at) => at,
                None => {
                    groups.push((c, Vec::new()));
                    groups.len() - 1
                }
            }
        };
        let baseline = self.ascent;
        for g in &self.glyphs {
            let at = group(&mut groups, g.color.unwrap_or(color));
            let scale = g.size / upem;
            let cmds = &mut groups[at].1;
            match g.clip {
                None => {
                    let mut pen = Pen {
                        cmds,
                        x: g.x,
                        y: baseline + g.y,
                        scale,
                        open: false,
                    };
                    face.outline_glyph(GlyphId(g.glyph), &mut pen);
                    pen.finish();
                }
                Some(clip) => {
                    let (rows, lo, hi) = match clip {
                        GlyphClip::Columns(lo, hi) => (false, lo, hi),
                        GlyphClip::Rows(lo, hi) => (true, baseline + lo, baseline + hi),
                    };
                    let mut pen = ClipPen {
                        cmds,
                        x: g.x,
                        y: baseline + g.y,
                        scale,
                        rows,
                        lo,
                        hi,
                        contour: Vec::new(),
                        scratch: Vec::new(),
                    };
                    face.outline_glyph(GlyphId(g.glyph), &mut pen);
                    pen.flush();
                }
            }
        }
        for r in &self.rules {
            let at = group(&mut groups, r.color.unwrap_or(color));
            let (x0, x1) = (r.x, r.x + r.w);
            let (top, bottom) = (baseline + r.y, baseline + r.y + r.h);
            // Wound as the font winds its outer contours, so a rule and a
            // glyph it touches add up rather than cancel.
            let corners = if font.ccw {
                [(x0, bottom), (x1, bottom), (x1, top), (x0, top)]
            } else {
                [(x0, bottom), (x0, top), (x1, top), (x1, bottom)]
            };
            let cmds = &mut groups[at].1;
            cmds.push(PathCmd::MoveTo(Point::new(corners[0].0, corners[0].1)));
            for &(x, y) in &corners[1..] {
                cmds.push(PathCmd::LineTo(Point::new(x, y)));
            }
            cmds.push(PathCmd::Close);
        }
        let primitives: Vec<Primitive> = groups
            .into_iter()
            .filter(|(_, cmds)| !cmds.is_empty())
            .map(|(color, cmds)| {
                // Glyph outlines and the rules among them, weighed as text.
                Primitive::Path(Box::new(Path {
                    cmds,
                    fill: Some(color),
                    stroke: None,
                    shadow: None,
                    paint: PathPaint {
                        text: true,
                        ..PathPaint::default()
                    },
                }))
            })
            .collect();
        Drawing::new(primitives, Vec2::new(self.width, self.height()))
    }
}

/// Outline commands into path commands at a glyph's origin and scale.
struct Pen<'a> {
    cmds: &'a mut Vec<PathCmd>,
    x: f32,
    y: f32,
    scale: f32,
    open: bool,
}

impl Pen<'_> {
    fn at(&self, x: f32, y: f32) -> Point {
        Point::new(self.x + x * self.scale, self.y - y * self.scale)
    }

    fn finish(&mut self) {
        if self.open {
            self.cmds.push(PathCmd::Close);
            self.open = false;
        }
    }
}

impl OutlineBuilder for Pen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.finish();
        let p = self.at(x, y);
        self.cmds.push(PathCmd::MoveTo(p));
        self.open = true;
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.at(x, y);
        self.cmds.push(PathCmd::LineTo(p));
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (c, p) = (self.at(x1, y1), self.at(x, y));
        self.cmds.push(PathCmd::QuadTo(c, p));
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let (c1, c2, p) = (self.at(x1, y1), self.at(x2, y2), self.at(x, y));
        self.cmds.push(PathCmd::CubicTo(c1, c2, p));
    }

    fn close(&mut self) {
        self.finish();
    }
}

/// Outline commands into straight-edged contours kept to a band, at a
/// glyph's origin and scale: a piece of a grown glyph cut at its joints.
struct ClipPen<'a> {
    cmds: &'a mut Vec<PathCmd>,
    x: f32,
    y: f32,
    scale: f32,
    /// The band runs across rows (`y`) rather than columns (`x`).
    rows: bool,
    lo: f32,
    hi: f32,
    contour: Vec<Point>,
    scratch: Vec<Point>,
}

fn dist(a: Point, b: Point) -> f32 {
    ((a.x - b.x).powi(2) + (a.y - b.y).powi(2)).sqrt()
}

/// How many straight pieces a curve whose control polygon is `len`
/// pixels long flattens into.
fn pieces(len: f32) -> usize {
    ((len / 0.75).sqrt().ceil() as usize).clamp(1, 32)
}

impl ClipPen<'_> {
    fn at(&self, x: f32, y: f32) -> Point {
        Point::new(self.x + x * self.scale, self.y - y * self.scale)
    }

    fn last(&self) -> Point {
        self.contour.last().copied().unwrap_or(Point::new(0.0, 0.0))
    }

    /// Cut the contour to the band and emit what is left.
    fn flush(&mut self) {
        if self.contour.len() < 3 {
            self.contour.clear();
            return;
        }
        let rows = self.rows;
        let along = |p: Point| if rows { p.y } else { p.x };
        let (lo, hi) = (self.lo, self.hi);
        for (bound, keep_above) in [(lo, true), (hi, false)] {
            self.scratch.clear();
            let n = self.contour.len();
            for i in 0..n {
                let (a, b) = (self.contour[i], self.contour[(i + 1) % n]);
                let inside = |p: Point| {
                    if keep_above {
                        along(p) >= bound
                    } else {
                        along(p) <= bound
                    }
                };
                let (ia, ib) = (inside(a), inside(b));
                if ia {
                    self.scratch.push(a);
                }
                if ia != ib {
                    let t = (bound - along(a)) / (along(b) - along(a));
                    self.scratch
                        .push(Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t));
                }
            }
            std::mem::swap(&mut self.contour, &mut self.scratch);
            if self.contour.len() < 3 {
                self.contour.clear();
                return;
            }
        }
        self.cmds.push(PathCmd::MoveTo(self.contour[0]));
        for &p in &self.contour[1..] {
            self.cmds.push(PathCmd::LineTo(p));
        }
        self.cmds.push(PathCmd::Close);
        self.contour.clear();
    }
}

impl OutlineBuilder for ClipPen<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.flush();
        let p = self.at(x, y);
        self.contour.push(p);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.at(x, y);
        self.contour.push(p);
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let (a, c, b) = (self.last(), self.at(x1, y1), self.at(x, y));
        let len = dist(a, c) + dist(c, b);
        let n = pieces(len);
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            self.contour.push(Point::new(
                u * u * a.x + 2.0 * u * t * c.x + t * t * b.x,
                u * u * a.y + 2.0 * u * t * c.y + t * t * b.y,
            ));
        }
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let a = self.last();
        let (c1, c2, b) = (self.at(x1, y1), self.at(x2, y2), self.at(x, y));
        let len = dist(a, c1) + dist(c1, c2) + dist(c2, b);
        let n = pieces(len);
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let u = 1.0 - t;
            let (w0, w1, w2, w3) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
            self.contour.push(Point::new(
                w0 * a.x + w1 * c1.x + w2 * c2.x + w3 * b.x,
                w0 * a.y + w1 * c1.y + w2 * c2.y + w3 * b.y,
            ));
        }
    }

    fn close(&mut self) {
        self.flush();
    }
}

/// A formula made ready to draw: its extent, its drawing and what is read
/// for it.
#[derive(Debug, Clone, PartialEq)]
pub struct MathBox {
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
    /// What it draws: a drawing space `width` by `ascent + descent`.
    pub drawing: Drawing,
    /// The formula read aloud.
    pub speech: Arc<str>,
    /// What in its source could not be read as written.
    pub errors: Arc<[ParseError]>,
}

impl MathBox {
    pub fn height(&self) -> f32 {
        self.ascent + self.descent
    }

    /// The box as a text's span draws it in place of its text.
    pub fn inline_box(&self) -> viso_ui::InlineBox {
        viso_ui::InlineBox {
            width: self.width,
            ascent: self.ascent,
            descent: self.descent,
            drawing: self.drawing.clone(),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    font: u64,
    size: u32,
    display: bool,
    color: [u32; 4],
    source: Box<str>,
}

/// How many formulas each thread keeps made.
const KEPT: usize = 512;

#[derive(Default)]
struct Kept {
    made: HashMap<Key, Arc<MathBox>>,
    order: VecDeque<Key>,
}

thread_local! {
    static KEPT_BOXES: RefCell<Kept> = RefCell::new(Kept::default());
}

/// The formula `source` set in `font` as `style` says, ready to draw.
///
/// Made once: the same source, font, size and color hand back the box
/// made before (the last few hundred are kept on each thread), so a view
/// rebuilt, or a document re-read as it streams in, parses and lays out
/// nothing again.
pub fn math_box(source: &str, font: &MathFont, style: MathStyle) -> Arc<MathBox> {
    let c = style.color;
    let key = Key {
        font: font.id(),
        size: style.size.to_bits(),
        display: style.display,
        color: [c.r.to_bits(), c.g.to_bits(), c.b.to_bits(), c.a.to_bits()],
        source: source.into(),
    };
    if let Some(made) = KEPT_BOXES.with(|k| k.borrow().made.get(&key).cloned()) {
        return made;
    }
    let formula = parse(source);
    let set = lay_out(&formula.nodes, font, style.size, style.display);
    let made = Arc::new(MathBox {
        width: set.width,
        ascent: set.ascent,
        descent: set.descent,
        drawing: set.drawing(font, style.color),
        speech: crate::speech::speak(&formula.nodes).into(),
        errors: formula.errors.into(),
    });
    KEPT_BOXES.with(|k| {
        let mut kept = k.borrow_mut();
        if kept.order.len() >= KEPT
            && let Some(old) = kept.order.pop_front()
        {
            kept.made.remove(&old);
        }
        kept.order.push_back(key.clone());
        kept.made.insert(key, Arc::clone(&made));
    });
    made
}
