//! The [`TreeSelect`] control — a field choosing one leaf of a tree from a
//! popup of folding rows.
//!
//! The field names the chosen leaf by its path ("Fruit / Apple") or shows
//! the placeholder. A press, Enter or Space opens the tree in a popup anchored
//! to it: each folder row folds its children away or shows them (its chevron
//! turning, announced as expanded), each leaf row chooses itself, closes the
//! popup and fires `on_change` with its [`NodeKey`]. Rows are tree items;
//! Up and Down move between the rows that show, Right opens a folder and Left
//! shuts it. The tree is the [`TreeNode`] forest the file tree takes.
//!
//! ```
//! use viso_widgets::{NodeKey, TreeNode, tree_select};
//! use viso_ui::{SemanticProjector, BuildCx, BindingTable, Component, NodeStore, StateStore, TextEdits, VirtualLists};
//!
//! let food = tree_select(
//!     "Food",
//!     vec![TreeNode::dir(NodeKey(1), "Fruit", vec![TreeNode::file(NodeKey(2), "Apple")])],
//! )
//! .on_change(|_ev, key| {
//!     let _ = key;
//! });
//!
//! let mut store = NodeStore::new();
//! let mut states = StateStore::new();
//! let mut bindings = BindingTable::new();
//! let mut lists = VirtualLists::new();
//! let mut text_edits = TextEdits::new();
//! let mut projectors = SemanticProjector::new();
//! let mut cx = BuildCx::with_reactive(&mut store, &mut states, &mut bindings, &mut lists, &mut text_edits, &mut projectors);
//! food.build(&mut cx);
//! ```

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use viso_ui::{
    Align, Axis, BoxStyle, BuildCx, CheckMark, CheckShape, ColorToken, Component, EventCx,
    FlexStyle, Inset, Justify, Key, LeafStyle, Length, NodeId, Role, SemanticState, Semantics,
    Sizing, StateId, StateValue,
};

use super::file_tree::{NodeKey, TreeNode};
use super::popup::{PopupHandle, popup};
use super::pressable::{
    FlatLook, action, flat_button, line, on_press_keys, outlined, pressed_key, stack,
};
use crate::text::label;

type OnChange = Rc<RefCell<Option<Box<dyn FnMut(&mut EventCx<'_>, NodeKey)>>>>;

/// One leaf of a tree chosen from a popup. See the [module docs](self).
pub struct TreeSelect {
    label: String,
    roots: Rc<[TreeNode]>,
    chosen: Option<NodeKey>,
    placeholder: String,
    on_change: OnChange,
}

/// A tree select named `label` over `roots`, nothing chosen.
pub fn tree_select(label: impl Into<String>, roots: Vec<TreeNode>) -> TreeSelect {
    TreeSelect {
        label: label.into(),
        roots: roots.into(),
        chosen: None,
        placeholder: "Choose…".into(),
        on_change: Rc::new(RefCell::new(None)),
    }
}

/// The labels from a root down to the node `key`, if it is in `roots`.
pub(crate) fn path_to(roots: &[TreeNode], key: NodeKey) -> Option<Vec<&str>> {
    for node in roots {
        if node.key == key {
            return Some(vec![node.label.as_str()]);
        }
        if let Some(mut rest) = path_to(&node.children, key) {
            rest.insert(0, node.label.as_str());
            return Some(rest);
        }
    }
    None
}

impl TreeSelect {
    /// Start with the leaf `key` chosen.
    pub fn chosen(mut self, key: NodeKey) -> Self {
        self.chosen = Some(key);
        self
    }

    /// Show `placeholder` while nothing is chosen.
    pub fn placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.placeholder = placeholder.into();
        self
    }

    /// Call `handler` with the key of each leaf chosen.
    pub fn on_change(self, handler: impl FnMut(&mut EventCx<'_>, NodeKey) + 'static) -> Self {
        *self.on_change.borrow_mut() = Some(Box::new(handler));
        self
    }
}

/// A row of the popup's tree: its node, its folder cell, its depth and its
/// parent row.
struct Row {
    node: NodeId,
    open: Option<StateId>,
    parent: Option<usize>,
}

struct Picker {
    chosen: Cell<Option<NodeKey>>,
    revision: StateId,
    rows: RefCell<Vec<Row>>,
    popup: PopupHandle,
    on_change: OnChange,
}

impl Picker {
    fn choose(&self, ev: &mut EventCx<'_>, key: NodeKey) {
        self.popup.close(ev);
        if self.chosen.get() == Some(key) {
            return;
        }
        self.chosen.set(Some(key));
        let rev = match ev.get(self.revision) {
            Some(StateValue::Int(n)) => n,
            _ => 0,
        };
        ev.set(self.revision, StateValue::Int(rev.wrapping_add(1)));
        if let Some(f) = self.on_change.borrow_mut().as_mut() {
            f(ev, key);
        }
    }

    /// Whether row `at` shows: every folder above it open.
    fn shows(&self, ev: &EventCx<'_>, at: usize) -> bool {
        let rows = self.rows.borrow();
        let mut up = rows[at].parent;
        while let Some(p) = up {
            if let Some(open) = rows[p].open
                && !matches!(ev.get(open), Some(StateValue::Bool(true)))
            {
                return false;
            }
            up = rows[p].parent;
        }
        true
    }

    fn keys(&self, ev: &mut EventCx<'_>, at: usize) -> bool {
        let Some(key) = pressed_key(ev) else {
            return false;
        };
        let len = self.rows.borrow().len();
        let step = |from: usize, down: bool| {
            let mut i = from;
            loop {
                i = if down {
                    if i + 1 >= len {
                        return None;
                    }
                    i + 1
                } else {
                    i.checked_sub(1)?
                };
                if self.shows(ev, i) {
                    return Some(i);
                }
            }
        };
        let (open, node, parent) = {
            let rows = self.rows.borrow();
            (rows[at].open, rows[at].node, rows[at].parent)
        };
        let _ = node;
        match key {
            Key::Down | Key::Up => {
                if let Some(to) = step(at, key == Key::Down) {
                    let target = self.rows.borrow()[to].node;
                    ev.request_focus(target);
                }
            }
            Key::Right => match open {
                Some(cell) => {
                    ev.set(cell, StateValue::Bool(true));
                }
                None => return false,
            },
            Key::Left => match (open, parent) {
                (Some(cell), _) if matches!(ev.get(cell), Some(StateValue::Bool(true))) => {
                    ev.set(cell, StateValue::Bool(false));
                }
                (_, Some(p)) => {
                    let target = self.rows.borrow()[p].node;
                    ev.request_focus(target);
                }
                _ => return false,
            },
            _ => return false,
        }
        ev.stop_propagation();
        true
    }
}

/// Builds the rows of `nodes` at `depth` into `cx`, each folder's children in
/// a column hidden while it is shut.
fn rows(
    cx: &mut BuildCx<'_>,
    nodes: &[TreeNode],
    depth: u16,
    parent: Option<usize>,
    picker: &Rc<Picker>,
) {
    for node in nodes {
        let at = picker.rows.borrow().len();
        let open = node.is_dir.then(|| cx.state(StateValue::Bool(false)));
        let mut chevron = None;
        let row = cx.flex(
            FlexStyle {
                axis: Axis::Row,
                gap: 6.0,
                padding: Inset {
                    left: 8.0 + 16.0 * f32::from(depth),
                    top: 4.0,
                    right: 8.0,
                    bottom: 4.0,
                },
                align: Align::Center,
                justify: Justify::Start,
                size: Sizing {
                    width: Length::fill(),
                    height: Length::Fit,
                },
                style: BoxStyle::NONE.with_radius(4.0),
            },
            |cx| {
                let c = cx.leaf(LeafStyle {
                    size: Sizing::fixed(12.0, 12.0),
                    style: BoxStyle::NONE,
                });
                if node.is_dir {
                    cx.check_mark(
                        c,
                        CheckMark {
                            shape: CheckShape::Chevron,
                            checked: false,
                        },
                    );
                }
                chevron = Some(c.id());
                label(node.label.as_str()).font_size(14.0).build(cx);
            },
        );
        cx.semantics(
            row,
            Semantics::role(Role::TreeItem).with_label(node.label.as_str()),
        );
        picker.rows.borrow_mut().push(Row {
            node: row.id(),
            open,
            parent,
        });
        let p = Rc::clone(picker);
        let k = Rc::clone(picker);
        let key = node.key;
        let act = match open {
            Some(cell) => action(move |ev| {
                let now = matches!(ev.get(cell), Some(StateValue::Bool(true)));
                ev.set(cell, StateValue::Bool(!now));
            }),
            None => action(move |ev| p.choose(ev, key)),
        };
        on_press_keys(cx, row, act, None, move |ev| k.keys(ev, at));
        if let Some(cell) = open {
            cx.bind_semantic_state(row, move |cx| SemanticState {
                expanded: Some(matches!(cx.get(cell), Some(StateValue::Bool(true)))),
                ..SemanticState::default()
            });
            let body = cx.flex(stack(Axis::Column, 0.0, Align::Stretch), |cx| {
                rows(cx, &node.children, depth + 1, Some(at), picker);
            });
            cx.set_hidden(body, true);
            let (body, chevron) = (body.id(), chevron.expect("built"));
            cx.structure(|s| {
                s.store.add_structure_hook(body, [cell], move |s, _| {
                    let open = matches!(s.states.get(cell), Some(StateValue::Bool(true)));
                    s.store.set_hidden(body, !open);
                    s.store.set_check_mark(
                        chevron,
                        Some(CheckMark {
                            shape: CheckShape::Chevron,
                            checked: open,
                        }),
                    );
                });
            });
        }
    }
}

impl Component for TreeSelect {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let revision = cx.state(StateValue::Int(0));
        let handle: PopupHandle = cx.handle();
        let picker = Rc::new(Picker {
            chosen: Cell::new(self.chosen),
            revision,
            rows: RefCell::new(Vec::new()),
            popup: handle,
            on_change: Rc::clone(&self.on_change),
        });
        let shown = |roots: &[TreeNode], chosen: Option<NodeKey>, none: &str| {
            chosen
                .and_then(|k| path_to(roots, k))
                .map(|p| p.join(" / "))
                .unwrap_or_else(|| none.to_owned())
        };
        let first = shown(&self.roots, self.chosen, &self.placeholder);
        let mut look = FlatLook::quiet(ColorToken::Foreground.rgba());
        look.resting = outlined(
            ColorToken::Background.rgba(),
            6.0,
            1.0,
            ColorToken::Foreground.alpha(0.25),
        );
        let caption: Rc<Cell<Option<(NodeId, NodeId)>>> = Rc::new(Cell::new(None));
        let c = Rc::clone(&caption);
        let name = self.label.clone();
        let roots = Rc::clone(&self.roots);
        let p = Rc::clone(&picker);
        let named = first.clone();
        popup()
            .handle(handle)
            .anchor(move |cx| {
                let flat = flat_button(
                    cx,
                    &first,
                    look,
                    Role::Button,
                    action(move |ev| handle.toggle(ev)),
                );
                cx.semantics(
                    flat.node,
                    Semantics::role(Role::Button)
                        .with_label(name.as_str())
                        .with_value(named.as_str()),
                );
                c.set(Some((flat.node.id(), flat.text)));
            })
            .content(move |cx| {
                p.rows.borrow_mut().clear();
                let tree = cx.flex(stack(Axis::Column, 0.0, Align::Stretch), |cx| {
                    rows(cx, &roots, 0, None, &p);
                });
                cx.semantics(tree, Semantics::role(Role::Tree));
            })
            .build(cx);
        let Some((field, text)) = caption.get() else {
            return;
        };
        let (roots, none, name) = (
            Rc::clone(&self.roots),
            self.placeholder.clone(),
            self.label.clone(),
        );
        cx.structure(|s| {
            s.store.add_structure_hook(field, [revision], move |s, _| {
                let now = shown(&roots, picker.chosen.get(), &none);
                s.store
                    .set_text(text, line(&now, 14.0, ColorToken::Foreground.rgba()));
                s.store.set_semantics(
                    field,
                    Semantics::role(Role::Button)
                        .with_label(name.as_str())
                        .with_value(now.as_str()),
                );
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leaf_is_named_by_its_path() {
        let roots = vec![TreeNode::dir(
            NodeKey(1),
            "Fruit",
            vec![
                TreeNode::file(NodeKey(2), "Apple"),
                TreeNode::dir(
                    NodeKey(3),
                    "Citrus",
                    vec![TreeNode::file(NodeKey(4), "Lime")],
                ),
            ],
        )];
        assert_eq!(
            path_to(&roots, NodeKey(4)),
            Some(vec!["Fruit", "Citrus", "Lime"])
        );
        assert_eq!(path_to(&roots, NodeKey(9)), None);
    }
}
