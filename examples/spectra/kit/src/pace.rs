//! `Pace`: the window's frame pace, watched. It asks for no frame of its own,
//! so a still window stays idle; while something moves it reports, twice a
//! second, the frames a second (`measured`), the mean time between frames
//! and the longest, in milliseconds (`mean`, `worst`).

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use viso::native::{RustWidget, Value, WidgetEvent, WidgetEvents, WidgetProperty};
use viso::ui::{BuildCx, FrameClient, Key, NodeId, StateStore, StructureCx};

/// It has no properties of its own.
pub(crate) static PROPERTIES: [WidgetProperty; 0] = [];

/// Its own events, by place.
pub(crate) static EVENTS: [WidgetEvent; 3] = [
    WidgetEvent::new("measured", "F32"),
    WidgetEvent::new("mean", "F32"),
    WidgetEvent::new("worst", "F32"),
];
const MEASURED: usize = 0;
const MEAN: usize = 1;
const WORST: usize = 2;

/// How long a reading is gathered over, in seconds.
const WINDOW: f64 = 0.5;
/// A gap between frames longer than this is the window resting, not a slow
/// frame: the reading starts over after it.
const REST: f64 = 0.25;

/// A pace, once built.
#[derive(Default)]
pub struct Pace;

/// The frames counted toward the next reading.
struct Watch {
    frames: u32,
    elapsed: f64,
    worst: f64,
    /// A reading waiting to be reported: frames a second, mean and worst
    /// milliseconds.
    due: Option<(f64, f64, f64)>,
    events: WidgetEvents,
}

impl FrameClient for Watch {
    fn frame(&mut self, dt: f64) {
        if dt > REST {
            (self.frames, self.elapsed, self.worst) = (0, 0.0, 0.0);
            return;
        }
        self.frames += 1;
        self.elapsed += dt;
        self.worst = self.worst.max(dt);
        if self.elapsed >= WINDOW {
            let frames = f64::from(self.frames);
            self.due = Some((
                frames / self.elapsed,
                self.elapsed / frames * 1000.0,
                self.worst * 1000.0,
            ));
            (self.frames, self.elapsed, self.worst) = (0, 0.0, 0.0);
        }
    }

    fn key(&mut self, _key: Key, _pressed: bool) -> bool {
        false
    }

    fn release_input(&mut self) {}

    fn wants_frame(&self) -> bool {
        false
    }

    fn settle(&mut self, states: &mut StateStore) {
        if let Some((rate, mean, worst)) = self.due.take() {
            let events = self.events.clone();
            events.fire(states, MEASURED, Value::Float(rate));
            events.fire(states, MEAN, Value::Float(mean));
            events.fire(states, WORST, Value::Float(worst));
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

impl RustWidget for Pace {
    fn build(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: &WidgetEvents) {
        let watch = Rc::new(RefCell::new(Watch {
            frames: 0,
            elapsed: 0.0,
            worst: 0.0,
            due: None,
            events: events.clone(),
        }));
        cx.structure(|s| s.store.add_frame_client(node, watch));
    }

    fn set(&mut self, _cx: &mut StructureCx<'_>, _property: usize, _value: &Value) {}
}
