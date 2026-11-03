//! `Beat`: a clock a view listens to. It reports `beat(0)` at its first
//! frame, then `beat(n)` each `every` seconds, so a view can start its motion
//! once it shows and change pose in time.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;

use viso::native::{RustWidget, Value, WidgetEvent, WidgetEvents, WidgetProperty};
use viso::ui::{BuildCx, FrameClient, Key, NodeId, StateStore, StructureCx};

/// Its own properties, by place.
pub(crate) static PROPERTIES: [WidgetProperty; 1] = [WidgetProperty::new("every", "F32")];
const EVERY: usize = 0;

/// Its own events, by place.
pub(crate) static EVENTS: [WidgetEvent; 1] = [WidgetEvent::new("beat", "I64")];
const BEAT: usize = 0;

/// A beat, once built.
#[derive(Default)]
pub struct Beat {
    clock: Option<Rc<RefCell<Clock>>>,
}

/// Its count and time, advanced by the window's frame loop.
struct Clock {
    every: f64,
    /// Seconds since the last beat.
    since: f64,
    /// The beats so far.
    count: i64,
    /// A beat waiting to be reported.
    due: Option<i64>,
    events: WidgetEvents,
}

struct Ticker(Rc<RefCell<Clock>>);

impl FrameClient for Ticker {
    fn frame(&mut self, dt: f64) {
        let mut c = self.0.borrow_mut();
        if c.count == 0 {
            c.due = Some(0);
            c.count = 1;
            return;
        }
        c.since += dt;
        if c.every > 0.0 && c.since >= c.every {
            c.since -= c.every;
            c.due = Some(c.count);
            c.count += 1;
        }
    }

    fn key(&mut self, _key: Key, _pressed: bool) -> bool {
        false
    }

    fn release_input(&mut self) {}

    fn wants_frame(&self) -> bool {
        true
    }

    fn settle(&mut self, states: &mut StateStore) {
        let (due, events) = {
            let mut c = self.0.borrow_mut();
            (c.due.take(), c.events.clone())
        };
        if let Some(n) = due {
            events.fire(states, BEAT, Value::Int(n));
        }
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

impl RustWidget for Beat {
    fn build(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: &WidgetEvents) {
        let clock = Rc::new(RefCell::new(Clock {
            every: 1.0,
            since: 0.0,
            count: 0,
            due: None,
            events: events.clone(),
        }));
        let ticker = Rc::new(RefCell::new(Ticker(Rc::clone(&clock))));
        cx.structure(|s| s.store.add_frame_client(node, ticker));
        self.clock = Some(clock);
    }

    fn set(&mut self, _cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        if property == EVERY
            && let Some(clock) = &self.clock
        {
            clock.borrow_mut().every = value.as_float().unwrap_or_default().max(0.0);
        }
    }
}
