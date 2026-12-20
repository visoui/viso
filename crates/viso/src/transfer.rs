//! The standard `Transfer` widget a `.vs` view names: the
//! [`Transfer`](viso_widgets::Transfer) widget, built in Rust for the view.
//!
//! The node's `items` stand in two lists, those `right` names on the right
//! and the rest on the left, each in the items' order. A press marks or
//! clears a row; the buttons between the lists move the rows marked across,
//! and each move reports the items on the right as `right_changed`, by
//! their place among the items. New items or titles, or a `right` the view
//! sets, build it again; the one it writes back as reported is shown
//! already.

use std::cell::RefCell;
use std::rc::Rc;

use viso_behavior::Value;
use viso_ui::{BuildCx, Component, NodeId, StructureCx};
use viso_view::{RustWidget, WidgetEvents, WidgetImpl};
use viso_widgets::transfer;

use crate::rebuild::{build_again, retext};

/// The standard `Transfer` widget's implementation.
pub(crate) const TRANSFER: WidgetImpl = WidgetImpl {
    name: "Transfer",
    new: || Box::<Shown>::default(),
};

/// Its own properties' places, as the schema declares them.
const ITEMS: usize = 0;
const RIGHT: usize = 1;
const LEFT_TITLE: usize = 2;
const RIGHT_TITLE: usize = 3;

/// Its own events' places.
const RIGHT_CHANGED: usize = 0;

/// One transfer a view shows.
#[derive(Default)]
struct Shown {
    items: Vec<String>,
    right: Rc<RefCell<Vec<usize>>>,
    titles: (Option<String>, Option<String>),
    node: Option<NodeId>,
    /// Whether a property the last round gave builds it again.
    stale: bool,
    events: Option<WidgetEvents>,
}

impl Shown {
    fn make(&self, cx: &mut BuildCx<'_>) {
        let (left, right) = &self.titles;
        let held = Rc::clone(&self.right);
        let events = self.events.clone();
        transfer(self.items.iter().map(String::as_str))
            .titles(
                left.as_deref().unwrap_or("Available"),
                right.as_deref().unwrap_or("Chosen"),
            )
            .right(self.right.borrow().iter().copied())
            .on_change(move |ev, right| {
                *held.borrow_mut() = right.to_vec();
                if let Some(events) = events.as_ref().filter(|e| e.handles(RIGHT_CHANGED)) {
                    let list = right.iter().map(|&i| Value::Int(i as i64)).collect();
                    events.fire(ev, RIGHT_CHANGED, Value::List(Rc::new(list)));
                }
            })
            .build(cx);
    }

    fn rebuild(&self, cx: &mut StructureCx<'_>) {
        if let Some(node) = self.node {
            build_again(cx, node, |cx| self.make(cx));
        }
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
            ITEMS => {
                self.items = match value {
                    Value::List(items) => items
                        .iter()
                        .map(|v| v.as_str().unwrap_or_default().to_owned())
                        .collect(),
                    _ => Vec::new(),
                };
                true
            }
            RIGHT => {
                let mut right: Vec<usize> = match value {
                    Value::List(at) => at
                        .iter()
                        .filter_map(Value::as_int)
                        .filter_map(|i| usize::try_from(i).ok())
                        .collect(),
                    _ => Vec::new(),
                };
                right.sort_unstable();
                right.dedup();
                let mut held = self.right.borrow_mut();
                let new = *held != right;
                *held = right;
                new
            }
            LEFT_TITLE => retext(&mut self.titles.0, value),
            RIGHT_TITLE => retext(&mut self.titles.1, value),
            _ => false,
        };
        self.stale |= again;
    }

    fn settled(&mut self, cx: &mut StructureCx<'_>) {
        if std::mem::take(&mut self.stale) {
            self.rebuild(cx);
        }
    }
}
