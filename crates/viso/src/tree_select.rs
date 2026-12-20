//! The standard `TreeSelect` widget a `.vs` view names: the
//! [`TreeSelect`](viso_widgets::TreeSelect) widget, built in Rust for the
//! view.
//!
//! The node's `entries` are the tree, flat as a `FileTree`'s. A press opens
//! it in a popup below the field; a leaf pressed is chosen, the popup
//! closes and the leaf's key is reported as `selected_changed`. New
//! entries, or a `selected` the view sets, build the field again; the key
//! it writes back as reported is shown already.

use std::cell::Cell;
use std::rc::Rc;

use viso_behavior::Value;
use viso_ui::{BuildCx, Component, NodeId, StructureCx};
use viso_view::{RustWidget, WidgetEvents, WidgetImpl};
use viso_widgets::{NodeKey, TreeNode, tree_select};

use crate::rebuild::{build_again, retext};

/// The standard `TreeSelect` widget's implementation.
pub(crate) const TREE_SELECT: WidgetImpl = WidgetImpl {
    name: "TreeSelect",
    new: || Box::<Shown>::default(),
};

/// Its own properties' places, as the schema declares them.
const ENTRIES: usize = 0;
const SELECTED: usize = 1;
const PLACEHOLDER: usize = 2;
const LABEL: usize = 3;

/// Its own events' places.
const SELECTED_CHANGED: usize = 0;

/// One tree select a view shows.
#[derive(Default)]
struct Shown {
    roots: Vec<TreeNode>,
    selected: Rc<Cell<Option<i64>>>,
    placeholder: Option<String>,
    label: Option<String>,
    node: Option<NodeId>,
    /// Whether a property the last round gave builds it again.
    stale: bool,
    events: Option<WidgetEvents>,
}

impl Shown {
    fn make(&self, cx: &mut BuildCx<'_>) {
        let label = self.label.as_deref().unwrap_or_default();
        let mut field = tree_select(label, self.roots.clone());
        if let Some(key) = self.selected.get() {
            field = field.chosen(NodeKey(key as u64));
        }
        if let Some(text) = &self.placeholder {
            field = field.placeholder(text.as_str());
        }
        let held = Rc::clone(&self.selected);
        let events = self.events.clone();
        field
            .on_change(move |ev, key| {
                held.set(Some(key.0 as i64));
                if let Some(events) = events.as_ref().filter(|e| e.handles(SELECTED_CHANGED)) {
                    events.fire(ev, SELECTED_CHANGED, Value::Int(key.0 as i64));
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
            ENTRIES => {
                self.roots = crate::file_tree::roots(value);
                true
            }
            SELECTED => {
                let key = value.as_int();
                key != self.selected.replace(key)
            }
            PLACEHOLDER => retext(&mut self.placeholder, value),
            LABEL => retext(&mut self.label, value),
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
