//! Pickers: a month calendar, a date field, a time field, a select and a
//! range slider, each showing the value its page binds and reporting the one
//! picked.

use std::cell::Cell;
use std::rc::Rc;

use viso::native::{Value, WidgetEvent, WidgetProperty};
use viso::ui::calendar::{Date, NO_DATE, NO_TIME, Time};
use viso::ui::{BuildCx, Component, NodeId, Sizing, StateId, StateValue, StructureCx};
use viso::widgets::{calendar, date_picker, range_slider, select, time_picker};

use crate::kit::{Events, Sample, boolean, float, int, rebuild, string, strings};

/// The day the samples ring as today, so they draw the same every day.
pub fn today() -> Date {
    Date::new(2026, 11, 3).expect("a date")
}

fn date_state(text: &str) -> StateValue {
    Date::parse_iso(text).map_or(StateValue::Int(NO_DATE), Date::to_state)
}

/// The value changed event every picker reports first.
const CHANGED: usize = 0;

pub static CALENDAR_PROPS: [WidgetProperty; 2] = [
    WidgetProperty::new("value", "String").two_way(),
    WidgetProperty::new("week_numbers", "Bool"),
];
pub static VALUE_EVENTS: [WidgetEvent; 1] = [WidgetEvent::new("value_changed", "String")];

/// A month to pick a day from.
#[derive(Default)]
pub struct CalendarSample {
    node: Option<NodeId>,
    events: Events,
    cell: Option<StateId>,
    weeks: bool,
}

impl CalendarSample {
    fn make(&self, cx: &mut BuildCx<'_>) {
        let (events, Some(cell)) = (self.events.clone(), self.cell) else {
            return;
        };
        let month = calendar("Calendar")
            .bind(cell)
            .today(today())
            .min(Date::new(2026, 1, 1).expect("a date"))
            .week_numbers(self.weeks)
            .on_change(move |ev, date| events.fire(ev, CHANGED, Value::str(date.to_string())));
        Component::build(&month, cx);
    }
}

impl Sample for CalendarSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: Events) {
        self.node = Some(node);
        self.events = events;
        self.cell = Some(cx.state(StateValue::Int(NO_DATE)));
        self.make(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        match property {
            0 => {
                if let Some(cell) = self.cell {
                    cx.states.set(cell, date_state(&string(value)));
                }
            }
            1 => {
                let weeks = boolean(value);
                if weeks != self.weeks {
                    self.weeks = weeks;
                    if let Some(node) = self.node {
                        rebuild(cx, node, |b| self.make(b));
                    }
                }
            }
            _ => {}
        }
    }
}

pub static DATE_PROPS: [WidgetProperty; 2] = [
    WidgetProperty::new("value", "String").two_way(),
    WidgetProperty::new("placeholder", "String").localizable(),
];

/// A field showing a date, a calendar dropping from it.
#[derive(Default)]
pub struct DatePickerSample {
    node: Option<NodeId>,
    events: Events,
    cell: Option<StateId>,
    placeholder: String,
}

impl DatePickerSample {
    fn make(&self, cx: &mut BuildCx<'_>) {
        let (events, Some(cell)) = (self.events.clone(), self.cell) else {
            return;
        };
        let mut field = date_picker("Date")
            .bind(cell)
            .today(today())
            .on_change(move |ev, date| events.fire(ev, CHANGED, Value::str(date.to_string())));
        if !self.placeholder.is_empty() {
            field = field.placeholder(self.placeholder.clone());
        }
        Component::build(&field, cx);
    }
}

impl Sample for DatePickerSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: Events) {
        self.node = Some(node);
        self.events = events;
        self.cell = Some(cx.state(StateValue::Int(NO_DATE)));
        self.make(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        match property {
            0 => {
                if let Some(cell) = self.cell {
                    cx.states.set(cell, date_state(&string(value)));
                }
            }
            1 => {
                let placeholder = string(value);
                if placeholder != self.placeholder {
                    self.placeholder = placeholder;
                    if let Some(node) = self.node {
                        rebuild(cx, node, |b| self.make(b));
                    }
                }
            }
            _ => {}
        }
    }
}

pub static TIME_PROPS: [WidgetProperty; 2] = [
    WidgetProperty::new("value", "String").two_way(),
    WidgetProperty::new("seconds", "Bool"),
];

/// A field of hours and minutes, and seconds when asked.
#[derive(Default)]
pub struct TimePickerSample {
    node: Option<NodeId>,
    events: Events,
    cell: Option<StateId>,
    seconds: bool,
}

/// `time` written `HH:MM`, or `HH:MM:SS` with `seconds`.
fn write_time(time: Time, seconds: bool) -> String {
    let full = time.to_string();
    if seconds { full } else { full[..5].to_owned() }
}

impl TimePickerSample {
    fn make(&self, cx: &mut BuildCx<'_>) {
        let (events, Some(cell)) = (self.events.clone(), self.cell) else {
            return;
        };
        let seconds = self.seconds;
        let field = time_picker("Time")
            .bind(cell)
            .seconds(seconds)
            .on_change(move |ev, time| {
                events.fire(ev, CHANGED, Value::str(write_time(time, seconds)));
            });
        Component::build(&field, cx);
    }
}

impl Sample for TimePickerSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: Events) {
        self.node = Some(node);
        self.events = events;
        self.cell = Some(cx.state(StateValue::Int(NO_TIME)));
        self.make(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        match property {
            0 => {
                if let Some(cell) = self.cell {
                    let time = Time::parse(&string(value));
                    cx.states
                        .set(cell, time.map_or(StateValue::Int(NO_TIME), Time::to_state));
                }
            }
            1 => {
                let seconds = boolean(value);
                if seconds != self.seconds {
                    self.seconds = seconds;
                    if let Some(node) = self.node {
                        rebuild(cx, node, |b| self.make(b));
                    }
                }
            }
            _ => {}
        }
    }
}

pub static SELECT_PROPS: [WidgetProperty; 4] = [
    WidgetProperty::new("options", "List<String>"),
    WidgetProperty::new("selected", "I64").two_way(),
    WidgetProperty::new("placeholder", "String").localizable(),
    WidgetProperty::new("label", "String").localizable(),
];
pub static SELECT_EVENTS: [WidgetEvent; 1] = [WidgetEvent::new("selected_changed", "I64")];

/// A field showing one option, the list of them opening from it.
#[derive(Default)]
pub struct SelectSample {
    node: Option<NodeId>,
    events: Events,
    options: Vec<String>,
    placeholder: String,
    label: String,
    /// The option the field shows, as its handler last heard.
    shown: Rc<Cell<i64>>,
}

impl SelectSample {
    fn make(&self, cx: &mut BuildCx<'_>) {
        let events = self.events.clone();
        let shown = Rc::clone(&self.shown);
        let mut field = select(self.options.iter().map(String::as_str))
            .size(Sizing {
                width: viso::ui::Length::fill(),
                height: viso::ui::Length::Fit,
            })
            .on_change(move |ev, index| {
                shown.set(index as i64);
                events.fire(ev, CHANGED, Value::Int(index as i64));
            });
        if let Ok(at) = usize::try_from(self.shown.get())
            && at < self.options.len()
        {
            field = field.selected(at);
        }
        if !self.placeholder.is_empty() {
            field = field.placeholder(self.placeholder.clone());
        }
        if !self.label.is_empty() {
            field = field.label(self.label.clone());
        }
        field.build(cx);
    }

    fn again(&self, cx: &mut StructureCx<'_>) {
        if let Some(node) = self.node {
            rebuild(cx, node, |b| self.make(b));
        }
    }
}

impl Sample for SelectSample {
    fn mount(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: Events) {
        self.node = Some(node);
        self.events = events;
        self.shown.set(-1);
        self.make(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        match property {
            0 => self.options = strings(value),
            1 => {
                let selected = int(value);
                if selected == self.shown.get() {
                    return;
                }
                self.shown.set(selected);
            }
            2 => self.placeholder = string(value),
            3 => self.label = string(value),
            _ => return,
        }
        self.again(cx);
    }
}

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
