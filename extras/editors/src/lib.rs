//! Editors of structured values: a colour ramp's stops, a curve through
//! control points, a cubic-Bézier easing, a step sequencer's pattern and a
//! kanban board's cards.
//!
//! Each editor is a builder that builds into a [`BuildCx`](viso_ui::BuildCx)
//! and returns a `Copy` handle — an id alone — that reads and writes what it
//! edits from any context reaching the state store. The drawn editors
//! ([`GradientEditor`], [`CurveEditor`], [`EaseEditor`], [`StepSequencer`])
//! draw through retained drawings redrawn only when what they show changes;
//! a drag follows the pointer in the frame it moves. Every part a pointer
//! edits has a keyboard equivalent and is reached by assistive technology.

mod canvas;
pub mod curve;
pub mod ease;
pub mod gradient;
pub mod kanban;
pub mod sequencer;

pub use canvas::EditorColors;
pub use curve::{
    CurveEditor, CurveEditorHandle, CurveEditorStyle, CurvePoint, MonotoneCurve, curve_editor,
};
pub use ease::{EaseEditor, EaseEditorHandle, EaseEditorStyle, EasePreset, ease_editor};
pub use gradient::{
    GradientEditor, GradientEditorHandle, GradientEditorStyle, GradientStop, gradient_editor,
    sample_gradient,
};
pub use kanban::{CardId, Kanban, KanbanHandle, KanbanStyle, kanban};
pub use sequencer::{SequencerHandle, SequencerStyle, StepSequencer, step_sequencer};
