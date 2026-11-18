//! The [`GradientEditor`] — a colour ramp edited by dragging its stops.
//!
//! The editor draws the ramp along a bar, over a checkerboard where it is
//! clear, with a handle under the bar for each stop. A press on a handle
//! picks its stop up and a drag carries it along the bar with the pointer,
//! past its neighbours if it goes that far; a press on the bar away from the
//! handles adds a stop there, coloured as the ramp is at that point, and
//! carries it on. A stop dragged well above or below the editor comes off
//! the ramp, drawn faded under the pointer: let go there, it is removed,
//! brought back, it goes back on. The ramp keeps at least
//! [`min_stops`](GradientEditor::min_stops) stops and at most
//! [`max_stops`](GradientEditor::max_stops).
//!
//! Each stop is a Tab stop of its own, in order along the ramp; the stop
//! with the focus is the selected one, ringed. The arrows move it a
//! hundredth of the way along, a tenth with Shift, Home and End to the ends;
//! Delete or Backspace removes it, Insert or `+` adds a stop halfway to the
//! next. The editor does not pick colours itself: an application pairs it
//! with a colour picker, setting the selected stop's colour through
//! [`GradientEditorHandle::set_color`] as [`on_select`](GradientEditor::on_select)
//! tells it which stop is selected.
//!
//! Each change fires [`on_change`](GradientEditor::on_change) with the stops
//! in order along the ramp.
//!
//! Semantics: a group named by its label, holding a slider for each stop,
//! named by its place and colour, its value its position in percent.
//!
//! Invalidation: a change redraws the editor's live drawing (`PAINT` of one
//! node), moves the marks standing for the stops (`TRANSFORM`) and updates
//! their semantic state; the checkerboard redraws only on a resize.
//!
//! ```
//! use viso_editors::{GradientStop, gradient_editor};
//! use viso_ui::{BindingTable, BuildCx, NodeStore, Rgba, SemanticProjector, StateStore, TextEdits, VirtualLists};
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! let ramp = gradient_editor("Fill")
//!     .stops([
//!         GradientStop::new(0.0, Rgba::new(1.0, 0.0, 0.0, 1.0)),
//!         GradientStop::new(1.0, Rgba::new(0.0, 0.0, 1.0, 1.0)),
//!     ])
//!     .on_change(|_ev, stops| {
//!         let _ = stops;
//!     })
//!     .build(&mut cx);
//! assert_eq!(ramp.stops(&cx).len(), 2);
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use viso_render::{
    ExtendMode, Gradient, GradientKind, GradientStop as RampStop, InterpolationSpace, Quad,
    QuadBatch,
};
use viso_ui::color_plane::{format_hex, rgba32};
use viso_ui::{
    BuildCx, Component, Controls, EventCx, FocusChange, Key, Length, NodeStore, Point, Primitive,
    Rect, Rgba, Role, SemanticState, Semantics, Sizing, StateWriter, StructureCx, Vec2,
};

use crate::canvas::{
    Callback, Canvas, CanvasSpec, EditorColors, Gesture, Ink, callback, faded, gesture, nudge,
    raise,
};

/// What runs with the stops at each change.
type OnChange = Callback<dyn FnMut(&mut EventCx<'_>, &[GradientStop])>;
/// What runs with the selected stop.
type OnSelect = Callback<dyn FnMut(&mut EventCx<'_>, Option<usize>)>;

/// A colour at a place along a ramp.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientStop {
    /// How far along the ramp, `0` to `1`.
    pub at: f32,
    /// Its colour, straight linear RGBA.
    pub color: Rgba,
}

impl GradientStop {
    /// `color` at `at` along the ramp.
    pub const fn new(at: f32, color: Rgba) -> GradientStop {
        GradientStop { at, color }
    }
}

/// The colour ramp `stops` — in order along it — shows at `at`: the
/// nearest stop's colour past either end, and between two stops a mix of
/// theirs in linear light, as the ramp is drawn. Transparent for no stops.
pub fn sample_gradient(stops: &[GradientStop], at: f32) -> Rgba {
    let (Some(first), Some(last)) = (stops.first(), stops.last()) else {
        return Rgba::TRANSPARENT;
    };
    if at <= first.at {
        return first.color;
    }
    if at >= last.at {
        return last.color;
    }
    let next = stops
        .iter()
        .position(|s| s.at > at)
        .unwrap_or(stops.len() - 1);
    let (a, b) = (stops[next - 1], stops[next]);
    let span = b.at - a.at;
    let t = if span > 0.0 { (at - a.at) / span } else { 1.0 };
    let mix = |x: f32, y: f32| x + (y - x) * t;
    Rgba::new(
        mix(a.color.r, b.color.r),
        mix(a.color.g, b.color.g),
        mix(a.color.b, b.color.b),
        mix(a.color.a, b.color.a),
    )
}

/// How a [`GradientEditor`] looks.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GradientEditorStyle {
    /// Its size within its parent; a `Fit` axis takes 280 across, 56 down.
    pub size: Sizing,
    /// The colours it draws with.
    pub colors: EditorColors,
    /// The light and dark squares of the checkerboard under clear colour.
    pub checker: (Rgba, Rgba),
}

impl Default for GradientEditorStyle {
    fn default() -> Self {
        GradientEditorStyle {
            size: Sizing {
                width: Length::Fit,
                height: Length::Fit,
            },
            colors: EditorColors::default(),
            checker: (Rgba::new(1.0, 1.0, 1.0, 1.0), Rgba::new(0.8, 0.8, 0.8, 1.0)),
        }
    }
}

/// A colour ramp edited by dragging its stops. Construct one with
/// [`gradient_editor`].
pub struct GradientEditor {
    label: String,
    stop_label: String,
    stops: Vec<GradientStop>,
    min: usize,
    max: usize,
    style: GradientEditorStyle,
    on_change: OnChange,
    on_select: OnSelect,
    handle: Option<GradientEditorHandle>,
}

/// A gradient editor named `label`, from opaque black to white.
pub fn gradient_editor(label: impl Into<String>) -> GradientEditor {
    GradientEditor {
        label: label.into(),
        stop_label: "Stop".to_owned(),
        stops: vec![
            GradientStop::new(0.0, Rgba::new(0.0, 0.0, 0.0, 1.0)),
            GradientStop::new(1.0, Rgba::new(1.0, 1.0, 1.0, 1.0)),
        ],
        min: 2,
        max: 16,
        style: GradientEditorStyle::default(),
        on_change: callback(),
        on_select: callback(),
        handle: None,
    }
}

/// `stops` within the ramp and in order along it.
fn ordered(stops: impl IntoIterator<Item = GradientStop>) -> Vec<GradientStop> {
    let mut stops: Vec<GradientStop> = stops
        .into_iter()
        .map(|s| GradientStop::new(clamp01(s.at), s.color))
        .collect();
    stops.sort_by(|a, b| a.at.total_cmp(&b.at));
    stops
}

fn clamp01(v: f32) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) }
}

impl GradientEditor {
    /// Start with `stops`, put in order along the ramp.
    pub fn stops(mut self, stops: impl IntoIterator<Item = GradientStop>) -> Self {
        self.stops = ordered(stops);
        self
    }

    /// Keep at least `n` stops (default two, the least is one).
    pub fn min_stops(mut self, n: usize) -> Self {
        self.min = n.max(1);
        self
    }

    /// Hold at most `n` stops (default sixteen).
    pub fn max_stops(mut self, n: usize) -> Self {
        self.max = n.max(1);
        self
    }

    /// Name each stop for assistive technology `"{label} {n}"` (default
    /// "Stop").
    pub fn stop_label(mut self, label: impl Into<String>) -> Self {
        self.stop_label = label.into();
        self
    }

    /// Run `handler` with the stops, in order, at each change.
    pub fn on_change(
        self,
        handler: impl FnMut(&mut EventCx<'_>, &[GradientStop]) + 'static,
    ) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Run `handler` with the selected stop's place along the ramp, or none,
    /// whenever another is selected.
    pub fn on_select(self, handler: impl FnMut(&mut EventCx<'_>, Option<usize>) + 'static) -> Self {
        *self.on_select.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Replace the whole [`GradientEditorStyle`].
    pub fn style(mut self, style: GradientEditorStyle) -> Self {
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
    pub fn handle(mut self, handle: GradientEditorHandle) -> Self {
        self.handle = Some(handle);
        self
    }

    /// Build the editor into `cx` and return its handle.
    pub fn build(mut self, cx: &mut BuildCx<'_>) -> GradientEditorHandle {
        let handle = *self.handle.get_or_insert_with(|| cx.handle());
        Component::build(&self, cx);
        handle
    }
}

/// How far in from each end the ramp starts: half a handle and a little.
const PAD: f32 = 10.0;
/// The room above the bar.
const TOP: f32 = 4.0;
/// The room under the bar the handles sit in.
const ZONE: f32 = 24.0;
/// A handle's radius.
const R: f32 = 7.0;
/// How far across from a handle a press still picks it up.
const HIT: f32 = 10.0;
/// How far past the editor's top or bottom a dragged stop comes off.
const OFF: f32 = 28.0;
/// The side of a checkerboard square.
const CHECK: f32 = 6.0;

/// Where the parts of an editor of a size lie.
#[derive(Debug, Clone, Copy)]
struct Lay {
    bar: Rect,
    handle_y: f32,
}

impl Lay {
    fn of(size: Vec2) -> Lay {
        let bar = Rect::new(
            PAD,
            TOP,
            (size.x - 2.0 * PAD).max(1.0),
            (size.y - TOP - ZONE).max(8.0),
        );
        Lay {
            bar,
            handle_y: bar.max_y() + ZONE * 0.5,
        }
    }

    /// The x of `t` along the ramp.
    fn x(&self, t: f32) -> f32 {
        self.bar.x + self.bar.w * t
    }

    /// How far along the ramp `x` is, held to it.
    fn t(&self, x: f32) -> f32 {
        clamp01((x - self.bar.x) / self.bar.w)
    }
}

/// A stop being dragged.
#[derive(Debug, Clone, Copy)]
struct Drag {
    /// Its place among the stops, or where it goes back on.
    index: usize,
    /// How far right of its handle's centre it was picked up.
    grab: f32,
    /// Where the pointer is.
    at: Vec2,
    /// The stop, while it is off the ramp.
    detached: Option<GradientStop>,
}

#[derive(Debug)]
struct Model {
    stops: Vec<GradientStop>,
    selected: Option<usize>,
    drag: Option<Drag>,
    /// The mark the next redraw gives the focus to, and whether the keyboard
    /// moved it.
    focus_to: Option<(usize, bool)>,
}

/// Inserts `stop` in order and returns its place.
fn insert(stops: &mut Vec<GradientStop>, stop: GradientStop) -> usize {
    let at = stops
        .iter()
        .position(|s| s.at > stop.at)
        .unwrap_or(stops.len());
    stops.insert(at, stop);
    at
}

/// Moves stop `i` to its place in order, returning it.
fn resort(stops: &mut [GradientStop], mut i: usize) -> usize {
    while i > 0 && stops[i - 1].at > stops[i].at {
        stops.swap(i - 1, i);
        i -= 1;
    }
    while i + 1 < stops.len() && stops[i + 1].at < stops[i].at {
        stops.swap(i, i + 1);
        i += 1;
    }
    i
}

/// What a built editor's handlers and its handle share.
struct Parts {
    canvas: Canvas,
    model: RefCell<Model>,
    min: usize,
    max: usize,
    style: GradientEditorStyle,
    stop_label: String,
    /// The still layer's ink and the live layer's.
    ink: RefCell<[Ink; 2]>,
    /// The colour each mark's semantics names, as last set.
    named: RefCell<Vec<Option<u32>>>,
    /// The stops as last reported, lent to `on_change`.
    out: RefCell<Vec<GradientStop>>,
    on_change: OnChange,
    on_select: OnSelect,
}

impl Parts {
    fn size(&self, w: &mut dyn StateWriter) -> Vec2 {
        let f = |w: &mut dyn StateWriter, id| match w.read(id) {
            Some(viso_ui::StateValue::Float(v)) => v,
            _ => 0.0,
        };
        Vec2::new(f(w, self.canvas.width), f(w, self.canvas.height))
    }

    /// Tells `on_change` the stops, and `on_select` the selection when it
    /// is no longer `was`.
    fn report(&self, ev: &mut EventCx<'_>, changed: bool, was: Option<usize>) {
        let selected = {
            let m = self.model.borrow();
            if changed {
                let mut out = self.out.borrow_mut();
                out.clear();
                out.extend_from_slice(&m.stops);
            }
            m.selected
        };
        if changed && let Some(f) = self.on_change.borrow_mut().as_mut() {
            f(ev, &self.out.borrow());
        }
        if selected != was
            && let Some(f) = self.on_select.borrow_mut().as_mut()
        {
            f(ev, selected);
        }
    }

    fn pointer(&self, ev: &mut EventCx<'_>) {
        let root = self.canvas.root.id();
        let Some((g, at, _)) = gesture(ev, root) else {
            return;
        };
        let size = self.size(ev);
        let lay = Lay::of(size);
        let was = self.model.borrow().selected;
        let changed = match g {
            Gesture::Press => {
                let mut m = self.model.borrow_mut();
                let near = m
                    .stops
                    .iter()
                    .enumerate()
                    .map(|(i, s)| (i, (lay.x(s.at) - at.x).abs()))
                    .filter(|&(_, d)| d <= HIT)
                    .min_by(|a, b| a.1.total_cmp(&b.1));
                let on_handles = at.y >= lay.bar.max_y() - 2.0;
                let picked = near
                    .filter(|&(_, d)| on_handles || d <= 3.0)
                    .map(|(i, _)| i);
                let (index, added) = match picked {
                    Some(i) => (i, false),
                    None => {
                        let along = at.x >= lay.bar.x - R && at.x <= lay.bar.max_x() + R;
                        if !along || at.y > lay.bar.max_y() + ZONE || m.stops.len() >= self.max {
                            return;
                        }
                        let t = lay.t(at.x);
                        let color = sample_gradient(&m.stops, t);
                        (insert(&mut m.stops, GradientStop::new(t, color)), true)
                    }
                };
                let grab = at.x - lay.x(m.stops[index].at);
                m.drag = Some(Drag {
                    index,
                    grab,
                    at,
                    detached: None,
                });
                m.selected = Some(index);
                m.focus_to = Some((index, false));
                ev.capture_pointer(root);
                added
            }
            Gesture::Drag => {
                let mut m = self.model.borrow_mut();
                let Some(mut d) = m.drag.take() else {
                    return;
                };
                d.at = at;
                let off = at.y < -OFF || at.y > size.y + OFF;
                let t = lay.t(at.x - d.grab);
                let mut changed = false;
                if off {
                    if d.detached.is_none() && m.stops.len() > self.min {
                        d.detached = Some(m.stops.remove(d.index));
                        m.selected = None;
                        changed = true;
                    }
                } else if let Some(mut stop) = d.detached.take() {
                    stop.at = t;
                    d.index = insert(&mut m.stops, stop);
                    m.selected = Some(d.index);
                    m.focus_to = Some((d.index, false));
                    changed = true;
                } else if m.stops[d.index].at != t {
                    m.stops[d.index].at = t;
                    let i = resort(&mut m.stops, d.index);
                    if i != d.index {
                        d.index = i;
                        m.selected = Some(i);
                        m.focus_to = Some((i, false));
                    }
                    changed = true;
                }
                m.drag = Some(d);
                changed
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
        self.report(ev, changed, was);
    }

    fn key(&self, ev: &mut EventCx<'_>) {
        let Some(k) = ev.key().copied().filter(|k| k.pressed) else {
            return;
        };
        let Some(i) = ev.focused().and_then(|n| self.canvas.mark_of(n)) else {
            return;
        };
        let was = self.model.borrow().selected;
        let mut m = self.model.borrow_mut();
        if i >= m.stops.len() || m.drag.is_some() {
            return;
        }
        let step = nudge(k.modifiers);
        let to = match k.key {
            Key::Left => Some(m.stops[i].at - step),
            Key::Right => Some(m.stops[i].at + step),
            Key::Home => Some(0.0),
            Key::End => Some(1.0),
            _ => None,
        };
        let focus = if let Some(to) = to {
            m.stops[i].at = clamp01(to);
            resort(&mut m.stops, i)
        } else if matches!(k.key, Key::Delete | Key::Backspace) {
            if m.stops.len() <= self.min {
                return;
            }
            m.stops.remove(i);
            i.min(m.stops.len() - 1)
        } else if k.key == Key::Insert || k.logical == Some('+') {
            if m.stops.len() >= self.max {
                return;
            }
            let (a, b) = match (m.stops.get(i), m.stops.get(i + 1)) {
                (Some(a), Some(b)) => (a.at, b.at),
                (Some(a), None) if i > 0 => (m.stops[i - 1].at, a.at),
                (Some(a), None) => (a.at, if a.at < 0.5 { 1.0 } else { 0.0 }),
                _ => return,
            };
            let t = (a + b) * 0.5;
            let color = sample_gradient(&m.stops, t);
            insert(&mut m.stops, GradientStop::new(t, color))
        } else {
            return;
        };
        m.selected = Some(focus);
        m.focus_to = (focus != i || to.is_none()).then_some((focus, true));
        drop(m);
        ev.stop_propagation();
        raise(ev, self.canvas.redraw);
        self.report(ev, true, was);
    }

    /// Selects the stop of mark `i` as it gains the focus.
    fn focus(&self, ev: &mut EventCx<'_>, i: usize, change: FocusChange) {
        let was = {
            let mut m = self.model.borrow_mut();
            let was = m.selected;
            if change == FocusChange::Gained && i < m.stops.len() && m.drag.is_none() {
                m.selected = Some(i);
            }
            was
        };
        raise(ev, self.canvas.redraw);
        self.report(ev, false, was);
    }

    fn draw(&self, s: &mut StructureCx<'_>, size: Vec2, resized: bool) {
        let colors = self.style.colors.resolved(s.store);
        let lay = Lay::of(size);
        let mut ink = self.ink.borrow_mut();
        let [still, live] = &mut *ink;
        if resized {
            checker(lay.bar, self.style.checker, s.store, still);
            still.show(s.store, self.canvas.layers[0], size);
        }
        let mut m = self.model.borrow_mut();
        let focused = s.store.focused().and_then(|n| self.canvas.mark_of(n));
        match m.stops.as_slice() {
            [] => {}
            [one] => live.quad(lay.bar, one.color, 0.0, (0.0, Rgba::TRANSPARENT)),
            stops => live.push(Primitive::Gradient(Gradient {
                rect: lay.bar,
                kind: GradientKind::Linear,
                extend: ExtendMode::Clamp,
                p0: Point::new(lay.bar.x, lay.bar.y),
                p1: Point::new(lay.bar.max_x(), lay.bar.y),
                stops: stops
                    .iter()
                    .map(|s| RampStop {
                        offset: s.at,
                        color: s.color,
                    })
                    .collect(),
                interp: InterpolationSpace::LinearRgb,
                mask: None,
            })),
        }
        live.quad(lay.bar, Rgba::TRANSPARENT, 0.0, (1.0, colors.grid));
        for (i, stop) in m.stops.iter().enumerate() {
            let at = Vec2::new(lay.x(stop.at), lay.handle_y);
            let stem = Rect::new(at.x - 1.0, lay.bar.max_y(), 2.0, at.y - R - lay.bar.max_y());
            let selected = m.selected == Some(i);
            let stem_color = if selected { colors.accent } else { colors.grid };
            live.quad(stem, stem_color, 0.0, (0.0, Rgba::TRANSPARENT));
            handle(live, at, stop.color, &colors, selected, focused == Some(i));
        }
        if let Some(Drag {
            at,
            grab,
            detached: Some(stop),
            ..
        }) = m.drag
        {
            let at = Vec2::new(at.x - grab, at.y);
            live.disc(
                at,
                R + 1.0,
                faded(colors.grid, 0.5),
                (0.0, Rgba::TRANSPARENT),
            );
            live.disc(
                at,
                R,
                faded(stop.color, 0.4),
                (2.0, faded(colors.handle, 0.5)),
            );
        }
        live.show(s.store, self.canvas.layers[1], size);

        let mut named = self.named.borrow_mut();
        for (i, &mark) in self.canvas.marks.iter().enumerate() {
            let stop = m.stops.get(i);
            let at = stop.map(|s| Vec2::new(lay.x(s.at), lay.handle_y));
            self.canvas.place_mark(s.store, i, at);
            let Some(stop) = stop else {
                named[i] = None;
                continue;
            };
            let key = rgba32(stop.color);
            if named[i] != Some(key) {
                named[i] = Some(key);
                let label = format!(
                    "{} {}, {}",
                    self.stop_label,
                    i + 1,
                    format_hex(stop.color, true)
                );
                s.store
                    .set_semantics(mark, Semantics::role(Role::Slider).with_label(label));
            }
            let state = SemanticState::slider(stop.at * 100.0, 0.0, 100.0)
                .with_position(i as u32 + 1, m.stops.len() as u32);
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

/// A stop's handle at `at` in `color`: a face ringed in a hairline, the
/// colour on it, and an accent ring round it when selected — the focus
/// ring's colour when it has the focus.
fn handle(
    ink: &mut Ink,
    at: Vec2,
    color: Rgba,
    colors: &EditorColors,
    selected: bool,
    focused: bool,
) {
    if selected {
        let ring = if focused { colors.focus } else { colors.accent };
        ink.ring(at, R + 4.0, 2.0, ring);
    }
    ink.disc(at, R + 1.0, colors.grid, (0.0, Rgba::TRANSPARENT));
    ink.disc(at, R, colors.handle, (0.0, Rgba::TRANSPARENT));
    ink.disc(at, R - 2.0, color, (0.0, Rgba::TRANSPARENT));
}

/// A checkerboard of `colors` filling `rect`, one batch of quads.
fn checker(rect: Rect, colors: (Rgba, Rgba), store: &NodeStore, ink: &mut Ink) {
    let p = store.palette();
    let (light, dark) = (p.resolve(colors.0), p.resolve(colors.1));
    let (cols, rows) = (
        (rect.w / CHECK).ceil() as usize,
        (rect.h / CHECK).ceil() as usize,
    );
    let mut quads = Vec::with_capacity(cols * rows / 2 + 2);
    quads.push(Quad {
        rect,
        color: light,
        radius: 0.0,
        border: viso_render::Border::NONE,
    });
    for row in 0..rows {
        for col in (row % 2..cols).step_by(2) {
            let x = rect.x + col as f32 * CHECK;
            let y = rect.y + row as f32 * CHECK;
            quads.push(Quad {
                rect: Rect::new(
                    x,
                    y,
                    CHECK.min(rect.max_x() - x),
                    CHECK.min(rect.max_y() - y),
                ),
                color: dark,
                radius: 0.0,
                border: viso_render::Border::NONE,
            });
        }
    }
    ink.push(Primitive::Quads(QuadBatch::new(quads)));
}

impl Component for GradientEditor {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let canvas = Canvas::build(
            cx,
            CanvasSpec {
                size: self.style.size,
                natural: Vec2::new(280.0, 56.0),
                layers: 2,
                marks: self.max,
                mark: Vec2::new(2.0 * R + 6.0, 2.0 * R + 6.0),
                focusable: true,
            },
        );
        let root = canvas.root;
        cx.semantics(
            root,
            Semantics::role(Role::Group).with_label(self.label.clone()),
        );
        let mut stops = self.stops.clone();
        stops.truncate(self.max);
        let parts = Rc::new(Parts {
            canvas: canvas.clone(),
            model: RefCell::new(Model {
                stops,
                selected: None,
                drag: None,
                focus_to: None,
            }),
            min: self.min.min(self.max),
            max: self.max,
            style: self.style,
            stop_label: self.stop_label.clone(),
            ink: RefCell::new(Default::default()),
            named: RefCell::new(vec![None; self.max]),
            out: RefCell::new(Vec::new()),
            on_change: Rc::clone(&self.on_change),
            on_select: Rc::clone(&self.on_select),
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
    /// A handle an application keeps to read a built gradient editor's stops
    /// and set them, and to colour its selected stop.
    ///
    /// `Copy`, an id alone: `build` returns it, or mint one first with
    /// [`BuildCx::handle`] for closures declared before the editor. Once the
    /// editor is gone, reads find nothing and writes do nothing. Writes do
    /// not fire `on_change`.
    pub struct GradientEditorHandle;
}

impl GradientEditorHandle {
    /// The stops, in order along the ramp.
    pub fn stops(self, cx: &impl Controls) -> Vec<GradientStop> {
        cx.control::<Parts>(self.0)
            .map(|p| p.model.borrow().stops.clone())
            .unwrap_or_default()
    }

    /// The selected stop's place along the ramp, if one is.
    pub fn selected(self, cx: &impl Controls) -> Option<usize> {
        cx.control::<Parts>(self.0)?.model.borrow().selected
    }

    /// Show `stops` in place of the editor's, put in order and held to as
    /// many as it holds; a drag under way is dropped.
    pub fn set_stops(self, w: &mut dyn StateWriter, stops: impl IntoIterator<Item = GradientStop>) {
        let Some(p) = w.controls().get::<Parts>(self.0) else {
            return;
        };
        {
            let mut m = p.model.borrow_mut();
            m.stops = ordered(stops);
            m.stops.truncate(p.max);
            m.drag = None;
            m.selected = m.selected.filter(|&i| i < m.stops.len());
        }
        raise(w, p.canvas.redraw);
    }

    /// Colour stop `index` `color`.
    pub fn set_color(self, w: &mut dyn StateWriter, index: usize, color: Rgba) {
        let Some(p) = w.controls().get::<Parts>(self.0) else {
            return;
        };
        if let Some(stop) = p.model.borrow_mut().stops.get_mut(index) {
            stop.color = color;
        } else {
            return;
        }
        raise(w, p.canvas.redraw);
    }

    /// Select stop `index`, or none.
    pub fn select(self, w: &mut dyn StateWriter, index: Option<usize>) {
        let Some(p) = w.controls().get::<Parts>(self.0) else {
            return;
        };
        {
            let mut m = p.model.borrow_mut();
            m.selected = index.filter(|&i| i < m.stops.len());
        }
        raise(w, p.canvas.redraw);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Rgba = Rgba::new(1.0, 0.0, 0.0, 1.0);
    const BLUE: Rgba = Rgba::new(0.0, 0.0, 1.0, 1.0);

    #[test]
    fn a_ramp_samples_its_ends_and_mixes_between() {
        let stops = [GradientStop::new(0.25, RED), GradientStop::new(0.75, BLUE)];
        assert_eq!(sample_gradient(&stops, 0.0), RED);
        assert_eq!(sample_gradient(&stops, 1.0), BLUE);
        let mid = sample_gradient(&stops, 0.5);
        assert_eq!((mid.r, mid.b), (0.5, 0.5));
        assert_eq!(sample_gradient(&[], 0.5), Rgba::TRANSPARENT);
    }

    #[test]
    fn stops_keep_their_order_as_they_move() {
        let mut stops = ordered([
            GradientStop::new(0.9, BLUE),
            GradientStop::new(0.1, RED),
            GradientStop::new(1.4, RED),
        ]);
        assert_eq!(
            stops.iter().map(|s| s.at).collect::<Vec<_>>(),
            [0.1, 0.9, 1.0]
        );
        stops[0].at = 0.95;
        assert_eq!(resort(&mut stops, 0), 1);
        assert_eq!(insert(&mut stops, GradientStop::new(0.5, RED)), 0);
    }

    #[test]
    fn the_bar_lies_between_the_handles_room() {
        let lay = Lay::of(Vec2::new(280.0, 56.0));
        assert_eq!(lay.x(0.0), PAD);
        assert_eq!(lay.x(1.0), 280.0 - PAD);
        assert_eq!(lay.t(0.0), 0.0);
        assert!(lay.handle_y > lay.bar.max_y());
    }
}
