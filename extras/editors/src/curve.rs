//! The [`CurveEditor`] — a curve over the unit square edited by dragging the
//! control points it passes through: a tone curve, an animation curve, a
//! response curve.
//!
//! The curve is a [`MonotoneCurve`]: its points in order across, the first
//! at `x = 0` and the last at `x = 1`, joined by cubic pieces that pass
//! through each point and never overshoot — between two points it runs
//! only from one's height to the other's, so a curve kept within the square
//! stays in it. [`MonotoneCurve::sample`] reads it at any `x`.
//!
//! The editor draws a grid of quarters, the identity diagonal, the curve and
//! a handle on each point. A press on a handle picks its point up and a drag
//! carries it with the pointer, held between its neighbours across and to
//! the square up and down, the end points only up and down; a press
//! elsewhere in the square adds a point there and carries it on. Each point
//! is a Tab stop; the arrows move the focused one a hundredth (a tenth with
//! Shift), Delete or Backspace removes it (the ends stay), Insert or `+`
//! adds a point on the curve halfway to the next.
//!
//! Each change fires [`on_change`](CurveEditor::on_change) with the curve.
//!
//! Semantics: a group named by its label holding a slider for each point,
//! named by its place, its value its height in percent and its position
//! across as text.
//!
//! Invalidation: a change redraws the editor's live drawing (`PAINT` of one
//! node) and moves the points' marks (`TRANSFORM`); the grid redraws only on
//! a resize.
//!
//! ```
//! use viso_editors::{CurvePoint, MonotoneCurve, curve_editor};
//! use viso_ui::{BindingTable, BuildCx, NodeStore, SemanticProjector, StateStore, TextEdits, VirtualLists};
//!
//! let lift = MonotoneCurve::new([CurvePoint::new(0.0, 0.1), CurvePoint::new(0.5, 0.6), CurvePoint::new(1.0, 1.0)]);
//! assert!((lift.sample(0.5) - 0.6).abs() < 1e-6);
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! let tone = curve_editor("Tone")
//!     .curve(lift)
//!     .on_change(|_ev, curve| {
//!         let _ = curve.sample(0.25);
//!     })
//!     .build(&mut cx);
//! assert_eq!(tone.points(&cx).len(), 3);
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use viso_ui::{
    BuildCx, Component, Controls, EventCx, FocusChange, Key, Length, Rect, Rgba, Role,
    SemanticState, Semantics, Sizing, StateWriter, StructureCx, Vec2,
};

use crate::canvas::{
    Callback, Canvas, CanvasSpec, EditorColors, Gesture, Ink, callback, cubic_to, faded, gesture,
    move_to, nudge, raise,
};

/// What runs with the curve at each change.
type OnChange = Callback<dyn FnMut(&mut EventCx<'_>, &MonotoneCurve)>;

/// A point a [`MonotoneCurve`] passes through, both coordinates `0` to `1`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CurvePoint {
    pub x: f32,
    pub y: f32,
}

impl CurvePoint {
    pub const fn new(x: f32, y: f32) -> CurvePoint {
        CurvePoint { x, y }
    }
}

/// The least room across between two points of a curve.
pub const MIN_GAP: f32 = 0.01;

/// A curve over the unit square through control points in order across,
/// the first at `x = 0` and the last at `x = 1`, joined by monotone cubic
/// pieces: each passes through its two points and runs only between their
/// heights, so the curve never overshoots them.
#[derive(Debug, Clone, PartialEq)]
pub struct MonotoneCurve {
    points: Vec<CurvePoint>,
    /// The slope at each point.
    slopes: Vec<f32>,
}

fn clamp01(v: f32) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) }
}

impl Default for MonotoneCurve {
    fn default() -> Self {
        MonotoneCurve::identity()
    }
}

impl MonotoneCurve {
    /// The straight curve from `(0, 0)` to `(1, 1)`.
    pub fn identity() -> MonotoneCurve {
        MonotoneCurve::new([CurvePoint::new(0.0, 0.0), CurvePoint::new(1.0, 1.0)])
    }

    /// The curve through `points`: held to the unit square, put in order
    /// across, any closer than [`MIN_GAP`] to the one before dropped, the
    /// first moved to `x = 0` and the last to `x = 1`. Fewer than two points
    /// make a flat curve at the one's height, or the identity for none.
    pub fn new(points: impl IntoIterator<Item = CurvePoint>) -> MonotoneCurve {
        let mut sorted: Vec<CurvePoint> = points
            .into_iter()
            .map(|p| CurvePoint::new(clamp01(p.x), clamp01(p.y)))
            .collect();
        sorted.sort_by(|a, b| a.x.total_cmp(&b.x));
        let mut points: Vec<CurvePoint> = Vec::with_capacity(sorted.len().max(2));
        for p in sorted {
            match points.last() {
                Some(last) if p.x - last.x < MIN_GAP => {}
                _ => points.push(p),
            }
        }
        match points.len() {
            0 => return MonotoneCurve::identity(),
            1 => {
                let y = points[0].y;
                points = vec![CurvePoint::new(0.0, y), CurvePoint::new(1.0, y)];
            }
            _ => {}
        }
        points[0].x = 0.0;
        let last = points.len() - 1;
        points[last].x = 1.0;
        if last > 1 && points[last].x - points[last - 1].x < MIN_GAP {
            points.remove(last - 1);
        }
        let mut curve = MonotoneCurve {
            points,
            slopes: Vec::new(),
        };
        curve.fit();
        curve
    }

    /// Its control points, in order across.
    pub fn points(&self) -> &[CurvePoint] {
        &self.points
    }

    /// Its height at `x`, held to `[0, 1]`.
    pub fn sample(&self, x: f32) -> f32 {
        let x = clamp01(x);
        let p = &self.points;
        let k = match p.iter().position(|q| q.x > x) {
            Some(0) => 0,
            Some(k) => k - 1,
            None => p.len() - 2,
        };
        let (a, b) = (p[k], p[k + 1]);
        let h = b.x - a.x;
        if h <= 0.0 {
            return a.y;
        }
        let t = ((x - a.x) / h).clamp(0.0, 1.0);
        let (t2, t3) = (t * t, t * t * t);
        let h00 = 2.0 * t3 - 3.0 * t2 + 1.0;
        let h10 = t3 - 2.0 * t2 + t;
        let h01 = -2.0 * t3 + 3.0 * t2;
        let h11 = t3 - t2;
        h00 * a.y + h10 * h * self.slopes[k] + h01 * b.y + h11 * h * self.slopes[k + 1]
    }

    /// Each piece as a cubic Bézier's two inner control points and its end,
    /// in curve space: the curve drawn exactly, from its first point.
    pub fn beziers(&self) -> impl Iterator<Item = [CurvePoint; 3]> + '_ {
        self.points.windows(2).enumerate().map(|(k, w)| {
            let (a, b) = (w[0], w[1]);
            let h = (b.x - a.x) / 3.0;
            [
                CurvePoint::new(a.x + h, a.y + self.slopes[k] * h),
                CurvePoint::new(b.x - h, b.y - self.slopes[k + 1] * h),
                b,
            ]
        })
    }

    /// Makes this curve `other`, keeping its room.
    pub fn copy_from(&mut self, other: &MonotoneCurve) {
        self.points.clear();
        self.points.extend_from_slice(&other.points);
        self.slopes.clear();
        self.slopes.extend_from_slice(&other.slopes);
    }

    /// Point `i`'s neighbours' bounds across: where it may move between.
    fn room(&self, i: usize) -> (f32, f32) {
        let last = self.points.len() - 1;
        if i == 0 {
            (0.0, 0.0)
        } else if i == last {
            (1.0, 1.0)
        } else {
            (
                self.points[i - 1].x + MIN_GAP,
                self.points[i + 1].x - MIN_GAP,
            )
        }
    }

    /// Moves point `i` to `to`, held to its room; returns whether it moved.
    fn move_point(&mut self, i: usize, to: CurvePoint) -> bool {
        let (lo, hi) = self.room(i);
        let to = CurvePoint::new(to.x.clamp(lo, hi.max(lo)), clamp01(to.y));
        if self.points[i] == to {
            return false;
        }
        self.points[i] = to;
        self.fit();
        true
    }

    /// Adds a point at `p` strictly inside, at least [`MIN_GAP`] from its
    /// neighbours, returning its place.
    fn add(&mut self, p: CurvePoint) -> Option<usize> {
        let at = self.points.iter().position(|q| q.x > p.x)?;
        if at == 0 || p.x - self.points[at - 1].x < MIN_GAP || self.points[at].x - p.x < MIN_GAP {
            return None;
        }
        self.points.insert(at, CurvePoint::new(p.x, clamp01(p.y)));
        self.fit();
        Some(at)
    }

    /// Removes inner point `i`.
    fn remove(&mut self, i: usize) -> bool {
        if i == 0 || i + 1 >= self.points.len() {
            return false;
        }
        self.points.remove(i);
        self.fit();
        true
    }

    /// Fits the slopes at the points so no piece overshoots its ends.
    fn fit(&mut self) {
        let p = &self.points;
        let n = p.len();
        self.slopes.clear();
        self.slopes.resize(n, 0.0);
        if n < 2 {
            return;
        }
        let d = |k: usize| {
            let h = p[k + 1].x - p[k].x;
            if h > 0.0 {
                (p[k + 1].y - p[k].y) / h
            } else {
                0.0
            }
        };
        let m = &mut self.slopes;
        m[0] = d(0);
        m[n - 1] = d(n - 2);
        for (k, slope) in m.iter_mut().enumerate().take(n - 1).skip(1) {
            let (a, b) = (d(k - 1), d(k));
            *slope = if a * b <= 0.0 { 0.0 } else { (a + b) * 0.5 };
        }
        for k in 0..n - 1 {
            let dk = d(k);
            if dk == 0.0 {
                m[k] = 0.0;
                m[k + 1] = 0.0;
                continue;
            }
            let (a, b) = (m[k] / dk, m[k + 1] / dk);
            let s = a * a + b * b;
            if s > 9.0 {
                let t = 3.0 / s.sqrt();
                m[k] = t * a * dk;
                m[k + 1] = t * b * dk;
            }
        }
    }
}

/// How a [`CurveEditor`] looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CurveEditorStyle {
    /// Its size within its parent; a `Fit` axis takes 220.
    pub size: Sizing,
    /// The colours it draws with.
    pub colors: EditorColors,
}

impl Default for CurveEditorStyle {
    fn default() -> Self {
        CurveEditorStyle {
            size: Sizing {
                width: Length::Fit,
                height: Length::Fit,
            },
            colors: EditorColors::default(),
        }
    }
}

/// A curve over the unit square edited by dragging its control points.
/// Construct one with [`curve_editor`].
pub struct CurveEditor {
    label: String,
    point_label: String,
    curve: MonotoneCurve,
    max: usize,
    style: CurveEditorStyle,
    on_change: OnChange,
    handle: Option<CurveEditorHandle>,
}

/// A curve editor named `label`, showing the identity curve.
pub fn curve_editor(label: impl Into<String>) -> CurveEditor {
    CurveEditor {
        label: label.into(),
        point_label: "Point".to_owned(),
        curve: MonotoneCurve::identity(),
        max: 16,
        style: CurveEditorStyle::default(),
        on_change: callback(),
        handle: None,
    }
}

impl CurveEditor {
    /// Start with `curve`.
    pub fn curve(mut self, curve: MonotoneCurve) -> Self {
        self.curve = curve;
        self
    }

    /// Start with the curve through `points` ([`MonotoneCurve::new`]).
    pub fn points(self, points: impl IntoIterator<Item = CurvePoint>) -> Self {
        self.curve(MonotoneCurve::new(points))
    }

    /// Hold at most `n` points, the ends among them (default sixteen, the
    /// least two).
    pub fn max_points(mut self, n: usize) -> Self {
        self.max = n.max(2);
        self
    }

    /// Name each point for assistive technology `"{label} {n}"` (default
    /// "Point").
    pub fn point_label(mut self, label: impl Into<String>) -> Self {
        self.point_label = label.into();
        self
    }

    /// Run `handler` with the curve at each change.
    pub fn on_change(
        self,
        handler: impl FnMut(&mut EventCx<'_>, &MonotoneCurve) + 'static,
    ) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Replace the whole [`CurveEditorStyle`].
    pub fn style(mut self, style: CurveEditorStyle) -> Self {
        self.style = style;
        self
    }

    /// Set its size within its parent.
    pub fn size(mut self, size: Sizing) -> Self {
        self.style.size = size;
        self
    }

    /// Bind `handle`, minted with [`BuildCx::handle`] before the editor is
    /// built, so closures declared earlier can drive it.
    pub fn handle(mut self, handle: CurveEditorHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build the editor into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> CurveEditorHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        Component::build(&self, cx);
        handle
    }
}

/// The room round the square, a handle's radius and a little.
const PAD: f32 = 10.0;
/// A handle's radius.
const R: f32 = 5.0;
/// How near a handle a press picks it up.
const HIT: f32 = 10.0;

/// The square of an editor of `size`.
fn plot(size: Vec2) -> Rect {
    Rect::new(
        PAD,
        PAD,
        (size.x - 2.0 * PAD).max(1.0),
        (size.y - 2.0 * PAD).max(1.0),
    )
}

/// Where curve point `p` lies in `plot`.
fn to_screen(plot: Rect, p: CurvePoint) -> Vec2 {
    Vec2::new(plot.x + plot.w * p.x, plot.max_y() - plot.h * p.y)
}

/// The curve point at `at` in `plot`, unclamped.
fn to_curve(plot: Rect, at: Vec2) -> CurvePoint {
    CurvePoint::new((at.x - plot.x) / plot.w, (plot.max_y() - at.y) / plot.h)
}

#[derive(Debug, Clone, Copy)]
struct Drag {
    index: usize,
    /// How far the press was from the handle's centre.
    grab: Vec2,
}

#[derive(Debug)]
struct Model {
    curve: MonotoneCurve,
    selected: Option<usize>,
    drag: Option<Drag>,
    focus_to: Option<(usize, bool)>,
}

/// What a built editor's handlers and its handle share.
struct Parts {
    canvas: Canvas,
    model: RefCell<Model>,
    max: usize,
    style: CurveEditorStyle,
    point_label: String,
    ink: RefCell<[Ink; 2]>,
    /// What each mark's semantics last said: its place across and height,
    /// in whole percent.
    named: RefCell<Vec<Option<(i32, i32)>>>,
    out: RefCell<MonotoneCurve>,
    on_change: OnChange,
}

impl Parts {
    fn plot(&self, w: &mut dyn StateWriter) -> Rect {
        let f = |w: &mut dyn StateWriter, id| match w.read(id) {
            Some(viso_ui::StateValue::Float(v)) => v,
            _ => 0.0,
        };
        plot(Vec2::new(f(w, self.canvas.width), f(w, self.canvas.height)))
    }

    fn report(&self, ev: &mut EventCx<'_>) {
        self.out.borrow_mut().copy_from(&self.model.borrow().curve);
        if let Some(f) = self.on_change.borrow_mut().as_mut() {
            f(ev, &self.out.borrow());
        }
    }

    fn pointer(&self, ev: &mut EventCx<'_>) {
        let root = self.canvas.root.id();
        let Some((g, at, _)) = gesture(ev, root) else {
            return;
        };
        let plot = self.plot(ev);
        let changed = match g {
            Gesture::Press => {
                let mut m = self.model.borrow_mut();
                let near = m
                    .curve
                    .points()
                    .iter()
                    .enumerate()
                    .map(|(i, &p)| (i, to_screen(plot, p).distance(at)))
                    .filter(|&(_, d)| d <= HIT)
                    .min_by(|a, b| a.1.total_cmp(&b.1));
                let (index, added) = match near {
                    Some((i, _)) => (i, false),
                    None => {
                        if !plot.inflate(R).contains(at.x, at.y)
                            || m.curve.points().len() >= self.max
                        {
                            return;
                        }
                        let p = to_curve(plot, at);
                        match m.curve.add(CurvePoint::new(p.x, clamp01(p.y))) {
                            Some(i) => (i, true),
                            None => return,
                        }
                    }
                };
                let grab = at - to_screen(plot, m.curve.points()[index]);
                m.drag = Some(Drag { index, grab });
                m.selected = Some(index);
                m.focus_to = Some((index, false));
                ev.capture_pointer(root);
                added
            }
            Gesture::Drag => {
                let mut m = self.model.borrow_mut();
                let Some(d) = m.drag else {
                    return;
                };
                let to = to_curve(plot, at - d.grab);
                m.curve.move_point(d.index, to)
            }
            Gesture::Release => {
                if self.model.borrow_mut().drag.take().is_none() {
                    return;
                }
                ev.release_pointer();
                false
            }
        };
        ev.stop_propagation();
        raise(ev, self.canvas.redraw);
        if changed {
            self.report(ev);
        }
    }

    fn key(&self, ev: &mut EventCx<'_>) {
        let Some(k) = ev.key().copied().filter(|k| k.pressed) else {
            return;
        };
        let Some(i) = ev.focused().and_then(|n| self.canvas.mark_of(n)) else {
            return;
        };
        let mut m = self.model.borrow_mut();
        if i >= m.curve.points().len() || m.drag.is_some() {
            return;
        }
        let step = nudge(k.modifiers);
        let p = m.curve.points()[i];
        let moved = match k.key {
            Key::Left => Some(CurvePoint::new(p.x - step, p.y)),
            Key::Right => Some(CurvePoint::new(p.x + step, p.y)),
            Key::Up => Some(CurvePoint::new(p.x, p.y + step)),
            Key::Down => Some(CurvePoint::new(p.x, p.y - step)),
            _ => None,
        };
        let changed = if let Some(to) = moved {
            m.curve.move_point(i, to)
        } else if matches!(k.key, Key::Delete | Key::Backspace) {
            if !m.curve.remove(i) {
                return;
            }
            let at = i.min(m.curve.points().len() - 1);
            m.selected = Some(at);
            m.focus_to = Some((at, true));
            true
        } else if k.key == Key::Insert || k.logical == Some('+') {
            let points = m.curve.points();
            if points.len() >= self.max {
                return;
            }
            let (a, b) = match points.get(i + 1) {
                Some(&b) => (p, b),
                None => (points[i - 1], p),
            };
            let x = (a.x + b.x) * 0.5;
            let y = m.curve.sample(x);
            let Some(at) = m.curve.add(CurvePoint::new(x, y)) else {
                return;
            };
            m.selected = Some(at);
            m.focus_to = Some((at, true));
            true
        } else {
            return;
        };
        drop(m);
        ev.stop_propagation();
        if changed {
            raise(ev, self.canvas.redraw);
            self.report(ev);
        }
    }

    fn focus(&self, ev: &mut EventCx<'_>, i: usize, change: FocusChange) {
        {
            let mut m = self.model.borrow_mut();
            if change == FocusChange::Gained && i < m.curve.points().len() && m.drag.is_none() {
                m.selected = Some(i);
            }
        }
        raise(ev, self.canvas.redraw);
    }

    fn draw(&self, s: &mut StructureCx<'_>, size: Vec2, resized: bool) {
        let colors = self.style.colors.resolved(s.store);
        let plot = plot(size);
        let mut ink = self.ink.borrow_mut();
        let [still, live] = &mut *ink;
        if resized {
            grid(still, plot, &colors);
            still.line(
                to_screen(plot, CurvePoint::new(0.0, 0.0)),
                to_screen(plot, CurvePoint::new(1.0, 1.0)),
                1.0,
                faded(colors.grid, 0.6),
            );
            still.show(s.store, self.canvas.layers[0], size);
        }
        let mut m = self.model.borrow_mut();
        let focused = s.store.focused().and_then(|n| self.canvas.mark_of(n));
        let points = m.curve.points();
        let mut cmds = Vec::with_capacity(points.len());
        cmds.push(move_to(to_screen(plot, points[0])));
        for [c1, c2, p] in m.curve.beziers() {
            cmds.push(cubic_to(
                to_screen(plot, c1),
                to_screen(plot, c2),
                to_screen(plot, p),
            ));
        }
        live.stroke(cmds, 2.0, colors.ink);
        for (i, &p) in points.iter().enumerate() {
            let at = to_screen(plot, p);
            if m.selected == Some(i) {
                let ring = if focused == Some(i) {
                    colors.focus
                } else {
                    colors.accent
                };
                live.ring(at, R + 4.0, 2.0, ring);
            }
            live.disc(at, R, colors.handle, (2.0, colors.ink));
        }
        live.show(s.store, self.canvas.layers[1], size);

        let mut named = self.named.borrow_mut();
        for (i, &mark) in self.canvas.marks.iter().enumerate() {
            let p = points.get(i).copied();
            self.canvas
                .place_mark(s.store, i, p.map(|p| to_screen(plot, p)));
            let Some(p) = p else {
                named[i] = None;
                continue;
            };
            let pct = |v: f32| (v * 100.0).round() as i32;
            let key = (pct(p.x), pct(p.y));
            if named[i] != Some(key) {
                named[i] = Some(key);
                let semantics = Semantics::role(Role::Slider)
                    .with_label(format!("{} {}", self.point_label, i + 1))
                    .with_value(format!("{}%, {}%", key.0, key.1));
                s.store.set_semantics(mark, semantics);
            }
            let state = SemanticState::slider(p.y * 100.0, 0.0, 100.0)
                .with_position(i as u32 + 1, points.len() as u32);
            s.store.set_semantic_state(mark, state);
        }
        if let Some((i, keyboard)) = m.focus_to.take()
            && let Some(&mark) = self.canvas.marks.get(i)
        {
            if keyboard {
                viso_ui::focus_node(s.store, mark);
            } else {
                viso_ui::focus_quietly(s.store, mark);
            }
        }
    }
}

/// The square's panel, frame and grid of quarters.
pub(crate) fn grid(ink: &mut Ink, plot: Rect, colors: &EditorColors) {
    ink.quad(
        plot.inflate(PAD - 2.0),
        colors.surface,
        6.0,
        (0.0, Rgba::TRANSPARENT),
    );
    let line = faded(colors.grid, 0.5);
    for i in 1..4 {
        let f = i as f32 * 0.25;
        let x = (plot.x + plot.w * f).round();
        let y = (plot.y + plot.h * f).round();
        ink.quad(
            Rect::new(x - 0.5, plot.y, 1.0, plot.h),
            line,
            0.0,
            (0.0, Rgba::TRANSPARENT),
        );
        ink.quad(
            Rect::new(plot.x, y - 0.5, plot.w, 1.0),
            line,
            0.0,
            (0.0, Rgba::TRANSPARENT),
        );
    }
    ink.quad(plot, Rgba::TRANSPARENT, 0.0, (1.0, colors.grid));
}

impl Component for CurveEditor {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let canvas = Canvas::build(
            cx,
            CanvasSpec {
                size: self.style.size,
                natural: Vec2::new(220.0, 220.0),
                layers: 2,
                marks: self.max,
                mark: Vec2::new(2.0 * R + 8.0, 2.0 * R + 8.0),
                focusable: true,
            },
        );
        let root = canvas.root;
        cx.semantics(
            root,
            Semantics::role(Role::Group).with_label(self.label.clone()),
        );
        let mut curve = self.curve.clone();
        if curve.points.len() > self.max {
            let keep = self.max;
            let last = *curve.points.last().expect("a curve holds two points");
            curve.points.truncate(keep - 1);
            curve.points.push(last);
            curve.fit();
        }
        let parts = Rc::new(Parts {
            canvas: canvas.clone(),
            out: RefCell::new(curve.clone()),
            model: RefCell::new(Model {
                curve,
                selected: None,
                drag: None,
                focus_to: None,
            }),
            max: self.max,
            style: self.style,
            point_label: self.point_label.clone(),
            ink: RefCell::new(Default::default()),
            named: RefCell::new(vec![None; self.max]),
            on_change: Rc::clone(&self.on_change),
        });
        let weak = Rc::downgrade(&parts);
        canvas.on_redraw(cx, move |s, size, resized| {
            if let Some(parts) = weak.upgrade() {
                parts.draw(s, size, resized);
            }
        });
        let p = Rc::clone(&parts);
        cx.on_pointer(root, move |ev| p.pointer(ev));
        let p = Rc::clone(&parts);
        cx.on_key(root, move |ev| p.key(ev));
        for (i, &mark) in canvas.mark_handles.iter().enumerate() {
            let p = Rc::clone(&parts);
            cx.on_key(mark, move |ev| {
                if let Some(change) = ev.focus_change() {
                    p.focus(ev, i, change);
                }
            });
        }
        if let Some(handle) = self.handle {
            cx.bind_control(handle.0, root.id(), parts);
        }
    }
}

viso_ui::control_handle! {
    /// A handle an application keeps to read a built curve editor's curve
    /// and set it.
    ///
    /// `Copy`, an id alone: `build` returns it, or mint one first with
    /// [`BuildCx::handle`] for closures declared before the editor. Once the
    /// editor is gone, reads find nothing and writes do nothing. Writes do
    /// not fire `on_change`.
    pub struct CurveEditorHandle;
}

impl CurveEditorHandle {
    /// The curve, if the editor lives.
    pub fn curve(self, cx: &impl Controls) -> Option<MonotoneCurve> {
        Some(cx.control::<Parts>(self.0)?.model.borrow().curve.clone())
    }

    /// The curve's control points, in order across.
    pub fn points(self, cx: &impl Controls) -> Vec<CurvePoint> {
        cx.control::<Parts>(self.0)
            .map(|p| p.model.borrow().curve.points().to_vec())
            .unwrap_or_default()
    }

    /// The curve's height at `x`, if the editor lives.
    pub fn sample(self, cx: &impl Controls, x: f32) -> Option<f32> {
        Some(cx.control::<Parts>(self.0)?.model.borrow().curve.sample(x))
    }

    /// The selected point's place, if one is.
    pub fn selected(self, cx: &impl Controls) -> Option<usize> {
        cx.control::<Parts>(self.0)?.model.borrow().selected
    }

    /// Show `curve` in place of the editor's, held to as many points as it
    /// holds; a drag under way is dropped.
    pub fn set_curve(self, w: &mut dyn StateWriter, curve: MonotoneCurve) {
        let Some(p) = w.controls().get::<Parts>(self.0) else {
            return;
        };
        {
            let mut m = p.model.borrow_mut();
            let mut points = curve.points;
            if points.len() > p.max {
                let last = points[points.len() - 1];
                points.truncate(p.max - 1);
                points.push(last);
            }
            m.curve = MonotoneCurve::new(points);
            m.drag = None;
            m.selected = m.selected.filter(|&i| i < m.curve.points().len());
        }
        raise(w, p.canvas.redraw);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn curve(points: &[(f32, f32)]) -> MonotoneCurve {
        MonotoneCurve::new(points.iter().map(|&(x, y)| CurvePoint::new(x, y)))
    }

    #[test]
    fn a_curve_passes_through_its_points() {
        let c = curve(&[(0.0, 0.2), (0.3, 0.7), (0.6, 0.4), (1.0, 0.9)]);
        for p in c.points() {
            assert!((c.sample(p.x) - p.y).abs() < 1e-5, "{p:?}");
        }
        assert_eq!(c.sample(-1.0), 0.2);
        assert_eq!(c.sample(2.0), 0.9);
    }

    #[test]
    fn a_curve_never_overshoots_its_points() {
        let c = curve(&[(0.0, 0.0), (0.1, 0.9), (0.2, 1.0), (0.8, 0.0), (1.0, 1.0)]);
        let pts = c.points().to_vec();
        for w in pts.windows(2) {
            let (lo, hi) = (w[0].y.min(w[1].y), w[0].y.max(w[1].y));
            for i in 0..=50 {
                let x = w[0].x + (w[1].x - w[0].x) * i as f32 / 50.0;
                let y = c.sample(x);
                assert!(
                    y >= lo - 1e-5 && y <= hi + 1e-5,
                    "{x}: {y} outside {lo}..{hi}"
                );
            }
        }
        let rising = curve(&[(0.0, 0.0), (0.5, 0.1), (0.55, 0.9), (1.0, 1.0)]);
        let mut last = -1.0;
        for i in 0..=100 {
            let y = rising.sample(i as f32 / 100.0);
            assert!(y >= last, "rising data stays rising");
            last = y;
        }
    }

    #[test]
    fn its_beziers_draw_the_same_curve() {
        let c = curve(&[(0.0, 0.1), (0.4, 0.8), (1.0, 0.5)]);
        let mut from = c.points()[0];
        for [c1, c2, to] in c.beziers() {
            let t: f32 = 0.5;
            let u = 1.0 - t;
            let bx = u * u * u * from.x
                + 3.0 * u * u * t * c1.x
                + 3.0 * u * t * t * c2.x
                + t * t * t * to.x;
            let by = u * u * u * from.y
                + 3.0 * u * u * t * c1.y
                + 3.0 * u * t * t * c2.y
                + t * t * t * to.y;
            assert!((c.sample(bx) - by).abs() < 1e-5);
            from = to;
        }
    }

    #[test]
    fn points_keep_their_order_and_ends() {
        let mut c = curve(&[(0.2, 0.3), (0.5, 0.5), (0.9, 0.6)]);
        assert_eq!(c.points()[0].x, 0.0, "the first is moved to the start");
        assert_eq!(c.points()[2].x, 1.0, "the last to the end");
        assert!(c.move_point(1, CurvePoint::new(2.0, 2.0)));
        assert_eq!(c.points()[1], CurvePoint::new(1.0 - MIN_GAP, 1.0));
        assert!(c.move_point(0, CurvePoint::new(0.5, 0.0)));
        assert_eq!(
            c.points()[0],
            CurvePoint::new(0.0, 0.0),
            "an end moves only up and down"
        );
        assert_eq!(
            c.add(CurvePoint::new(0.995, 0.1)),
            None,
            "too near a neighbour"
        );
        assert_eq!(c.add(CurvePoint::new(0.5, 0.2)), Some(1));
        assert!(!c.remove(0) && c.remove(1));
        assert_eq!(MonotoneCurve::new([]).points().len(), 2);
        assert_eq!(
            MonotoneCurve::new([CurvePoint::new(0.4, 0.3)]).sample(0.9),
            0.3
        );
    }
}
