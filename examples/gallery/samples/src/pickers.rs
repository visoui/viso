//! A range slider showing the range its page binds and reporting the one
//! dragged to.

use std::cell::Cell;
use std::rc::Rc;

use viso::native::{Value, WidgetEvent, WidgetProperty};
use viso::ui::{BuildCx, Component, NodeId, Sizing, StateId, StateValue, StructureCx};
use viso::widgets::range_slider;

use crate::kit::{Events, Sample, float, rebuild};

pub static RANGE_PROPS: [WidgetProperty; 5] = [
    WidgetProperty::new("low", "F64").two_way(),
    WidgetProperty::new("high", "F64").two_way(),
    WidgetProperty::new("min", "F64"),
    WidgetProperty::new("max", "F64"),
    WidgetProperty::new("step", "F64"),
];
pub static RANGE_EVENTS: [WidgetEvent; 2] = [
    WidgetEvent::new("low_changed", "F64"),
    WidgetEvent::new("high_changed", "F64"),
];

/// A track with two thumbs bounding a range.
pub struct RangeSliderSample {
    node: Option<NodeId>,
    events: Events,
    cells: Option<(StateId, StateId)>,
    bounds: (f64, f64),
    step: f64,
}

impl Default for RangeSliderSample {
    fn default() -> Self {
        RangeSliderSample {
            node: None,
            events: Events::default(),
            cells: None,
            bounds: (0.0, 1.0),
            step: 0.0,
        }
    }
}

impl RangeSliderSample {
    fn make(&self, cx: &mut BuildCx<'_>) {
        let (events, Some((low, high))) = (self.events.clone(), self.cells) else {
            return;
        };
        let reported = Rc::new(Cell::new((f32::NAN, f32::NAN)));
        let slider = range_slider("Range")
            .range(self.bounds.0 as f32, self.bounds.1 as f32)
            .step(self.step as f32)
            .marks(self.step > 0.0)
            .thumb_labels("Lowest", "Highest")
            .bind(low, high)
            .size(Sizing {
                width: viso::ui::Length::fill(),
                height: viso::ui::Length::Fit,
            })
            .on_change(move |ev, lo, hi| {
                let (was_lo, was_hi) = reported.get();
                reported.set((lo, hi));
                if lo != was_lo {
                    events.fire(ev, 0, Value::Float(f64::from(lo)));
                }
                if hi != was_hi {
                    events.fire(ev, 1, Value::Float(f64::from(hi)));
                }
            });
        Component::build(&slider, cx);
    }
}

impl Sample for RangeSliderSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: Events) {
        self.node = Some(node);
        self.events = events;
        let low = cx.state(StateValue::Float(0.0));
        let high = cx.state(StateValue::Float(1.0));
        self.cells = Some((low, high));
        self.make(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        let Some((low, high)) = self.cells else {
            return;
        };
        let v = float(value);
        match property {
            0 => {
                cx.states.set(low, StateValue::Float(v as f32));
                return;
            }
            1 => {
                cx.states.set(high, StateValue::Float(v as f32));
                return;
            }
            2 => self.bounds.0 = v,
            3 => self.bounds.1 = v,
            4 => self.step = v,
            _ => return,
        }
        if let Some(node) = self.node {
            rebuild(cx, node, |b| self.make(b));
        }
    }
}
