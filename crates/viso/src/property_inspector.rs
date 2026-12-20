//! The standard `PropertyInspector` widget a `.vs` view names: the
//! [`PropertyInspector`](viso_widgets::PropertyInspector) widget, built in
//! Rust for the view.
//!
//! Each of the node's `properties` is a row: its name beside the editor its
//! value takes — a toggle, a number field, a text field, a select, a color
//! picker — under its group's heading. Each edit reports the properties as
//! they stand after it, as `properties_changed`, and the edit alone, as
//! `edited`; the editors keep their own state, so an edit repaints its own
//! control alone. Properties the view sets build the inspector again,
//! unless they are the ones it reported.

use std::cell::RefCell;
use std::rc::Rc;

use viso_behavior::Value;
use viso_ui::{BuildCx, Component, NodeId, Rgba, StructureCx};
use viso_view::{RustWidget, WidgetEvents, WidgetImpl};
use viso_widgets::{PropertyValue, property_inspector};

use crate::rebuild::build_again;

/// The standard `PropertyInspector` widget's implementation.
pub(crate) const PROPERTY_INSPECTOR: WidgetImpl = WidgetImpl {
    name: "PropertyInspector",
    new: || Box::<Shown>::default(),
};

/// Its own properties' places, as the schema declares them.
const PROPERTIES: usize = 0;
const NAME_WIDTH: usize = 1;

/// Its own events' places.
const PROPERTIES_CHANGED: usize = 0;
const EDITED: usize = 1;

/// The `PropertyValue` variants' tags.
const FLAG: u32 = 0;
const NUMBER: u32 = 1;
const TEXT: u32 = 2;
const CHOICE: u32 = 3;
const COLOR: u32 = 4;

/// One inspector a view shows.
#[derive(Default)]
struct Shown {
    /// The `List<InspectorProperty>` as it stands, edits and all.
    properties: Rc<RefCell<Value>>,
    name_width: Option<f32>,
    node: Option<NodeId>,
    /// Whether a property the last round gave builds it again.
    stale: bool,
    events: Option<WidgetEvents>,
}

impl Shown {
    fn make(&self, cx: &mut BuildCx<'_>) {
        let mut inspector = property_inspector();
        if let Some(width) = self.name_width {
            inspector = inspector.name_width(width);
        }
        let mut group = String::new();
        if let Value::List(items) = &*self.properties.borrow() {
            for item in items.iter() {
                let Some([key, name, value, heading]) = item.fields() else {
                    continue;
                };
                let heading = heading.as_str().unwrap_or_default();
                if heading != group {
                    group = heading.to_owned();
                    if !group.is_empty() {
                        inspector = inspector.group(group.as_str());
                    }
                }
                let Some(value) = property_value(value) else {
                    continue;
                };
                inspector = inspector.property(
                    key.as_str().unwrap_or_default(),
                    name.as_str().unwrap_or_default(),
                    value,
                );
            }
        }
        let held = Rc::clone(&self.properties);
        let events = self.events.clone();
        inspector
            .on_change(move |ev, key, value| {
                let value = value_of(value);
                let now = edited(&held.borrow(), key, &value);
                *held.borrow_mut() = now.clone();
                let Some(events) = &events else { return };
                if events.handles(PROPERTIES_CHANGED) {
                    events.fire(ev, PROPERTIES_CHANGED, now);
                }
                if events.handles(EDITED) {
                    events.fire(ev, EDITED, Value::record(vec![Value::str(key), value]));
                }
            })
            .build(cx);
    }
}

/// `properties` with property `key` holding `value`.
fn edited(properties: &Value, key: &str, value: &Value) -> Value {
    let Value::List(items) = properties else {
        return properties.clone();
    };
    let items = items
        .iter()
        .map(|item| match item.fields() {
            Some([k, name, _, group]) if k.as_str() == Some(key) => {
                Value::record(vec![k.clone(), name.clone(), value.clone(), group.clone()])
            }
            _ => item.clone(),
        })
        .collect();
    Value::List(Rc::new(items))
}

/// A prelude `PropertyValue` as the inspector's.
fn property_value(value: &Value) -> Option<PropertyValue> {
    let Value::Agg(agg) = value else {
        return None;
    };
    let f = |at: usize| agg.fields.get(at).and_then(Value::as_float);
    Some(match agg.tag {
        FLAG => PropertyValue::Bool(agg.fields.first()?.as_int()? != 0),
        NUMBER => PropertyValue::number(f(0)?, f(1)?, f(2)?, f(3)?),
        TEXT => PropertyValue::Text(agg.fields.first()?.as_str()?.to_owned()),
        CHOICE => {
            let Value::List(options) = agg.fields.first()? else {
                return None;
            };
            let options = options.iter().map(|o| o.as_str().unwrap_or_default());
            let chosen = agg.fields.get(1)?.as_int()?;
            PropertyValue::choice(options, usize::try_from(chosen).ok()?)
        }
        COLOR => PropertyValue::Color(Rgba::from_packed(agg.fields.first()?.as_int()?)),
        _ => return None,
    })
}

/// The inspector's `PropertyValue` as the prelude's.
fn value_of(value: &PropertyValue) -> Value {
    match value {
        PropertyValue::Bool(on) => Value::variant(FLAG, vec![Value::bool(*on)]),
        PropertyValue::Number {
            value,
            min,
            max,
            step,
        } => Value::variant(
            NUMBER,
            vec![
                Value::Float(*value),
                Value::Float(*min),
                Value::Float(*max),
                Value::Float(*step),
            ],
        ),
        PropertyValue::Text(text) => Value::variant(TEXT, vec![Value::str(text.as_str())]),
        PropertyValue::Choice { options, chosen } => Value::variant(
            CHOICE,
            vec![
                Value::List(Rc::new(
                    options.iter().map(|o| Value::str(o.as_str())).collect(),
                )),
                Value::Int(*chosen as i64),
            ],
        ),
        PropertyValue::Color(color) => Value::variant(COLOR, vec![Value::Int(color.to_packed())]),
    }
}

impl RustWidget for Shown {
    fn build(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: &WidgetEvents) {
        self.node = Some(node);
        self.events = Some(events.clone());
        self.make(cx);
    }

    fn set(&mut self, _: &mut StructureCx<'_>, property: usize, value: &Value) {
        let again = match property {
            PROPERTIES => {
                let same = *self.properties.borrow() == *value;
                if !same {
                    *self.properties.borrow_mut() = value.clone();
                }
                !same
            }
            NAME_WIDTH => {
                let width = value.as_float().map(|w| w.max(0.0) as f32);
                width != std::mem::replace(&mut self.name_width, width)
            }
            _ => false,
        };
        self.stale |= again;
    }

    fn settled(&mut self, cx: &mut StructureCx<'_>) {
        if std::mem::take(&mut self.stale)
            && let Some(node) = self.node
        {
            build_again(cx, node, |cx| self.make(cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_property_value_reads_back_as_written() {
        let values = [
            PropertyValue::Bool(true),
            PropertyValue::number(4.5, 0.0, 10.0, 0.5),
            PropertyValue::Text("Title".into()),
            PropertyValue::choice(["Left", "Right"], 1),
            PropertyValue::Color(Rgba::new(1.0, 0.0, 0.0, 1.0)),
        ];
        for v in values {
            assert_eq!(property_value(&value_of(&v)), Some(v));
        }
    }
}
