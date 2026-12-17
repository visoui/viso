//! The [`RangeSlider`] control — a stretch of `min..=max` picked between
//! two thumbs on one track.
//!
//! It draws through one [`crate::slider`] node, the stretch between its
//! thumbs filled. A press on the track jumps the nearer thumb there, one on
//! a thumb picks it up, and a drag carries it; the thumbs do not pass each
//! other, and stay [`min_gap`](RangeSlider::min_gap) apart. Each thumb is a
//! Tab stop of its own: the arrows step it (by `step`, or a hundredth of the
//! range), Page Up/Down by ten steps, Home and End to the bounds it may
//! reach. Each change fires `on_change` once with both bounds.
//!
//! Semantics: a group named by its label holding two sliders, its lower and
//! upper thumbs, each named and announcing its value in the range; the
//! focused thumb is ringed on the track.
//!
//! Invalidation: the bounds live in two reactive cells, which tell the node
//! where its thumbs stand: a `PAINT` of that node alone each frame they
//! move, and its semantics. The `RangeSlider` widget and the view's
//! `RangeSlider` node both build it ([`RangeSliderParts`]).
//!
//! ```
//! use viso_ui::range_slider::range_slider;
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let price = range_slider("Price").range(0.0, 500.0).step(10.0).min_gap(50.0).values(100.0, 300.0);
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! price.build(&mut cx);
//! ```

use std::cell::RefCell;
use std::rc::Rc;

use crate::part_writes::PartWrites;
use crate::slider::{
    SLIDER_SIZE, Slide, Slider as SliderMark, SliderInput, SliderRange, SliderShape, SliderStyle,
    Thumb, slider_input,
};
use crate::{
    Axis, BoxStyle, BuildCx, Component, Content, DispatchPhase, EventCx, FocusChange, Haptic,
    LeafStyle, Length, NodeId, Role, SemanticState, Semantics, Sizing, StackStyle, StateId,
    StateValue, StructureCx,
};

/// What runs with a range slider's new bounds.
type SharedRange = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, f32, f32)>>>>;

/// The number a cell holds, `or` for any other value.
fn float(value: Option<StateValue>, or: f64) -> f64 {
    match value {
        Some(StateValue::Int(n)) => f64::from(n),
        Some(StateValue::Float(x)) => f64::from(x),
        _ => or,
    }
}

/// `x` for a cell holding `held`: rounded for an `Int` cell, else a `Float`.
fn float_like(held: Option<StateValue>, x: f64) -> StateValue {
    match held {
        Some(StateValue::Int(_)) => StateValue::Int(x.round() as i32),
        _ => StateValue::Float(x as f32),
    }
}

/// The marks a slider over `grid` draws when asked to.
fn marks_of(asked: bool, grid: &SliderRange) -> u32 {
    if asked { grid.steps() } else { 0 }
}

/// The slider drawn for `shape` in `style`, at `value`.
fn mark(shape: SliderShape, style: &SliderStyle, value: f32) -> SliderMark {
    SliderMark::new(shape, style.track, style.fill, style.thumb, value)
}

/// `size`, its `Fit` axes taking a range slider's own size: a range's
/// thumbs size it no further.
fn sized(size: Sizing, axis: Axis) -> Sizing {
    let own = match axis {
        Axis::Row => SLIDER_SIZE,
        Axis::Column => crate::Vec2::new(SLIDER_SIZE.y, SLIDER_SIZE.x),
    };
    let fit = |l: Length, v: f32| match l {
        Length::Fit => Length::Fixed(v),
        l => l,
    };
    Sizing {
        width: fit(size.width, own.x),
        height: fit(size.height, own.y),
    }
}

/// A stretch of `min..=max` picked between two thumbs. Construct one with
/// [`range_slider`].
pub struct RangeSlider {
    label: String,
    labels: [String; 2],
    axis: Axis,
    min: f32,
    max: f32,
    step: f32,
    values: (f32, f32),
    min_gap: f32,
    marks: bool,
    cells: Option<(StateId, StateId)>,
    style: SliderStyle,
    on_change: SharedRange,
}

/// A horizontal range slider named `label`, `0` to `1`, continuous, over the
/// whole range.
pub fn range_slider(label: impl Into<String>) -> RangeSlider {
    RangeSlider {
        label: label.into(),
        labels: ["Minimum".to_owned(), "Maximum".to_owned()],
        axis: Axis::Row,
        min: 0.0,
        max: 1.0,
        step: 0.0,
        values: (0.0, 1.0),
        min_gap: 0.0,
        marks: false,
        cells: None,
        style: SliderStyle::default(),
        on_change: Rc::new(RefCell::new(None)),
    }
}

impl RangeSlider {
    /// Run `handler` with the new lower and upper bounds at each change.
    pub fn on_change(self, handler: impl FnMut(&mut EventCx<'_>, f32, f32) + 'static) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Pick from `min` to `max`.
    pub fn range(mut self, min: f32, max: f32) -> Self {
        self.min = min;
        self.max = max;
        self
    }

    /// Keep both bounds on a grid of `step` from `min`.
    pub fn step(mut self, step: f32) -> Self {
        self.step = step.max(0.0);
        self
    }

    /// Start with the stretch from `low` to `high` (default: the whole
    /// range).
    pub fn values(mut self, low: f32, high: f32) -> Self {
        self.values = (low.min(high), high.max(low));
        self
    }

    /// Keep the thumbs at least `gap` apart.
    pub fn min_gap(mut self, gap: f32) -> Self {
        self.min_gap = gap.max(0.0);
        self
    }

    /// The bounds it starts with.
    pub fn bounds(&self) -> (f32, f32) {
        self.values
    }

    /// Name the lower and upper thumbs for assistive technology (default
    /// "Minimum" and "Maximum").
    pub fn thumb_labels(mut self, low: impl Into<String>, high: impl Into<String>) -> Self {
        self.labels = [low.into(), high.into()];
        self
    }

    /// Mark each step on the track, where there is room.
    pub fn marks(mut self, marks: bool) -> Self {
        self.marks = marks;
        self
    }

    /// Run up the screen rather than across.
    pub fn vertical(mut self) -> Self {
        self.axis = Axis::Column;
        self
    }

    /// Keep the bounds in float cells `low` and `high`, which it shows and
    /// writes, rather than cells of its own.
    pub fn bind(mut self, low: StateId, high: StateId) -> Self {
        self.cells = Some((low, high));
        self
    }

    /// Replace the whole [`SliderStyle`].
    pub fn style(mut self, style: SliderStyle) -> Self {
        self.style = style;
        self
    }

    /// Set its size within its parent (default: 160 by 24 along its axis).
    pub fn size(mut self, size: Sizing) -> Self {
        self.style.size = size;
        self
    }
}

/// A built range slider's parts: its track and the cells its bounds live in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RangeSliderParts {
    track: NodeId,
    low: StateId,
    high: StateId,
}

impl RangeSliderParts {
    /// The track, the node its thumbs draw on.
    pub fn root(&self) -> NodeId {
        self.track
    }

    /// The bounds it holds.
    pub fn bounds(&self, s: &dyn PartWrites) -> (f32, f32) {
        (
            float(s.get(self.low), 0.0) as f32,
            float(s.get(self.high), 0.0) as f32,
        )
    }

    /// Show `low` to `high`, written from outside: no report.
    pub fn set_bounds(&self, s: &mut StructureCx<'_>, low: f32, high: f32) {
        let (low, high) = (low.min(high), high.max(low));
        for (cell, v) in [(self.low, low), (self.high, high)] {
            let value = float_like(s.states.get(cell), f64::from(v));
            if s.states.get(cell) != Some(value) {
                s.states.set(cell, value);
            }
        }
    }
}

impl Component for RangeSlider {
    fn build(&self, cx: &mut BuildCx<'_>) {
        self.build_parts(cx);
    }
}

impl RangeSlider {
    /// Builds the range slider, returning its parts.
    pub fn build_parts(&self, cx: &mut BuildCx<'_>) -> RangeSliderParts {
        let grid = SliderRange::new(
            f64::from(self.min),
            f64::from(self.max),
            Some(f64::from(self.step)),
        );
        let (low0, high0) = (
            grid.snap(f64::from(self.values.0)),
            grid.snap(f64::from(self.values.1)),
        );
        let (low, high) = self.cells.unwrap_or_else(|| {
            (
                cx.state(StateValue::Float(low0 as f32)),
                cx.state(StateValue::Float(high0 as f32)),
            )
        });
        let cells = [low, high];
        let gap = f64::from(self.min_gap);
        let style = self.style;
        let (axis, steps) = (self.axis, marks_of(self.marks, &grid));
        let mut thumbs = [None, None];
        let track = cx.stack(
            StackStyle {
                size: sized(self.style.size, self.axis),
                ..StackStyle::default()
            },
            |cx| {
                for (i, slot) in thumbs.iter_mut().enumerate() {
                    let leaf = cx.leaf(LeafStyle {
                        size: Sizing::fill(),
                        style: BoxStyle::NONE,
                    });
                    *slot = Some(leaf);
                    cx.focusable(leaf, true);
                    cx.focus_ring(leaf, false);
                    cx.semantics(
                        leaf,
                        Semantics::role(Role::Slider).with_label(self.labels[i].clone()),
                    );
                    let (min, max, cell) = (self.min, self.max, cells[i]);
                    cx.bind_semantic_state(leaf, move |cx| {
                        SemanticState::slider(float(cx.get(cell), f64::from(min)) as f32, min, max)
                    });
                }
            },
        );
        let id = track.id();
        let thumbs = thumbs.map(|t| t.expect("built"));
        let ids = thumbs.map(|t| t.id());
        cx.structure(|s| {
            let at = |c: StateId, or: f64| grid.fraction(float(s.states.get(c), or));
            let slider = mark(SliderShape::Bar(axis), &style, 0.0)
                .with_range(at(low, low0), at(high, high0))
                .with_marks(steps);
            s.store.set_content_payload(id, Content::Slider(slider));
            s.store.add_structure_hook(id, cells, move |s, _| {
                let f = |c: StateId| grid.fraction(float(s.states.get(c), grid.min));
                s.store.show_slider(id, f(low), f(high));
            });
        });
        cx.semantics(
            track,
            Semantics::role(Role::Group).with_label(self.label.clone()),
        );

        // Move `thumb` as `input` asks, reporting the new bounds.
        let respond = {
            let cb = Rc::clone(&self.on_change);
            move |ev: &mut EventCx<'_>, input: SliderInput, thumb: Thumb| {
                let i = match thumb {
                    Thumb::Low => 0,
                    Thumb::High => 1,
                };
                let current = float(ev.get(cells[i]), grid.min);
                let other = float(ev.get(cells[1 - i]), grid.min);
                let Some(next) = input.apply(current, &grid, thumb) else {
                    return;
                };
                // The thumbs do not pass each other, and keep their gap.
                let next = match thumb {
                    Thumb::Low => next.min(other - gap).max(grid.min),
                    Thumb::High => next.max(other + gap).min(grid.max),
                };
                let held = ev.get(cells[i]);
                let value = float_like(held, next);
                if next == current || held == Some(value) {
                    return;
                }
                ev.set(cells[i], value);
                let next = float(Some(value), next);
                if grid.step.is_some() {
                    ev.feedback(Haptic::Selection);
                }
                let (lo, hi) = if i == 0 { (next, other) } else { (other, next) };
                if let Some(f) = cb.borrow_mut().as_mut() {
                    f(ev, lo as f32, hi as f32);
                }
            }
        };
        let respond = Rc::new(respond);
        let pointer = Rc::clone(&respond);
        cx.on_pointer(track, move |ev| {
            if ev.phase() == DispatchPhase::Capture {
                return;
            }
            let Some(input) = slider_input(ev, id, Thumb::High) else {
                return;
            };
            if let Some(thumb) = input.thumb() {
                let i = if thumb == Thumb::Low { 0 } else { 1 };
                if ev.focused() != Some(ids[i]) {
                    ev.request_focus(ids[i]);
                }
                pointer(ev, input, thumb);
            }
        });
        for (i, thumb) in [Thumb::Low, Thumb::High].into_iter().enumerate() {
            let respond = Rc::clone(&respond);
            cx.on_key(thumbs[i], move |ev| {
                if let Some(change) = ev.focus_change() {
                    let focus = (change == FocusChange::Gained).then_some(thumb);
                    if focus.is_some() || ev.slider(id).is_some_and(|s| s.focus == Some(thumb)) {
                        ev.slide(id, Slide::Focus(focus));
                    }
                    return;
                }
                // The keys and the wheel reach the focused thumb.
                if let Some(input) = slider_input(ev, id, thumb) {
                    respond(ev, input, thumb);
                }
            });
        }
        RangeSliderParts {
            track: id,
            low,
            high,
        }
    }
}
