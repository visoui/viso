//! The [`TreeSelect`] control — a field choosing one leaf of a tree from a
//! popup of folding rows.
//!
//! The field names the chosen leaf by its path ("Fruit / Apple") or shows
//! the placeholder. A press, Enter or Space opens the tree in a popup anchored
//! to it: each folder row folds its children away or shows them (its chevron
//! turning, announced as expanded; its rows build the first time it opens),
//! each leaf row chooses itself, closes the popup and fires `on_change` with
//! its [`NodeKey`]. Rows are tree items;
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
    Align, Axis, BoxStyle, BuildCx, CheckMark, CheckShape, ColorToken, Component, DirtyClass,
    EventCx, FlexStyle, Inset, Justify, Key, LeafStyle, Length, NodeId, Role, SemanticState,
    Semantics, Sizing, StateId, StateValue,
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

/// A row of the popup's tree: its node, its folder cell and its parent
/// row's node. The rows stand in the tree's order, a folder's after it once
/// it has first opened.
struct Row {
    node: NodeId,
    open: Option<StateId>,
    parent: Option<NodeId>,
}

struct Picker {
    chosen: Cell<Option<NodeKey>>,
    revision: StateId,
    rows: RefCell<Vec<Row>>,
    roots: Rc<[TreeNode]>,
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

    /// The place of the row of `node`.
    fn at(&self, node: NodeId) -> Option<usize> {
        self.rows.borrow().iter().position(|r| r.node == node)
    }

    /// Whether row `at` shows: every folder above it open.
    fn shows(&self, ev: &EventCx<'_>, at: usize) -> bool {
        let rows = self.rows.borrow();
        let mut up = rows[at].parent;
        while let Some(p) = up {
            let Some(row) = rows.iter().find(|r| r.node == p) else {
                return false;
            };
            if let Some(open) = row.open
                && !matches!(ev.get(open), Some(StateValue::Bool(true)))
            {
                return false;
            }
            up = row.parent;
        }
        true
    }

    fn keys(&self, ev: &mut EventCx<'_>, node: NodeId) -> bool {
        let Some(key) = pressed_key(ev) else {
            return false;
        };
        let Some(at) = self.at(node) else {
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
        let (open, parent) = {
            let rows = self.rows.borrow();
            (rows[at].open, rows[at].parent)
        };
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
                (_, Some(p)) => ev.request_focus(p),
                _ => return false,
            },
            _ => return false,
        }
        ev.stop_propagation();
        true
    }

    /// The nodes at `path`: the roots for an empty one, else the children of
    /// the folder it leads to.
    fn nodes_at(&self, path: &[usize]) -> &[TreeNode] {
        let mut nodes: &[TreeNode] = &self.roots;
        for &i in path {
            match nodes.get(i) {
                Some(node) => nodes = &node.children,
                None => return &[],
            }
        }
        nodes
    }
}

/// Builds the rows of the nodes at `path` at `depth` into `cx`, their rows
/// put in at `at` among the picker's; a folder's children wait in a column,
/// hidden while it is shut, for its first opening. Returns the rows built.
fn rows(
    cx: &mut BuildCx<'_>,
    path: &[usize],
    depth: u16,
    parent: Option<NodeId>,
    picker: &Rc<Picker>,
    mut at: usize,
) -> usize {
    let count = picker.nodes_at(path).len();
    for i in 0..count {
        let (is_dir, label_text, key) = {
            let node = &picker.nodes_at(path)[i];
            (node.is_dir, node.label.clone(), node.key)
        };
        let open = is_dir.then(|| cx.state(StateValue::Bool(false)));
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
                if is_dir {
                    cx.check_mark(
                        c,
                        CheckMark {
                            shape: CheckShape::Chevron,
                            checked: false,
                        },
                    );
                }
                chevron = Some(c.id());
                label(label_text.as_str()).font_size(14.0).build(cx);
            },
        );
        cx.semantics(
            row,
            Semantics::role(Role::TreeItem).with_label(label_text.as_str()),
        );
        let row_node = row.id();
        picker.rows.borrow_mut().insert(
            at,
            Row {
                node: row_node,
                open,
                parent,
            },
        );
        at += 1;
        let p = Rc::clone(picker);
        let k = Rc::clone(picker);
        let act = match open {
            Some(cell) => action(move |ev| {
                let now = matches!(ev.get(cell), Some(StateValue::Bool(true)));
                ev.set(cell, StateValue::Bool(!now));
            }),
            None => action(move |ev| p.choose(ev, key)),
        };
        on_press_keys(cx, row, act, None, move |ev| k.keys(ev, row_node));
        if let Some(cell) = open {
            cx.bind_semantic_state(row, move |cx| SemanticState {
                expanded: Some(matches!(cx.get(cell), Some(StateValue::Bool(true)))),
                ..SemanticState::default()
            });
            let body = cx.flex(stack(Axis::Column, 0.0, Align::Stretch), |_| {});
            cx.set_hidden(body, true);
            let (body, chevron) = (body.id(), chevron.expect("built"));
            let mut inner = path.to_vec();
            inner.push(i);
            let picker = Rc::clone(picker);
            let mut built = false;
            cx.structure(|s| {
                s.store.add_structure_hook(body, [cell], move |s, _| {
                    let open = matches!(s.states.get(cell), Some(StateValue::Bool(true)));
                    if open && !std::mem::replace(&mut built, true) {
                        // The children's rows follow the folder's.
                        let after = picker.at(row_node).map_or(0, |r| r + 1);
                        let mut b = BuildCx::with_parent(s.store, s.states, s.bindings, body);
                        rows(&mut b, &inner, depth + 1, Some(row_node), &picker, after);
                        s.store.mark_dirty(
                            body,
                            DirtyClass::STRUCTURE
                                | DirtyClass::MEASURE
                                | DirtyClass::LAYOUT
                                | DirtyClass::PAINT
                                | DirtyClass::SEMANTICS,
                        );
                    }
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
    at
}

impl Component for TreeSelect {
    fn build(&self, cx: &mut BuildCx<'_>) {
        let revision = cx.state(StateValue::Int(0));
        let handle: PopupHandle = cx.handle();
        let picker = Rc::new(Picker {
            chosen: Cell::new(self.chosen),
            revision,
            rows: RefCell::new(Vec::new()),
            roots: Rc::clone(&self.roots),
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
                    rows(cx, &[], 0, None, &p, 0);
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
