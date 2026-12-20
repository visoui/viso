//! Plots: data drawn into a node's box — lines, areas, bars, dots, candles
//! and bubbles over gridlines, round figures (wedges, webs and radar faces)
//! and funnels, and a mark on what the pointer or the keyboard points at.
//!
//! A plot is a node's content ([`Content::Plot`]). Its layers hold their
//! points in the unit square — `x` from the start edge (`0`) to the end
//! (`1`), `y` from the bottom (`0`) to the top (`1`) — and paint maps them
//! into the node's box as it is laid out, so a resize repaints the plot
//! without rebuilding it, and strokes, dots and corners keep their size in
//! points. Read right to left the start edge is the right. A [`PlotView`]
//! shows part of the square: a pan or a zoom changes only it, what falls
//! outside is clipped and skipped, and a run sorted along `x` (a line, an
//! area, candles) is cut to the stretch in view by a binary search before
//! anything is drawn. A line of more points than its box has pixel columns
//! draws each column's first, lowest, highest and last point, the same line
//! to the eye at a fraction of the work, and candles too dense to tell
//! apart merge into one per few pixels; a smooth line runs a monotone cubic
//! through its points, never overshooting them. A point whose `y` is not a
//! number breaks the line or the area there.
//!
//! Round layers ([`PlotLayer::Wedges`], [`PlotLayer::Web`],
//! [`PlotLayer::Radar`]) are drawn about the box's middle, as wide as its
//! narrower side, their angles in turns clockwise from straight up
//! (mirrored right to left).

use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::sync::Arc;

use viso_render::{
    AnalyticRRect, Border, Corners, DashPattern, LayerClip, LineCap, LineJoin, Path, PathCmd,
    Point, Primitive, Quad, QuadBatch, Rect, Rgba, Stroke,
};

use crate::component::{BuildCx, Handle, LeafStyle, NodeStore};
use crate::content::Content;
use crate::dirty::DirtyClass;
use crate::layout::Sizing;
use crate::node::NodeId;
use crate::style::BoxStyle;

/// A bar of a [`PlotLayer::Bars`]: in the band from `x0` to `x1` across,
/// the `slot`th of `slots` side by side, from its base `y0` to its value
/// `y1`, in the unit square; `round` rounds its value end (the outermost
/// segment of a stack, or a bar alone).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlotBar {
    pub x0: f32,
    pub x1: f32,
    pub y0: f32,
    pub y1: f32,
    pub color: Rgba,
    pub round: bool,
    pub slot: u16,
    pub slots: u16,
}

/// A candle of a [`PlotLayer::Candles`]: its place across and its open,
/// high, low and close, in the unit square.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlotCandle {
    pub x: f32,
    pub open: f32,
    pub high: f32,
    pub low: f32,
    pub close: f32,
}

/// How a [`PlotLayer::Candles`] draws a candle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandleShape {
    /// A body from the open to the close over a wick from the low to the
    /// high.
    Body,
    /// A stroke from the low to the high, the open a tick to its start
    /// side and the close a tick to its end side.
    Ticks,
}

/// A bubble of a [`PlotLayer::Bubbles`]: its middle in the unit square and
/// its radius in points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlotBubble {
    pub at: Point,
    pub radius: f32,
}

/// A wedge of a [`PlotLayer::Wedges`]: from `start` to `end` (turns,
/// clockwise from straight up), between `inner` and `outer` (fractions of
/// the figure's radius).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlotWedge {
    pub start: f32,
    pub end: f32,
    pub inner: f32,
    pub outer: f32,
    pub color: Rgba,
}

/// A band of a [`PlotLayer::Funnel`]: as wide at its top and at its bottom
/// as these fractions of the box's width, centered.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlotBand {
    pub top: f32,
    pub bottom: f32,
    pub color: Rgba,
}

/// One layer of a [`Plot`], painted over those before it.
#[derive(Debug, Clone, PartialEq)]
pub enum PlotLayer {
    /// A line through `points`, in order of `x`.
    Line {
        points: Arc<[Point]>,
        color: Rgba,
        width: f32,
        smooth: bool,
    },
    /// The region between `top` and `bottom` (same length, same `x`s), or
    /// down to `base` with no `bottom`, filled `fill`; `line` strokes `top`.
    Area {
        top: Arc<[Point]>,
        bottom: Option<Arc<[Point]>>,
        base: f32,
        fill: Rgba,
        line: Option<(Rgba, f32)>,
        smooth: bool,
    },
    /// Bars grown from `base`, their value ends rounded by `radius`, each no
    /// wider than `max_width`, those of a band side by side `gap` apart and
    /// centered in it, a segment of a stack `gap` above the one under it.
    Bars {
        bars: Arc<[PlotBar]>,
        base: f32,
        radius: f32,
        max_width: f32,
        gap: f32,
    },
    /// A dot of `radius` at each point, ringed `ring` (the background, so
    /// dots stay apart where they overlap), if given.
    Dots {
        points: Arc<[Point]>,
        radius: f32,
        color: Rgba,
        ring: Option<Rgba>,
    },
    /// Candles in order of `x`, each `slot` of the unit square wide at most
    /// (seven tenths of it drawn, no wider than `max_width` points), `up`
    /// where it closed at or over its open and `down` where under.
    Candles {
        candles: Arc<[PlotCandle]>,
        slot: f32,
        max_width: f32,
        up: Rgba,
        down: Rgba,
        shape: CandleShape,
    },
    /// Bubbles filled `fill` and edged `line`, drawn in order.
    Bubbles {
        bubbles: Arc<[PlotBubble]>,
        fill: Rgba,
        line: Rgba,
    },
    /// A straight stroke from `from` to `to`, dashed `dash` on and off if
    /// given: a trend through a series, say.
    Segment {
        from: Point,
        to: Point,
        color: Rgba,
        width: f32,
        dash: Option<f32>,
    },
    /// A round figure of wedges, `inset` points in from the box's narrower
    /// side, neighbours `gap` points apart; the marked one stands `pull`
    /// points out from the middle, or with no pull the others are drawn
    /// fainter.
    Wedges {
        wedges: Arc<[PlotWedge]>,
        inset: f32,
        gap: f32,
        pull: f32,
    },
    /// The web a radar is read against: `rings` polygons and `spokes`
    /// spokes, the first straight up, hairlines of `color`; the marked spoke
    /// is drawn in the mark's color.
    Web {
        spokes: u16,
        rings: u16,
        color: Rgba,
        inset: f32,
    },
    /// A radar's face: a point on each spoke `values` out (fractions of the
    /// radius), filled `fill`, edged `color` `width` wide, a dot on each;
    /// the marked spoke's dot is drawn as the mark's.
    Radar {
        values: Arc<[f32]>,
        color: Rgba,
        fill: Rgba,
        width: f32,
        inset: f32,
    },
    /// A funnel: bands stacked top to bottom over the box's height, `gap`
    /// points apart; with a band marked, the others are drawn fainter.
    Funnel { bands: Arc<[PlotBand]>, gap: f32 },
}

/// The gridlines under a plot's layers: across at each of `rows` (`y`s),
/// up at each of `columns` (`x`s), and a stronger line at `axis` (a `y`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlotGrid {
    pub rows: Arc<[f32]>,
    pub columns: Arc<[f32]>,
    pub color: Rgba,
    pub axis: Option<(f32, Rgba)>,
}

/// A dashed rule across a plot at `y`, over its layers: a guide to a level
/// such as the lowest or the highest value in view. `dash` points on, as
/// many off.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlotGuide {
    pub y: f32,
    pub color: Rgba,
    pub dash: f32,
}

/// What a plot marks over its layers: a band behind them (`x0..x1`), a line
/// up at an `x`, dots ringed `ring` (the background, to lift them off the
/// lines), and a `part` of the layers that draw parts — a wedge, a funnel's
/// band, a radar's spoke.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PlotMark {
    pub band: Option<(f32, f32)>,
    pub line: Option<f32>,
    pub color: Rgba,
    pub dots: Vec<(Point, Rgba)>,
    pub radius: f32,
    pub ring: Rgba,
    pub part: Option<usize>,
}

/// The part of a plot's unit square its box shows: `x0..x1` across and
/// `y0..y1` up. The whole square by default; a smaller one zooms in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlotView {
    pub x0: f32,
    pub x1: f32,
    pub y0: f32,
    pub y1: f32,
}

impl PlotView {
    /// The whole unit square.
    pub const FULL: PlotView = PlotView {
        x0: 0.0,
        x1: 1.0,
        y0: 0.0,
        y1: 1.0,
    };

    /// Whether it shows the whole square and nothing past it.
    pub fn is_full(&self) -> bool {
        *self == PlotView::FULL
    }

    /// Where `x` of the unit square falls across the box: `0` at its start
    /// edge, `1` at its end.
    pub fn across(&self, x: f32) -> f32 {
        let w = self.x1 - self.x0;
        if w > 0.0 { (x - self.x0) / w } else { 0.5 }
    }

    /// Where `y` of the unit square falls up the box: `0` at its bottom,
    /// `1` at its top.
    pub fn up(&self, y: f32) -> f32 {
        let h = self.y1 - self.y0;
        if h > 0.0 { (y - self.y0) / h } else { 0.5 }
    }

    /// The `x` of the unit square at fraction `u` across the box.
    pub fn x_at(&self, u: f32) -> f32 {
        self.x0 + u * (self.x1 - self.x0)
    }

    /// The `y` of the unit square at fraction `u` up the box.
    pub fn y_at(&self, u: f32) -> f32 {
        self.y0 + u * (self.y1 - self.y0)
    }
}

impl Default for PlotView {
    fn default() -> Self {
        PlotView::FULL
    }
}

/// What a plot node draws.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Plot {
    pub grid: PlotGrid,
    pub layers: Arc<[PlotLayer]>,
    pub mark: Option<PlotMark>,
    /// The part of the unit square in view.
    pub view: PlotView,
    /// Dashed guides over the layers.
    pub guides: Arc<[PlotGuide]>,
}

/// How wide the ring round a dot is.
const RING: f32 = 2.0;

/// How much fainter the unmarked parts of a funnel or of wedges that do
/// not pull are while one is marked.
const FADED: f32 = 0.45;

/// Maps the unit square, through the view, into a box.
#[derive(Debug, Clone, Copy)]
struct Frame {
    world: Rect,
    rtl: bool,
    view: PlotView,
}

impl Frame {
    fn x(&self, x: f32) -> f32 {
        let u = self.view.across(x);
        let u = if self.rtl { 1.0 - u } else { u };
        self.world.x + u * self.world.w
    }

    fn y(&self, y: f32) -> f32 {
        self.world.y + (1.0 - self.view.up(y)) * self.world.h
    }

    fn at(&self, p: Point) -> Point {
        Point::new(self.x(p.x), self.y(p.y))
    }

    /// How many points a unit of `x` spans.
    fn x_scale(&self) -> f32 {
        let w = self.view.x1 - self.view.x0;
        if w > 0.0 { self.world.w / w } else { 0.0 }
    }

    /// The span of `xs` the box shows, a hair past each side.
    fn x_window(&self) -> (f32, f32) {
        let pad = (self.view.x1 - self.view.x0) * 1e-4;
        (self.view.x0 - pad, self.view.x1 + pad)
    }
}

/// The middle of a round figure and its radius, in points.
#[derive(Debug, Clone, Copy)]
struct Polar {
    c: Point,
    r: f32,
    rtl: bool,
}

impl Polar {
    fn new(world: Rect, rtl: bool, inset: f32) -> Polar {
        Polar {
            c: Point::new(world.x + world.w * 0.5, world.y + world.h * 0.5),
            r: (world.w.min(world.h) * 0.5 - inset).max(0.0),
            rtl,
        }
    }

    /// The screen angle (radians from the right, down positive) `turn`
    /// clockwise from straight up is at.
    fn angle(&self, turn: f32) -> f32 {
        if self.rtl {
            PI + FRAC_PI_2 - turn * TAU
        } else {
            turn * TAU - FRAC_PI_2
        }
    }

    /// The point `turn` round and `f` of the radius out.
    fn at(&self, turn: f32, f: f32) -> Point {
        let a = self.angle(turn);
        let d = f * self.r;
        Point::new(self.c.x + d * a.cos(), self.c.y + d * a.sin())
    }
}

impl Plot {
    /// Draw the plot into `world`, its start edge the right one if `rtl`.
    pub(crate) fn paint(&self, world: Rect, rtl: bool, out: &mut Vec<Primitive>) {
        if world.w <= 0.0 || world.h <= 0.0 {
            return;
        }
        let frame = Frame {
            world,
            rtl,
            view: self.view,
        };
        self.paint_grid(frame, out);
        let clip = !self.view.is_full();
        if clip {
            out.push(Primitive::Layer(LayerClip {
                clip: world,
                opacity: 1.0,
                blur_sigma: 0.0,
                backdrop_sigma: 0.0,
            }));
        }
        if let Some(PlotMark {
            band: Some((x0, x1)),
            color,
            ..
        }) = &self.mark
        {
            let (a, b) = (frame.x(*x0), frame.x(*x1));
            out.push(quad(
                Rect {
                    x: a.min(b),
                    y: world.y,
                    w: (a - b).abs(),
                    h: world.h,
                },
                *color,
                0.0,
            ));
        }
        paint_layers(&self.layers, frame, self.mark.as_ref(), out);
        for guide in self.guides.iter() {
            let y = (frame.y(guide.y) - 0.5).round() + 0.5;
            if y < world.y || y > world.y + world.h {
                continue;
            }
            let dash = guide.dash.max(1.0);
            out.push(Primitive::Path(Box::new(Path {
                cmds: vec![
                    PathCmd::MoveTo(Point::new(world.x, y)),
                    PathCmd::LineTo(Point::new(world.x + world.w, y)),
                ],
                fill: None,
                stroke: Some(Stroke {
                    dash: Some(DashPattern::new(&[dash, dash], 0.0)),
                    ..Stroke::new(1.0, guide.color)
                }),
                shadow: None,
                paint: Default::default(),
            })));
        }
        if let Some(mark) = &self.mark {
            if let Some(x) = mark.line {
                let x = (frame.x(x) - 0.5).round();
                out.push(quad(
                    Rect {
                        x,
                        y: world.y,
                        w: 1.0,
                        h: world.h,
                    },
                    mark.color,
                    0.0,
                ));
            }
            for &(p, color) in &mark.dots {
                if p.y.is_finite() {
                    out.push(dot(frame.at(p), mark.radius, color, Some(mark.ring)));
                }
            }
        }
        if clip {
            out.push(Primitive::LayerEnd);
        }
    }

    fn paint_grid(&self, frame: Frame, out: &mut Vec<Primitive>) {
        let grid = &self.grid;
        let w = frame.world;
        let inside = |r: Rect| r.y >= w.y - 1.0 && r.y <= w.y + w.h + 0.5;
        if grid.color.a > 0.0 {
            for &y in grid.rows.iter() {
                let r = hline(frame, y);
                if inside(r) {
                    out.push(quad(r, grid.color, 0.0));
                }
            }
            for &x in grid.columns.iter() {
                let x = (frame.x(x) - 0.5).round();
                if x < w.x - 1.0 || x > w.x + w.w + 0.5 {
                    continue;
                }
                out.push(quad(
                    Rect {
                        x,
                        y: w.y,
                        w: 1.0,
                        h: w.h,
                    },
                    grid.color,
                    0.0,
                ));
            }
        }
        if let Some((y, color)) = grid.axis {
            let r = hline(frame, y);
            if inside(r) {
                out.push(quad(r, color, 0.0));
            }
        }
    }
}

/// A hairline across the box at `y`, filling the pixel row it falls in.
fn hline(frame: Frame, y: f32) -> Rect {
    Rect {
        x: frame.world.x,
        y: (frame.y(y) - 0.5).round(),
        w: frame.world.w,
        h: 1.0,
    }
}

fn quad(rect: Rect, color: Rgba, radius: f32) -> Primitive {
    Primitive::Quad(plain(rect, color, radius))
}

fn plain(rect: Rect, color: Rgba, radius: f32) -> Quad {
    Quad {
        rect,
        color,
        radius,
        border: Border {
            width: 0.0,
            color: Rgba::TRANSPARENT,
        },
    }
}

fn line_stroke(color: Rgba, width: f32) -> Stroke {
    Stroke {
        cap: LineCap::Round,
        join: LineJoin::Round,
        ..Stroke::new(width, color)
    }
}

fn stroked(cmds: Vec<PathCmd>, stroke: Stroke) -> Primitive {
    Primitive::Path(Box::new(Path {
        cmds,
        fill: None,
        stroke: Some(stroke),
        shadow: None,
        paint: Default::default(),
    }))
}

fn filled(cmds: Vec<PathCmd>, fill: Rgba) -> Primitive {
    Primitive::Path(Box::new(Path {
        cmds,
        fill: Some(fill),
        stroke: None,
        shadow: None,
        paint: Default::default(),
    }))
}

/// The indices `lo..hi` of `points` (in order of `x`) the frame shows, with
/// the one past each side, so a line runs on to the edge.
fn in_view<T>(points: &[T], x: impl Fn(&T) -> f32, frame: Frame) -> (usize, usize) {
    if frame.view.x0 <= 0.0 && frame.view.x1 >= 1.0 {
        return (0, points.len());
    }
    let (x0, x1) = frame.x_window();
    let lo = points.partition_point(|p| x(p) < x0);
    let hi = points.partition_point(|p| x(p) <= x1);
    (lo.saturating_sub(1), (hi + 1).min(points.len()))
}

fn faded(color: Rgba, by: f32) -> Rgba {
    Rgba {
        a: color.a * by,
        ..color
    }
}

/// The layers last painted unmarked, by their data and the frame they were
/// painted in: a mark that moves over a plot repaints its layers from here,
/// without walking their points again.
struct PaintedLayers {
    /// Holds the layers' allocation, so no other data takes its address.
    layers: std::sync::Weak<[PlotLayer]>,
    world: Rect,
    rtl: bool,
    view: PlotView,
    out: Vec<Primitive>,
}

thread_local! {
    static PAINTED: core::cell::RefCell<Vec<PaintedLayers>> =
        const { core::cell::RefCell::new(Vec::new()) };
}

/// How many plots' layers are kept painted.
const PAINTED_KEPT: usize = 8;

/// Paints `layers` in `frame`. Layers no mark singles a part of out are
/// painted once per frame and data, and copied after.
fn paint_layers(
    layers: &Arc<[PlotLayer]>,
    frame: Frame,
    mark: Option<&PlotMark>,
    out: &mut Vec<Primitive>,
) {
    if mark.is_some_and(|m| m.part.is_some()) || layers.is_empty() {
        for layer in layers.iter() {
            paint_layer(layer, frame, mark, out);
        }
        return;
    }
    let same = |p: &PaintedLayers| {
        p.layers.strong_count() > 0
            && core::ptr::addr_eq(p.layers.as_ptr(), Arc::as_ptr(layers))
            && p.world == frame.world
            && p.rtl == frame.rtl
            && p.view == frame.view
    };
    let found = PAINTED.with_borrow_mut(|painted| {
        painted.retain(|p| p.layers.strong_count() > 0);
        let at = painted.iter().position(same)?;
        out.extend_from_slice(&painted[at].out);
        // The most lately painted last.
        let hit = painted.remove(at);
        painted.push(hit);
        Some(())
    });
    if found.is_some() {
        return;
    }
    let start = out.len();
    for layer in layers.iter() {
        paint_layer(layer, frame, None, out);
    }
    let painted = PaintedLayers {
        layers: Arc::downgrade(layers),
        world: frame.world,
        rtl: frame.rtl,
        view: frame.view,
        out: out[start..].to_vec(),
    };
    PAINTED.with_borrow_mut(|kept| {
        if kept.len() >= PAINTED_KEPT {
            kept.remove(0);
        }
        kept.push(painted);
    });
}

fn paint_layer(layer: &PlotLayer, frame: Frame, mark: Option<&PlotMark>, out: &mut Vec<Primitive>) {
    let part = mark.and_then(|m| m.part);
    match layer {
        PlotLayer::Line {
            points,
            color,
            width,
            smooth,
        } => {
            let (lo, hi) = in_view(points, |p| p.x, frame);
            let mut cmds = Vec::new();
            for run in runs(&points[lo..hi]) {
                let run = shown(run, frame);
                trace(&run, *smooth, true, &mut cmds);
            }
            if !cmds.is_empty() {
                out.push(stroked(cmds, line_stroke(*color, *width)));
            }
        }
        PlotLayer::Area {
            top,
            bottom,
            base,
            fill,
            line,
            smooth,
        } => {
            let (lo, hi) = in_view(top, |p| p.x, frame);
            let top = &top[lo..hi];
            let bottom = bottom
                .as_ref()
                .map(|b| &b[lo.min(b.len())..hi.min(b.len())]);
            let mut cmds = Vec::new();
            let mut edge = Vec::new();
            let mut start = 0;
            for run in runs(top) {
                // Where this run sits in `top`, for the matching `bottom`.
                let from = start
                    + top[start..]
                        .iter()
                        .position(|p| p.y.is_finite() && p.x.is_finite())
                        .unwrap_or(0);
                start = from + run.len();
                let upper = shown(run, frame);
                trace(&upper, *smooth, true, &mut cmds);
                let lower: Vec<Point> = match bottom {
                    Some(bottom) => {
                        let low =
                            &bottom[from.min(bottom.len())..(from + run.len()).min(bottom.len())];
                        let mut low = shown(low, frame);
                        low.reverse();
                        low
                    }
                    None => {
                        let y = frame.y(*base);
                        let (first, last) = (upper[0], upper[upper.len() - 1]);
                        vec![Point::new(last.x, y), Point::new(first.x, y)]
                    }
                };
                trace(&lower, *smooth && bottom.is_some(), false, &mut cmds);
                cmds.push(PathCmd::Close);
                if line.is_some() {
                    trace(&upper, *smooth, true, &mut edge);
                }
            }
            if !cmds.is_empty() {
                out.push(filled(cmds, *fill));
            }
            if let Some((color, width)) = *line
                && !edge.is_empty()
            {
                out.push(stroked(edge, line_stroke(color, width)));
            }
        }
        PlotLayer::Bars {
            bars,
            base,
            radius,
            max_width,
            gap,
        } => {
            let base_y = frame.y(*base);
            let (x0, x1) = frame.x_window();
            for bar in bars.iter() {
                if bar.x0.max(bar.x1) < x0 || bar.x0.min(bar.x1) > x1 {
                    continue;
                }
                paint_bar(bar, frame, base_y, *radius, *max_width, *gap, out);
            }
        }
        PlotLayer::Dots {
            points,
            radius,
            color,
            ring,
        } => {
            let w = frame.world;
            let reach = radius + RING;
            for &p in points.iter() {
                if !p.y.is_finite() || !p.x.is_finite() {
                    continue;
                }
                let at = frame.at(p);
                if at.x < w.x - reach
                    || at.x > w.x + w.w + reach
                    || at.y < w.y - reach
                    || at.y > w.y + w.h + reach
                {
                    continue;
                }
                out.push(dot(at, *radius, *color, *ring));
            }
        }
        PlotLayer::Candles {
            candles,
            slot,
            max_width,
            up,
            down,
            shape,
        } => paint_candles(candles, frame, *slot, *max_width, *up, *down, *shape, out),
        PlotLayer::Bubbles {
            bubbles,
            fill,
            line,
        } => {
            let w = frame.world;
            for b in bubbles.iter() {
                let (p, r) = (b.at, b.radius.max(0.5));
                if !p.y.is_finite() || !p.x.is_finite() {
                    continue;
                }
                let at = frame.at(p);
                if at.x < w.x - r || at.x > w.x + w.w + r || at.y < w.y - r || at.y > w.y + w.h + r
                {
                    continue;
                }
                out.push(Primitive::Quad(Quad {
                    rect: Rect {
                        x: at.x - r,
                        y: at.y - r,
                        w: 2.0 * r,
                        h: 2.0 * r,
                    },
                    color: *fill,
                    radius: r,
                    border: Border {
                        width: 1.5f32.min(r),
                        color: *line,
                    },
                }));
            }
        }
        PlotLayer::Segment {
            from,
            to,
            color,
            width,
            dash,
        } => {
            if !(from.x.is_finite() && from.y.is_finite() && to.x.is_finite() && to.y.is_finite()) {
                return;
            }
            let stroke = match dash {
                Some(d) => Stroke {
                    dash: Some(DashPattern::new(&[*d, *d], 0.0)),
                    ..Stroke::new(*width, *color)
                },
                None => line_stroke(*color, *width),
            };
            out.push(stroked(
                vec![
                    PathCmd::MoveTo(frame.at(*from)),
                    PathCmd::LineTo(frame.at(*to)),
                ],
                stroke,
            ));
        }
        PlotLayer::Wedges {
            wedges,
            inset,
            gap,
            pull,
        } => {
            let polar = Polar::new(frame.world, frame.rtl, inset + pull);
            for (i, w) in wedges.iter().enumerate() {
                let mut at = polar;
                if part == Some(i) && *pull > 0.0 {
                    // The marked wedge stands out along its middle.
                    let a = polar.angle((w.start + w.end) * 0.5);
                    at.c = Point::new(at.c.x + pull * a.cos(), at.c.y + pull * a.sin());
                }
                let color = match part {
                    Some(p) if p != i && *pull <= 0.0 => faded(w.color, FADED),
                    _ => w.color,
                };
                let mut cmds = Vec::new();
                wedge(&mut cmds, at, w, *gap);
                if !cmds.is_empty() {
                    out.push(filled(cmds, color));
                }
            }
        }
        PlotLayer::Web {
            spokes,
            rings,
            color,
            inset,
        } => {
            let n = usize::from(*spokes);
            if n < 3 {
                return;
            }
            let polar = Polar::new(frame.world, frame.rtl, *inset);
            let turn = |k: usize| k as f32 / n as f32;
            let mut cmds = Vec::new();
            let rings = (*rings).max(1);
            for ring in 1..=rings {
                let f = f32::from(ring) / f32::from(rings);
                cmds.push(PathCmd::MoveTo(polar.at(0.0, f)));
                for k in 1..n {
                    cmds.push(PathCmd::LineTo(polar.at(turn(k), f)));
                }
                cmds.push(PathCmd::Close);
            }
            for k in 0..n {
                if part == Some(k) {
                    continue;
                }
                cmds.push(PathCmd::MoveTo(polar.c));
                cmds.push(PathCmd::LineTo(polar.at(turn(k), 1.0)));
            }
            out.push(stroked(cmds, Stroke::new(1.0, *color)));
            if let (Some(k), Some(mark)) = (part, mark)
                && k < n
            {
                out.push(stroked(
                    vec![
                        PathCmd::MoveTo(polar.c),
                        PathCmd::LineTo(polar.at(turn(k), 1.0)),
                    ],
                    Stroke::new(1.5, mark.color),
                ));
            }
        }
        PlotLayer::Radar {
            values,
            color,
            fill,
            width,
            inset,
        } => {
            let n = values.len();
            if n < 3 {
                return;
            }
            let polar = Polar::new(frame.world, frame.rtl, *inset);
            let at = |k: usize| {
                let v = values[k];
                let v = if v.is_finite() {
                    v.clamp(0.0, 1.0)
                } else {
                    0.0
                };
                polar.at(k as f32 / n as f32, v)
            };
            let mut face = Vec::with_capacity(n + 2);
            face.push(PathCmd::MoveTo(at(0)));
            face.extend((1..n).map(|k| PathCmd::LineTo(at(k))));
            face.push(PathCmd::Close);
            out.push(filled(face.clone(), *fill));
            out.push(stroked(face, line_stroke(*color, *width)));
            for k in 0..n {
                match (part, mark) {
                    (Some(p), Some(mark)) if p == k => {
                        out.push(dot(at(k), mark.radius, *color, Some(mark.ring)));
                    }
                    _ => out.push(dot(at(k), width + 1.0, *color, None)),
                }
            }
        }
        PlotLayer::Funnel { bands, gap } => {
            let n = bands.len();
            if n == 0 {
                return;
            }
            let w = frame.world;
            let gap = gap.max(0.0).min(w.h / (2.0 * n as f32));
            let band_h = ((w.h - gap * (n - 1) as f32) / n as f32).max(0.0);
            let mid = w.x + w.w * 0.5;
            for (k, band) in bands.iter().enumerate() {
                let top = w.y + k as f32 * (band_h + gap);
                let (a, b) = (band.top * w.w * 0.5, band.bottom * w.w * 0.5);
                if a <= 0.0 && b <= 0.0 {
                    continue;
                }
                let color = match part {
                    Some(p) if p != k => faded(band.color, FADED),
                    _ => band.color,
                };
                out.push(filled(
                    vec![
                        PathCmd::MoveTo(Point::new(mid - a, top)),
                        PathCmd::LineTo(Point::new(mid + a, top)),
                        PathCmd::LineTo(Point::new(mid + b, top + band_h)),
                        PathCmd::LineTo(Point::new(mid - b, top + band_h)),
                        PathCmd::Close,
                    ],
                    color,
                ));
            }
        }
    }
}

fn paint_bar(
    bar: &PlotBar,
    frame: Frame,
    base_y: f32,
    radius: f32,
    max_width: f32,
    gap: f32,
    out: &mut Vec<Primitive>,
) {
    let (x0, x1) = (frame.x(bar.x0), frame.x(bar.x1));
    let (y0, y1) = (frame.y(bar.y0), frame.y(bar.y1));
    // The band's bars side by side, no wider than the most a bar is,
    // centered in it; read right to left the first is the right one.
    let (left, right) = (x0.min(x1), x0.max(x1));
    let slots = f32::from(bar.slots.max(1));
    let w = ((right - left - gap * (slots - 1.0)) / slots)
        .min(max_width)
        .max(0.0);
    let group = w * slots + gap * (slots - 1.0);
    let slot = if frame.rtl {
        slots - 1.0 - f32::from(bar.slot)
    } else {
        f32::from(bar.slot)
    };
    let x = (left + right - group) * 0.5 + slot * (w + gap);
    // A segment off the base leaves a gap under it.
    let up = y1 <= y0;
    let off_base = (y0 - base_y).abs() > 0.5;
    let inset = if off_base { gap } else { 0.0 };
    let (top, bottom) = if up {
        (y1, y0 - inset)
    } else {
        (y0 + inset, y1)
    };
    let rect = Rect {
        x,
        y: top,
        w,
        h: bottom - top,
    };
    if rect.w <= 0.0 || rect.h <= 0.0 {
        return;
    }
    let r = if bar.round {
        radius.min(rect.w * 0.5).min(rect.h)
    } else {
        0.0
    };
    // The value end is rounded: the top of a bar rising.
    let radius = if up {
        Corners {
            left_top: r,
            right_top: r,
            right_bottom: 0.0,
            left_bottom: 0.0,
            ..Corners::SHARP
        }
    } else {
        Corners {
            left_top: 0.0,
            right_top: 0.0,
            right_bottom: r,
            left_bottom: r,
            ..Corners::SHARP
        }
    };
    out.push(Primitive::AnalyticRRect(AnalyticRRect {
        rect,
        color: bar.color,
        radius,
        border: Border {
            width: 0.0,
            color: Rgba::TRANSPARENT,
        },
    }));
}

/// How few points a candle may be wide before neighbours merge.
const CANDLE_MIN: f32 = 3.0;

/// Candles in view, as one batch of quads: each drawn as itself while it is
/// at least [`CANDLE_MIN`] points wide, else each run of neighbours that
/// width spans merged into one (its first open, its last close, the highest
/// high and the lowest low).
#[allow(clippy::too_many_arguments)]
fn paint_candles(
    candles: &[PlotCandle],
    frame: Frame,
    slot: f32,
    max_width: f32,
    up: Rgba,
    down: Rgba,
    shape: CandleShape,
    out: &mut Vec<Primitive>,
) {
    let (lo, hi) = in_view(candles, |c| c.x, frame);
    let shown = &candles[lo..hi];
    if shown.is_empty() {
        return;
    }
    let slot_pt = (slot * frame.x_scale()).max(0.0);
    let every = if slot_pt >= CANDLE_MIN || slot_pt <= 0.0 {
        1
    } else {
        (CANDLE_MIN / slot_pt).ceil() as usize
    };
    let width = ((slot_pt * every as f32) * 0.7).min(max_width).max(1.0);
    let mut quads = Vec::with_capacity(2 * shown.len().div_ceil(every));
    for group in shown.chunks(every) {
        let first = group[0];
        let last = group[group.len() - 1];
        let (mut high, mut low) = (f32::NEG_INFINITY, f32::INFINITY);
        for c in group {
            high = high.max(c.high);
            low = low.min(c.low);
        }
        let (open, close) = (first.open, last.close);
        if !(open.is_finite() && close.is_finite() && high.is_finite() && low.is_finite()) {
            continue;
        }
        let x = frame.x((first.x + last.x) * 0.5);
        let color = if close >= open { up } else { down };
        let (y_high, y_low) = (frame.y(high), frame.y(low));
        let (y_open, y_close) = (frame.y(open), frame.y(close));
        let stem = if width >= 9.0 { 1.5 } else { 1.0 };
        let wick = Rect {
            x: (x - stem * 0.5).round(),
            y: y_high.min(y_low),
            w: stem,
            h: (y_low - y_high).abs().max(1.0),
        };
        quads.push(plain(wick, color, 0.0));
        match shape {
            CandleShape::Body => {
                let top = y_open.min(y_close);
                quads.push(plain(
                    Rect {
                        x: x - width * 0.5,
                        y: top,
                        w: width,
                        h: (y_open - y_close).abs().max(1.0),
                    },
                    color,
                    0.0,
                ));
            }
            CandleShape::Ticks => {
                let arm = (width * 0.5).max(1.0);
                // The open on the start side, the close on the end side.
                let (open_x, close_x) = if frame.rtl {
                    (x, x - arm)
                } else {
                    (x - arm, x)
                };
                quads.push(plain(
                    Rect {
                        x: open_x,
                        y: (y_open - stem * 0.5).round(),
                        w: arm,
                        h: stem,
                    },
                    color,
                    0.0,
                ));
                quads.push(plain(
                    Rect {
                        x: close_x,
                        y: (y_close - stem * 0.5).round(),
                        w: arm,
                        h: stem,
                    },
                    color,
                    0.0,
                ));
            }
        }
    }
    if !quads.is_empty() {
        out.push(Primitive::Quads(QuadBatch::new(quads)));
    }
}

/// Append the arc of radius `r` about `c` from screen angle `a0` to `a1`
/// (either way round) to `cmds` as cubics of a quarter turn at most,
/// starting it with a move if `start`, else a line.
fn arc(cmds: &mut Vec<PathCmd>, c: Point, r: f32, a0: f32, a1: f32, start: bool) {
    let on = |a: f32| Point::new(c.x + r * a.cos(), c.y + r * a.sin());
    let first = on(a0);
    cmds.push(if start {
        PathCmd::MoveTo(first)
    } else {
        PathCmd::LineTo(first)
    });
    let span = a1 - a0;
    let pieces = (span.abs() / FRAC_PI_2).ceil().max(1.0) as usize;
    let step = span / pieces as f32;
    let k = 4.0 / 3.0 * (step / 4.0).tan() * r;
    for i in 0..pieces {
        let (s, e) = (a0 + step * i as f32, a0 + step * (i + 1) as f32);
        let (p0, p1) = (on(s), on(e));
        cmds.push(PathCmd::CubicTo(
            Point::new(p0.x - k * s.sin(), p0.y + k * s.cos()),
            Point::new(p1.x + k * e.sin(), p1.y - k * e.cos()),
            p1,
        ));
    }
}

/// Append wedge `w` about `polar` to `cmds`, its sides drawn in by half of
/// `gap` points each, so neighbours stand a strip `gap` wide apart. A wedge
/// round the whole figure is a disc, or a ring.
fn wedge(cmds: &mut Vec<PathCmd>, polar: Polar, w: &PlotWedge, gap: f32) {
    let span = w.end - w.start;
    let (outer, inner) = (w.outer.max(0.0) * polar.r, w.inner.max(0.0) * polar.r);
    if span.is_nan() || span <= 0.0 || outer <= inner || outer <= 0.0 {
        return;
    }
    if span >= 1.0 - 1e-4 {
        let a = polar.angle(w.start);
        arc(cmds, polar.c, outer, a, a + TAU, true);
        cmds.push(PathCmd::Close);
        if inner > 0.0 {
            arc(cmds, polar.c, inner, a + TAU, a, true);
            cmds.push(PathCmd::Close);
        }
        return;
    }
    let half = gap.max(0.0) * 0.5;
    let room = span * TAU * 0.25;
    // The turn a strip `half` wide takes at radius `r`, no more than a
    // quarter of the wedge, so a sliver keeps something of itself.
    let trim = |r: f32| -> f32 {
        if r <= 0.0 {
            0.0
        } else {
            (half / r).min(room) / TAU
        }
    };
    let to = |turn: f32| polar.angle(turn);
    let t = trim(outer);
    arc(cmds, polar.c, outer, to(w.start + t), to(w.end - t), true);
    if inner > 0.0 {
        let t = trim(inner);
        arc(cmds, polar.c, inner, to(w.end - t), to(w.start + t), false);
    } else {
        // The point of a pie's wedge, moved out along its middle so its
        // sides keep the strip between them.
        let half_span = (span * PI).min(FRAC_PI_2);
        let d = if half > 0.0 {
            (half / half_span.sin()).min(outer * 0.3)
        } else {
            0.0
        };
        let a = to((w.start + w.end) * 0.5);
        cmds.push(PathCmd::LineTo(Point::new(
            polar.c.x + d * a.cos(),
            polar.c.y + d * a.sin(),
        )));
    }
    cmds.push(PathCmd::Close);
}

/// A dot of `r` at `c`, ringed 2 points of `ring` outside it.
fn dot(c: Point, r: f32, color: Rgba, ring: Option<Rgba>) -> Primitive {
    let (outer, border) = match ring {
        Some(ring) => (
            r + RING,
            Border {
                width: RING,
                color: ring,
            },
        ),
        None => (
            r,
            Border {
                width: 0.0,
                color: Rgba::TRANSPARENT,
            },
        ),
    };
    Primitive::Quad(Quad {
        rect: Rect {
            x: c.x - outer,
            y: c.y - outer,
            w: 2.0 * outer,
            h: 2.0 * outer,
        },
        color,
        radius: outer,
        border,
    })
}

/// The stretches of `points` whose `y`s are numbers.
fn runs(points: &[Point]) -> impl Iterator<Item = &[Point]> {
    points
        .split(|p| !p.y.is_finite() || !p.x.is_finite())
        .filter(|run| !run.is_empty())
}

/// `run` mapped into the box, each pixel column of a run denser than the
/// box keeping its first, lowest, highest and last point.
fn shown(run: &[Point], frame: Frame) -> Vec<Point> {
    let columns = frame.world.w.ceil().max(1.0) as usize;
    if run.len() <= 4 * columns {
        return run.iter().map(|&p| frame.at(p)).collect();
    }
    let mut out = Vec::with_capacity(4 * columns + 4);
    let mut k = 0;
    while k < run.len() {
        let column = (frame.view.across(run[k].x) * columns as f32).floor();
        let (mut low, mut high) = (k, k);
        let mut end = k + 1;
        while end < run.len() && (frame.view.across(run[end].x) * columns as f32).floor() == column
        {
            if run[end].y < run[low].y {
                low = end;
            }
            if run[end].y > run[high].y {
                high = end;
            }
            end += 1;
        }
        let last = end - 1;
        let (a, b) = if low < high { (low, high) } else { (high, low) };
        for i in [k, a, b, last] {
            if out.last() != Some(&frame.at(run[i])) {
                out.push(frame.at(run[i]));
            }
        }
        k = end;
    }
    out
}

/// Append the line through `pts` to `cmds`: a new subpath if `start`, else
/// on from where the last left off; through a monotone cubic if `smooth`
/// and the points run one way across.
fn trace(pts: &[Point], smooth: bool, start: bool, cmds: &mut Vec<PathCmd>) {
    let Some(&first) = pts.first() else {
        return;
    };
    cmds.push(if start {
        PathCmd::MoveTo(first)
    } else {
        PathCmd::LineTo(first)
    });
    if pts.len() == 1 {
        // A lone point still shows: a stroke's round caps draw a dot.
        if start {
            cmds.push(PathCmd::LineTo(first));
        }
        return;
    }
    let one_way =
        pts.windows(2).all(|w| w[1].x > w[0].x) || pts.windows(2).all(|w| w[1].x < w[0].x);
    if !smooth || !one_way || pts.len() < 3 {
        cmds.extend(pts[1..].iter().map(|&p| PathCmd::LineTo(p)));
        return;
    }
    let slopes = monotone_slopes(pts);
    for k in 0..pts.len() - 1 {
        let (p0, p1) = (pts[k], pts[k + 1]);
        let third = (p1.x - p0.x) / 3.0;
        cmds.push(PathCmd::CubicTo(
            Point::new(p0.x + third, p0.y + third * slopes[k]),
            Point::new(p1.x - third, p1.y - third * slopes[k + 1]),
            p1,
        ));
    }
}

/// The tangent slope at each point of a monotone cubic through `pts`
/// (`x`s strictly one way): flat at a peak or a trough, so the curve never
/// overshoots a point.
fn monotone_slopes(pts: &[Point]) -> Vec<f32> {
    let n = pts.len();
    let secant = |k: usize| (pts[k + 1].y - pts[k].y) / (pts[k + 1].x - pts[k].x);
    let mut m = vec![0.0; n];
    for k in 1..n - 1 {
        let (h0, h1) = (pts[k].x - pts[k - 1].x, pts[k + 1].x - pts[k].x);
        let (s0, s1) = (secant(k - 1), secant(k));
        let p = (s0 * h1 + s1 * h0) / (h0 + h1);
        m[k] = (s0.signum() + s1.signum()) * s0.abs().min(s1.abs()).min(0.5 * p.abs());
    }
    // The ends lean as the secant there does, against the next tangent.
    let end = |s: f32, t: f32| (3.0 * s - t) / 2.0;
    m[0] = end(secant(0), m[1]);
    m[n - 1] = end(secant(n - 2), m[n - 2]);
    m
}

impl BuildCx<'_> {
    /// A plot leaf asking `size` of its parent and drawing `plot` (see
    /// [`NodeStore::set_plot`]).
    pub fn plot(&mut self, size: Sizing, plot: Plot) -> Handle {
        let handle = self.leaf(LeafStyle {
            size,
            style: BoxStyle::NONE,
        });
        self.store.set_plot(handle.id(), plot);
        handle
    }
}

impl NodeStore {
    /// What node `id` plots, if it is a plot.
    pub fn plot(&self, id: NodeId) -> Option<&Plot> {
        match self.content_payload(id) {
            Some(Content::Plot(plot)) => Some(plot),
            _ => None,
        }
    }

    /// Make node `id` draw `plot`, repainting it (`PAINT`). A plot sizes to
    /// nothing of its own: its leaf's size sets its box.
    pub fn set_plot(&mut self, id: NodeId, plot: Plot) {
        if !self.arena().is_live(id) || self.plot(id) == Some(&plot) {
            return;
        }
        if self.plot(id).is_none() {
            self.mark_dirty(id, DirtyClass::MEASURE);
        }
        self.set_content_payload(id, Content::Plot(Box::new(plot)));
        self.mark_dirty(id, DirtyClass::PAINT);
    }

    /// Mark `mark` over plot `id`'s layers, or nothing, repainting it
    /// (`PAINT`) when that changed.
    pub fn set_plot_mark(&mut self, id: NodeId, mark: Option<PlotMark>) {
        let Some(plot) = self.plot(id) else {
            return;
        };
        if plot.mark == mark {
            return;
        }
        let plot = Plot {
            mark,
            grid: plot.grid.clone(),
            layers: Arc::clone(&plot.layers),
            view: plot.view,
            guides: Arc::clone(&plot.guides),
        };
        self.set_content_payload(id, Content::Plot(Box::new(plot)));
        self.mark_dirty(id, DirtyClass::PAINT);
    }

    /// Show `view` of plot `id`'s unit square, gridded by `grid`, with
    /// `guides` over its layers, repainting it (`PAINT`) when that changed.
    /// Its layers stay as they are: a pan or a zoom never copies its data.
    pub fn set_plot_view(
        &mut self,
        id: NodeId,
        view: PlotView,
        grid: PlotGrid,
        guides: Arc<[PlotGuide]>,
    ) {
        let Some(plot) = self.plot(id) else {
            return;
        };
        if plot.view == view && plot.grid == grid && plot.guides == guides {
            return;
        }
        let plot = Plot {
            mark: plot.mark.clone(),
            grid,
            layers: Arc::clone(&plot.layers),
            view,
            guides,
        };
        self.set_content_payload(id, Content::Plot(Box::new(plot)));
        self.mark_dirty(id, DirtyClass::PAINT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INK: Rgba = Rgba::new(0.0, 0.0, 0.0, 1.0);

    fn frame(w: f32, h: f32) -> Frame {
        Frame {
            world: Rect {
                x: 10.0,
                y: 20.0,
                w,
                h,
            },
            rtl: false,
            view: PlotView::FULL,
        }
    }

    #[test]
    fn the_unit_square_maps_into_the_box_bottom_up_and_mirrored_right_to_left() {
        let f = frame(100.0, 50.0);
        assert_eq!(f.at(Point::new(0.0, 0.0)), Point::new(10.0, 70.0));
        assert_eq!(f.at(Point::new(1.0, 1.0)), Point::new(110.0, 20.0));
        let f = Frame { rtl: true, ..f };
        assert_eq!(f.at(Point::new(0.0, 0.0)), Point::new(110.0, 70.0));
    }

    #[test]
    fn a_dense_line_keeps_each_columns_extremes() {
        let points: Vec<Point> = (0..10_000)
            .map(|i| {
                let x = i as f32 / 9_999.0;
                Point::new(x, if i % 2 == 0 { 0.0 } else { 1.0 })
            })
            .collect();
        let f = frame(100.0, 50.0);
        let shown = shown(&points, f);
        assert!(shown.len() <= 4 * 101, "{}", shown.len());
        let ys: Vec<f32> = shown.iter().map(|p| p.y).collect();
        assert!(
            ys.contains(&20.0) && ys.contains(&70.0),
            "both extremes kept"
        );
    }

    #[test]
    fn a_smooth_line_never_overshoots_and_a_gap_breaks_it() {
        let pts = [
            Point::new(0.0, 0.0),
            Point::new(1.0, 10.0),
            Point::new(2.0, 10.0),
            Point::new(3.0, 0.0),
        ];
        let m = monotone_slopes(&pts);
        assert_eq!(m[1], 0.0, "flat on a level stretch");
        assert_eq!(m[2], 0.0);
        let mut cmds = Vec::new();
        trace(&pts, true, true, &mut cmds);
        for c in &cmds {
            if let PathCmd::CubicTo(a, b, _) = c {
                assert!(a.y <= 10.0 && b.y <= 10.0 && a.y >= 0.0 && b.y >= 0.0);
            }
        }
        let gap = [
            Point::new(0.0, 0.1),
            Point::new(0.1, f32::NAN),
            Point::new(0.2, 0.3),
            Point::new(0.3, 0.4),
        ];
        assert_eq!(runs(&gap).count(), 2);
    }

    #[test]
    fn a_plot_paints_its_grid_its_layers_and_its_mark() {
        let plot = Plot {
            grid: PlotGrid {
                rows: Arc::from([0.0, 0.5, 1.0]),
                columns: Arc::from([]),
                color: INK,
                axis: None,
            },
            layers: Arc::from([
                PlotLayer::Area {
                    top: Arc::from([Point::new(0.0, 0.5), Point::new(1.0, 1.0)]),
                    bottom: None,
                    base: 0.0,
                    fill: INK,
                    line: Some((INK, 2.0)),
                    smooth: false,
                },
                PlotLayer::Bars {
                    bars: Arc::from([PlotBar {
                        x0: 0.1,
                        x1: 0.2,
                        y0: 0.0,
                        y1: 0.5,
                        color: INK,
                        round: true,
                        slot: 0,
                        slots: 1,
                    }]),
                    base: 0.0,
                    radius: 3.0,
                    max_width: 24.0,
                    gap: 2.0,
                },
            ]),
            mark: Some(PlotMark {
                line: Some(0.5),
                dots: vec![(Point::new(0.5, 0.75), INK)],
                radius: 4.0,
                ..PlotMark::default()
            }),
            ..Plot::default()
        };
        let mut out = Vec::new();
        plot.paint(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 200.0,
                h: 100.0,
            },
            false,
            &mut out,
        );
        let kinds: Vec<&str> = out.iter().map(|p| p.label()).collect();
        assert_eq!(
            kinds,
            [
                "quad", "quad", "quad", "path", "path", "rrect", "quad", "quad"
            ]
        );
        let Primitive::AnalyticRRect(bar) = &out[5] else {
            unreachable!()
        };
        assert_eq!(
            (bar.rect.x, bar.rect.y, bar.rect.w, bar.rect.h),
            (20.0, 50.0, 20.0, 50.0)
        );
        assert_eq!(bar.radius.left_top, 3.0);
        assert_eq!(bar.radius.left_bottom, 0.0);
    }

    fn paint(plot: &Plot, w: f32, h: f32) -> Vec<Primitive> {
        let mut out = Vec::new();
        plot.paint(Rect::new(0.0, 0.0, w, h), false, &mut out);
        out
    }

    fn points_of(cmds: &[PathCmd]) -> Vec<Point> {
        cmds.iter()
            .filter_map(|c| match *c {
                PathCmd::MoveTo(p) | PathCmd::LineTo(p) | PathCmd::QuadTo(_, p) => Some(p),
                PathCmd::CubicTo(_, _, p) => Some(p),
                PathCmd::Close => None,
            })
            .collect()
    }

    #[test]
    fn a_moving_mark_repaints_the_layers_as_they_were_and_new_data_anew() {
        let line = |k: usize| PlotLayer::Line {
            points: (0..1000)
                .map(|i| Point::new(i as f32 / 999.0, ((i * k) % 13) as f32 / 13.0))
                .collect(),
            color: INK,
            width: 2.0,
            smooth: false,
        };
        let mut plot = Plot {
            layers: Arc::from([line(3)]),
            ..Plot::default()
        };
        let bare = paint(&plot, 300.0, 100.0);
        plot.mark = Some(PlotMark {
            band: None,
            line: Some(0.5),
            color: INK,
            dots: vec![(Point::new(0.5, 0.5), INK)],
            radius: 3.0,
            ring: INK,
            part: None,
        });
        let marked = paint(&plot, 300.0, 100.0);
        assert_eq!(marked[..bare.len()], bare[..], "the layers as they were");
        assert!(marked.len() > bare.len(), "and the mark over them");
        plot.layers = Arc::from([line(5)]);
        let other = paint(&plot, 300.0, 100.0);
        assert_ne!(other[..bare.len()], bare[..], "new data painted anew");
        let wider = paint(&plot, 600.0, 100.0);
        assert_ne!(
            wider[..bare.len()],
            other[..bare.len()],
            "and at a new size"
        );
    }

    #[test]
    fn a_view_zooms_clips_and_draws_only_what_is_in_it() {
        let points: Arc<[Point]> = (0..100_000)
            .map(|i| Point::new(i as f32 / 99_999.0, (i % 7) as f32 / 7.0))
            .collect();
        let plot = Plot {
            layers: Arc::from([PlotLayer::Line {
                points,
                color: INK,
                width: 2.0,
                smooth: false,
            }]),
            view: PlotView {
                x0: 0.5,
                x1: 0.5001,
                y0: 0.0,
                y1: 1.0,
            },
            ..Plot::default()
        };
        let out = paint(&plot, 200.0, 100.0);
        assert!(matches!(out.first(), Some(Primitive::Layer(_))), "clipped");
        assert!(matches!(out.last(), Some(Primitive::LayerEnd)));
        let Primitive::Path(path) = &out[1] else {
            panic!("{:?}", out[1].label())
        };
        // About ten points are in view, and one past each side.
        let pts = points_of(&path.cmds);
        assert!(pts.len() <= 14, "{}", pts.len());
        assert!(pts.iter().any(|p| p.x < 0.0) && pts.iter().any(|p| p.x > 200.0));
        let v = plot.view;
        assert!((v.across(0.50005) - 0.5).abs() < 1e-3);
        assert!((v.x_at(v.across(0.50002)) - 0.50002).abs() < 1e-6);
        assert!(PlotView::FULL.is_full());
    }

    fn candles(n: usize) -> Arc<[PlotCandle]> {
        (0..n)
            .map(|i| {
                let x = (i as f32 + 0.5) / n as f32;
                let (open, close) = if i % 2 == 0 { (0.4, 0.6) } else { (0.6, 0.4) };
                PlotCandle {
                    x,
                    open,
                    high: 0.8,
                    low: 0.2,
                    close,
                }
            })
            .collect()
    }

    fn quads_of(out: &[Primitive]) -> Vec<Quad> {
        out.iter()
            .flat_map(|p| match p {
                Primitive::Quads(b) => b.quads.to_vec(),
                _ => Vec::new(),
            })
            .collect()
    }

    #[test]
    fn candles_draw_a_wick_and_a_body_each_and_merge_when_dense() {
        let up = Rgba::new(0.0, 1.0, 0.0, 1.0);
        let down = Rgba::new(1.0, 0.0, 0.0, 1.0);
        let layer = |n: usize, shape| PlotLayer::Candles {
            candles: candles(n),
            slot: 1.0 / n as f32,
            max_width: 12.0,
            up,
            down,
            shape,
        };
        let plot = Plot {
            layers: Arc::from([layer(10, CandleShape::Body)]),
            ..Plot::default()
        };
        let quads = quads_of(&paint(&plot, 200.0, 100.0));
        assert_eq!(quads.len(), 20, "a wick and a body each");
        assert_eq!(quads[0].color, up);
        assert_eq!(quads[2].color, down);
        let body = quads[1].rect;
        assert_eq!(body.w, 12.0, "no wider than the most a candle is");
        assert!(
            (body.y - 40.0).abs() < 1e-3 && (body.h - 20.0).abs() < 1e-3,
            "open to close"
        );
        let wick = quads[0].rect;
        assert!(
            (wick.y - 20.0).abs() < 1e-3 && (wick.h - 60.0).abs() < 1e-3,
            "low to high"
        );

        let plot = Plot {
            layers: Arc::from([layer(10, CandleShape::Ticks)]),
            ..Plot::default()
        };
        assert_eq!(
            quads_of(&paint(&plot, 200.0, 100.0)).len(),
            30,
            "a stroke and two ticks"
        );

        let plot = Plot {
            layers: Arc::from([layer(100_000, CandleShape::Body)]),
            ..Plot::default()
        };
        let quads = quads_of(&paint(&plot, 300.0, 100.0));
        assert!(
            quads.len() <= 2 * 101,
            "merged to one per 3 points: {}",
            quads.len()
        );
        let plot = Plot {
            view: PlotView {
                x0: 0.25,
                x1: 0.2501,
                ..PlotView::FULL
            },
            ..plot
        };
        let quads = quads_of(&paint(&plot, 300.0, 100.0));
        assert!(quads.len() <= 2 * 14, "only those in view: {}", quads.len());
    }

    #[test]
    fn wedges_turn_clockwise_from_the_top_and_the_marked_one_stands_out() {
        let wedge = |start, end, inner| PlotWedge {
            start,
            end,
            inner,
            outer: 1.0,
            color: INK,
        };
        let plot = Plot {
            layers: Arc::from([PlotLayer::Wedges {
                wedges: Arc::from([wedge(0.0, 0.25, 0.0), wedge(0.25, 1.0, 0.0)]),
                inset: 0.0,
                gap: 0.0,
                pull: 0.0,
            }]),
            ..Plot::default()
        };
        let out = paint(&plot, 200.0, 100.0);
        assert_eq!(out.len(), 2);
        let Primitive::Path(first) = &out[0] else {
            unreachable!()
        };
        let pts = points_of(&first.cmds);
        // From the top (100, 0) round to the right (150, 50), then the middle.
        let near = |a: Point, b: Point| (a.x - b.x).abs() < 1e-3 && (a.y - b.y).abs() < 1e-3;
        assert!(near(pts[0], Point::new(100.0, 0.0)), "{:?}", pts[0]);
        assert!(near(pts[pts.len() - 2], Point::new(150.0, 50.0)));
        assert!(near(pts[pts.len() - 1], Point::new(100.0, 50.0)));
        // Read right to left it turns the other way.
        let mut mirrored = Vec::new();
        plot.paint(Rect::new(0.0, 0.0, 200.0, 100.0), true, &mut mirrored);
        let Primitive::Path(first) = &mirrored[0] else {
            unreachable!()
        };
        let pts = points_of(&first.cmds);
        assert!(near(pts[pts.len() - 2], Point::new(50.0, 50.0)));

        // A ring round the whole figure is two circles; the marked wedge
        // moves out along its middle.
        let plot = Plot {
            layers: Arc::from([PlotLayer::Wedges {
                wedges: Arc::from([wedge(0.0, 1.0, 0.5), wedge(0.0, 0.25, 0.0)]),
                inset: 0.0,
                gap: 2.0,
                pull: 4.0,
            }]),
            mark: Some(PlotMark {
                part: Some(1),
                ..PlotMark::default()
            }),
            ..Plot::default()
        };
        let out = paint(&plot, 200.0, 100.0);
        let Primitive::Path(ring) = &out[0] else {
            unreachable!()
        };
        let closes = ring.cmds.iter().filter(|c| **c == PathCmd::Close).count();
        assert_eq!(closes, 2);
        let Primitive::Path(pulled) = &out[1] else {
            unreachable!()
        };
        let apex = *points_of(&pulled.cmds).last().unwrap();
        let out_by = std::f32::consts::FRAC_1_SQRT_2 * 4.0;
        assert!(
            apex.x > 100.0 + out_by && apex.y < 50.0 - out_by,
            "{apex:?}"
        );
    }

    #[test]
    fn a_radar_face_puts_each_value_on_its_spoke() {
        let plot = Plot {
            layers: Arc::from([
                PlotLayer::Web {
                    spokes: 4,
                    rings: 2,
                    color: INK,
                    inset: 0.0,
                },
                PlotLayer::Radar {
                    values: Arc::from([1.0, 0.5, 0.0, f32::NAN]),
                    color: INK,
                    fill: INK,
                    width: 2.0,
                    inset: 0.0,
                },
            ]),
            mark: Some(PlotMark {
                part: Some(1),
                radius: 5.0,
                ..PlotMark::default()
            }),
            ..Plot::default()
        };
        let out = paint(&plot, 100.0, 100.0);
        let kinds: Vec<&str> = out.iter().map(|p| p.label()).collect();
        assert_eq!(
            kinds,
            [
                "path", "path", "path", "path", "quad", "quad", "quad", "quad"
            ],
            "web, marked spoke, face fill and edge, a dot a spoke"
        );
        let Primitive::Path(face) = &out[2] else {
            unreachable!()
        };
        let pts = points_of(&face.cmds);
        let near = |a: Point, b: Point| (a.x - b.x).abs() < 1e-3 && (a.y - b.y).abs() < 1e-3;
        assert!(near(pts[0], Point::new(50.0, 0.0)), "the first straight up");
        assert!(
            near(pts[1], Point::new(75.0, 50.0)),
            "the second half out, right"
        );
        assert!(near(pts[2], Point::new(50.0, 50.0)) && near(pts[3], Point::new(50.0, 50.0)));
        let Primitive::Quad(marked) = &out[5] else {
            unreachable!()
        };
        assert_eq!(marked.rect.w, 2.0 * (5.0 + RING), "the marked spoke's dot");
    }

    #[test]
    fn funnel_bands_stack_down_the_box_and_bubbles_and_guides_draw() {
        let band = |top, bottom| PlotBand {
            top,
            bottom,
            color: INK,
        };
        let plot = Plot {
            layers: Arc::from([
                PlotLayer::Funnel {
                    bands: Arc::from([band(1.0, 0.5), band(0.5, 0.25)]),
                    gap: 10.0,
                },
                PlotLayer::Bubbles {
                    bubbles: Arc::from([
                        PlotBubble {
                            at: Point::new(0.5, 0.5),
                            radius: 10.0,
                        },
                        PlotBubble {
                            at: Point::new(2.0, 0.5),
                            radius: 10.0,
                        },
                    ]),
                    fill: INK,
                    line: INK,
                },
            ]),
            guides: Arc::from([
                PlotGuide {
                    y: 0.25,
                    color: INK,
                    dash: 4.0,
                },
                PlotGuide {
                    y: 2.0,
                    color: INK,
                    dash: 4.0,
                },
            ]),
            mark: Some(PlotMark {
                part: Some(0),
                ..PlotMark::default()
            }),
            ..Plot::default()
        };
        let out = paint(&plot, 200.0, 110.0);
        let kinds: Vec<&str> = out.iter().map(|p| p.label()).collect();
        assert_eq!(
            kinds,
            ["path", "path", "quad", "path"],
            "one bubble and one guide in view"
        );
        let Primitive::Path(second) = &out[1] else {
            unreachable!()
        };
        let pts = points_of(&second.cmds);
        assert_eq!(
            pts[0],
            Point::new(50.0, 60.0),
            "below the first and the gap"
        );
        assert_eq!(pts[2], Point::new(125.0, 110.0));
        assert!(second.fill.unwrap().a < 1.0, "unmarked, fainter");
        let Primitive::Path(guide) = &out[3] else {
            unreachable!()
        };
        assert!(guide.stroke.unwrap().dash.is_some());
    }

    #[test]
    fn a_new_view_keeps_the_layers_it_draws() {
        let mut store = NodeStore::new();
        let root = BuildCx::new(&mut store)
            .plot(Sizing::fill(), Plot::default())
            .id();
        let layers: Arc<[PlotLayer]> = Arc::from([PlotLayer::Line {
            points: Arc::from([Point::new(0.0, 0.0), Point::new(1.0, 1.0)]),
            color: INK,
            width: 1.0,
            smooth: false,
        }]);
        store.set_plot(
            root,
            Plot {
                layers: Arc::clone(&layers),
                ..Plot::default()
            },
        );
        let view = PlotView {
            x0: 0.25,
            ..PlotView::FULL
        };
        store.set_plot_view(root, view, PlotGrid::default(), Arc::from([]));
        let plot = store.plot(root).unwrap();
        assert_eq!(plot.view, view);
        assert!(Arc::ptr_eq(&plot.layers, &layers));
    }
}
