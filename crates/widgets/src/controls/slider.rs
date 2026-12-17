//! The [`Slider`] and [`Knob`](knob) controls — a value picked from
//! `min..=max` along a track or round a knob. The [`RangeSlider`], a
//! stretch of it between two thumbs, is [`viso_ui::range_slider`]'s.
//!
//! Each draws through one [`viso_ui::slider`] node: a bar along its axis —
//! growing to the right, to the left read right to left, or upward when
//! [`vertical`](Slider::vertical) — filled from its start or from its
//! [`origin`](Slider::origin), marked at each step when
//! [`marks`](Slider::marks) asks and there is room; or a knob, a ring open at
//! the bottom round a face pointing at the value. The thumb follows a drag at
//! once and eases to a value set any other way.
//!
//! A press on a bar's track jumps the thumb there, one on the thumb picks it
//! up, and a drag carries it; a knob turns with a drag up or right. Shift
//! held while dragging moves a tenth as far, and a double click puts the
//! value back to its [`default_value`](Slider::default_value). The arrows
//! step (by `step`, or a hundredth of the range), Page Up/Down by ten steps,
//! Home and End to the bounds, and the wheel steps a focused slider under
//! it. Each change fires `on_change` once with the new value, on its step.
//!
//! Semantics: a slider or knob is one focusable [`Role::Slider`] named by its
//! label, announcing its value in its range. A range slider is a group named
//! by its label holding two sliders, its lower and upper thumbs, each a Tab
//! stop of its own; the focused thumb is ringed on the track.
//!
//! Invalidation: a value writes the slider's reactive cell, which tells the
//! node where its thumb stands: a `PAINT` of that node alone each frame it
//! moves, and its semantics.
//!
//! ```
//! use viso_widgets::{knob, range_slider, slider};
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let volume = slider("Volume").range(0.0, 100.0).value(30.0).on_change(|_ev, v| {
//!     let _ = v;
//! });
//! let pan = knob("Pan").range(-1.0, 1.0).origin(0.0);
//! let price = range_slider("Price").range(0.0, 500.0).step(10.0).values(100.0, 300.0);
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! cx.flex(Default::default(), |cx| {
//!     volume.build(cx);
//!     pan.build(cx);
//!     price.build(cx);
//! });
//! ```

use crate::controls::number_cell::{float_like, held_number};
use std::cell::RefCell;
use std::rc::Rc;

pub use viso_ui::range_slider::{RangeSlider, range_slider};
pub use viso_ui::slider::SliderStyle;
use viso_ui::slider::{
    Slider as SliderMark, SliderInput, SliderRange, SliderShape, Thumb, slider_input,
};
use viso_ui::{
    Axis, BuildCx, Component, DispatchPhase, EventCx, Haptic, Role, SemanticState, Semantics,
    Sizing, StateId, StateValue,
};

/// What runs with a slider's new value.
type SharedChange = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, f32)>>>>;

/// A value picked from `min..=max` along a track or round a knob.
/// Construct one with [`slider`] or [`knob`].
pub struct Slider {
    label: String,
    shape: SliderShape,
    min: f32,
    max: f32,
    step: f32,
    value: f32,
    default: Option<f32>,
    origin: Option<f32>,
    marks: bool,
    cell: Option<StateId>,
    style: SliderStyle,
    on_change: SharedChange,
}

/// A horizontal slider named `label`, `0` to `1`, continuous, at `0`.
pub fn slider(label: impl Into<String>) -> Slider {
    Slider {
        label: label.into(),
        shape: SliderShape::Bar(Axis::Row),
        min: 0.0,
        max: 1.0,
        step: 0.0,
        value: 0.0,
        default: None,
        origin: None,
        marks: false,
        cell: None,
        style: SliderStyle::default(),
        on_change: Rc::new(RefCell::new(None)),
    }
}

/// A knob named `label`, `0` to `1`, continuous, at `0`.
pub fn knob(label: impl Into<String>) -> Slider {
    Slider {
        shape: SliderShape::Knob,
        ..slider(label)
    }
}

impl Slider {
    /// Run `handler` with each new value.
    pub fn on_change(self, handler: impl FnMut(&mut EventCx<'_>, f32) + 'static) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }

    /// Pick from `min` to `max`.
    pub fn range(mut self, min: f32, max: f32) -> Self {
        self.min = min;
        self.max = max;
        self
    }

    /// Keep the value on a grid of `step` from `min`; `0` (the default) is
    /// continuous.
    pub fn step(mut self, step: f32) -> Self {
        self.step = step.max(0.0);
        self
    }

    /// Start at `value` (default: `min`).
    pub fn value(mut self, value: f32) -> Self {
        self.value = value;
        self
    }

    /// Go back to `value` on a double click (default: the starting value).
    pub fn default_value(mut self, value: f32) -> Self {
        self.default = Some(value);
        self
    }

    /// Fill from `value` rather than from the start: a balance or a trim
    /// fills either way from its centre.
    pub fn origin(mut self, value: f32) -> Self {
        self.origin = Some(value);
        self
    }

    /// Mark each step on the track, where there is room.
    pub fn marks(mut self, marks: bool) -> Self {
        self.marks = marks;
        self
    }

    /// Run up the screen rather than across; a knob stays a knob.
    pub fn vertical(mut self) -> Self {
        if let SliderShape::Bar(_) = self.shape {
            self.shape = SliderShape::Bar(Axis::Column);
        }
        self
    }

    /// Keep the value in float cell `cell`, which it shows and writes,
    /// rather than a cell of its own.
    pub fn bind(mut self, cell: StateId) -> Self {
        self.cell = Some(cell);
        self
    }

    /// Replace the whole [`SliderStyle`].
    pub fn style(mut self, style: SliderStyle) -> Self {
        self.style = style;
        self
    }

    /// Set its size within its parent (default: its own).
    pub fn size(mut self, size: Sizing) -> Self {
        self.style.size = size;
        self
    }

    fn grid(&self) -> SliderRange {
        SliderRange::new(
            f64::from(self.min),
            f64::from(self.max),
            Some(f64::from(self.step)),
        )
    }
}

/// The float a cell holds, `or` for any other value.
fn float(value: Option<StateValue>, or: f64) -> f64 {
    held_number(value).unwrap_or(or)
}

/// The marks a slider over `grid` draws when asked to.
fn marks_of(asked: bool, grid: &SliderRange) -> u32 {
    if asked { grid.steps() } else { 0 }
}

/// The slider drawn for `shape` in `style`, at `value`.
fn mark(shape: SliderShape, style: &SliderStyle, value: f32) -> SliderMark {
    SliderMark::new(shape, style.track, style.fill, style.thumb, value)
}

impl Component for Slider {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let grid = self.grid();
        let start = grid.snap(f64::from(self.value));
        let cell = self
            .cell
            .unwrap_or_else(|| cx.state(StateValue::Float(start as f32)));
        let default = self.default.map_or(start, |d| grid.snap(f64::from(d)));
        let slider = mark(self.shape, &self.style, grid.fraction(start))
            .with_origin(self.origin.map(|o| grid.fraction(f64::from(o))))
            .with_marks(marks_of(self.marks, &grid));
        let leaf = cx.slider_leaf(self.style.size, slider);
        let id = leaf.id();
        cx.focusable(leaf, true);
        cx.semantics(
            leaf,
            Semantics::role(Role::Slider).with_label(self.label.clone()),
        );
        let (min, max) = (self.min, self.max);
        cx.bind_semantic_state(leaf, move |cx| {
            SemanticState::slider(float(cx.get(cell), f64::from(min)) as f32, min, max)
        });
        cx.structure(|s| {
            let show = move |s: &mut viso_ui::StructureCx<'_>| {
                let f = grid.fraction(float(s.states.get(cell), grid.min));
                s.store.show_slider(id, 0.0, f);
            };
            // A bound cell may hold a value already; it shows at once.
            show(s);
            s.store.land_slider(id);
            s.store.add_structure_hook(id, [cell], move |s, _| show(s));
        });
        let respond = {
            let cb = Rc::clone(&self.on_change);
            move |ev: &mut EventCx<'_>| {
                if ev.phase() == DispatchPhase::Capture {
                    return;
                }
                let Some(input) = slider_input(ev, id, Thumb::High) else {
                    return;
                };
                let current = float(ev.get(cell), grid.min);
                let next = match input {
                    SliderInput::Reset => Some(default).filter(|d| *d != current),
                    input => input.apply(current, &grid, Thumb::High),
                };
                if let Some(next) = next {
                    let held = ev.get(cell);
                    let value = float_like(held, next);
                    if held == Some(value) {
                        return;
                    }
                    ev.set(cell, value);
                    // A stepped slider ticks at each detent it reaches.
                    if grid.step.is_some() {
                        ev.feedback(Haptic::Selection);
                    }
                    if let Some(f) = cb.borrow_mut().as_mut() {
                        f(ev, float(Some(value), next) as f32);
                    }
                }
            }
        };
        let respond = Rc::new(respond);
        let pointer = Rc::clone(&respond);
        cx.on_pointer(leaf, move |ev| pointer(ev));
        cx.on_key(leaf, move |ev| respond(ev));
    }
}
