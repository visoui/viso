//! The standard `FileTree` widget a `.vs` view names: the
//! [`FileTree`](viso_widgets::FileTree) widget, built in Rust for the view.
//!
//! The node's `entries` are the tree, flat: each names the folder it stands
//! in by its key, and a folder's entries stand in the order they come. A new
//! list replaces the nodes in place: an entry handed over again under its
//! key keeps its open and selected state, so the rows that stay keep their
//! place, the scroll and the focus. `selected` and `open` are reported as
//! the user changes them and set as the view tells them; `multi` and
//! `label` build the tree again. An entry whose folder is not among the
//! entries is not shown.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use viso_behavior::Value;
use viso_ui::{BuildCx, NodeId, StructureCx};
use viso_view::{RustWidget, WidgetEvents, WidgetImpl};
use viso_widgets::{FileTreeHandle, NodeKey, SelectMode, TreeNode, file_tree};

/// The standard `FileTree` widget's implementation.
pub(crate) const FILE_TREE: WidgetImpl = WidgetImpl {
    name: "FileTree",
    new: || Box::<Shown>::default(),
};

/// Its own properties' places, as the schema declares them.
const ENTRIES: usize = 0;
const SELECTED: usize = 1;
const OPEN: usize = 2;
const MULTI: usize = 3;
const LABEL: usize = 4;

/// Its own events' places.
const SELECTED_CHANGED: usize = 0;
const OPEN_CHANGED: usize = 1;
const ACTIVATED: usize = 2;
const LOAD: usize = 3;

/// One file tree a view shows.
#[derive(Default)]
struct Shown {
    entries: Value,
    selected: Vec<NodeKey>,
    open: Vec<NodeKey>,
    multi: bool,
    label: String,
    handle: Option<FileTreeHandle>,
    node: Option<NodeId>,
    events: Option<WidgetEvents>,
    /// What the tree last reported, so the view handing it back sets nothing.
    told: Rc<RefCell<Told>>,
}

/// The keys a tree reported as the user changed them.
#[derive(Default)]
struct Told {
    selected: Option<Vec<NodeKey>>,
    open: Option<Vec<NodeKey>>,
}

impl Shown {
    /// The tree as the node's properties say it.
    fn make(&mut self, cx: &mut BuildCx<'_>) {
        let mut tree = file_tree(roots(&self.entries))
            .select_mode(if self.multi {
                SelectMode::Multi
            } else {
                SelectMode::Single
            })
            .label(self.label.as_str());
        for &key in &self.open {
            tree = tree.open(key);
        }
        for &key in &self.selected {
            tree = tree.select(key);
        }
        if let Some(events) = self.events.clone() {
            if events.handles(SELECTED_CHANGED) {
                let (events, told) = (events.clone(), Rc::clone(&self.told));
                tree = tree.on_select(move |ev, keys| {
                    told.borrow_mut().selected = Some(keys.to_vec());
                    events.fire(ev, SELECTED_CHANGED, key_list(keys));
                });
            }
            if events.handles(OPEN_CHANGED) {
                let (events, told) = (events.clone(), Rc::clone(&self.told));
                tree = tree.on_open(move |ev, keys| {
                    told.borrow_mut().open = Some(keys.to_vec());
                    events.fire(ev, OPEN_CHANGED, key_list(keys));
                });
            }
            if events.handles(ACTIVATED) {
                let events = events.clone();
                tree = tree.on_activate(move |ev, key| {
                    events.fire(ev, ACTIVATED, Value::Int(key.0 as i64));
                });
            }
            if events.handles(LOAD) {
                tree = tree.on_load(move |ev, key| {
                    events.fire(ev, LOAD, Value::Int(key.0 as i64));
                });
            }
        }
        self.handle = Some(tree.build(cx));
    }

    /// Builds the tree again inside the node, keeping what the user opened
    /// and selected.
    fn rebuild(&mut self, cx: &mut StructureCx<'_>) {
        let Some(node) = self.node else { return };
        if let Some(handle) = self.handle {
            self.selected = handle.selected(&*cx.states);
            self.open = handle.open_keys(&*cx.states);
        }
        let kids: Vec<NodeId> = cx.store.arena().children(node).collect();
        let mut scratch = Vec::new();
        for kid in kids {
            cx.store.free_tree(kid, &mut *cx.effects, &mut scratch);
        }
        let mut build =
            BuildCx::with_parent(cx.store, cx.states, cx.bindings, node).with_lists(cx.lists);
        self.make(&mut build);
    }
}

/// A `List<I64>` of keys as their nodes'.
fn keys(value: &Value) -> Vec<NodeKey> {
    match value {
        Value::List(items) => items
            .iter()
            .filter_map(Value::as_int)
            .map(|k| NodeKey(k as u64))
            .collect(),
        _ => Vec::new(),
    }
}

/// Keys as a `List<I64>`.
fn key_list(keys: &[NodeKey]) -> Value {
    Value::List(Rc::new(
        keys.iter().map(|k| Value::Int(k.0 as i64)).collect(),
    ))
}

/// One `TreeEntry`: its key, label, folder's key, whether it is a folder and
/// whether its entries are here.
struct Entry<'a> {
    key: i64,
    label: &'a str,
    parent: Option<i64>,
    folder: bool,
    loaded: bool,
}

fn entry(value: &Value) -> Option<Entry<'_>> {
    let [key, label, parent, folder, loaded] = value.fields()? else {
        return None;
    };
    let truth = |v: &Value| v.as_int().is_some_and(|n| n != 0);
    Some(Entry {
        key: key.as_int()?,
        label: label.as_str().unwrap_or_default(),
        parent: parent.as_int(),
        folder: truth(folder),
        loaded: truth(loaded),
    })
}

/// The flat entries as the tree's roots, each folder holding its entries in
/// the order they come. A key given twice names the later entry; an entry
/// whose folder is missing, or is a file, is left out. Walks with its own
/// stack, so a deep tree does not recurse.
pub(crate) fn roots(entries: &Value) -> Vec<TreeNode> {
    let Value::List(entries) = entries else {
        return Vec::new();
    };
    let rows: Vec<Entry> = entries.iter().filter_map(entry).collect();
    let mut index = HashMap::with_capacity(rows.len());
    for (i, row) in rows.iter().enumerate() {
        index.insert(row.key, i);
    }
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); rows.len()];
    let mut top = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        if index.get(&row.key) != Some(&i) {
            continue;
        }
        match row.parent {
            None => top.push(i),
            Some(parent) => {
                if let Some(&at) = index.get(&parent).filter(|&&at| rows[at].folder) {
                    kids[at].push(i);
                }
            }
        }
    }
    // Each entry under a root, a folder before what it holds; an entry on a
    // loop of folders is under none.
    let mut order = Vec::with_capacity(rows.len());
    let mut stack: Vec<usize> = top.iter().rev().copied().collect();
    while let Some(i) = stack.pop() {
        order.push(i);
        stack.extend(kids[i].iter().rev());
    }
    let mut built: Vec<Option<TreeNode>> = (0..rows.len()).map(|_| None).collect();
    for &i in order.iter().rev() {
        let row = &rows[i];
        let key = NodeKey(row.key as u64);
        let label = row.label;
        built[i] = Some(if !row.folder {
            TreeNode::file(key, label)
        } else if !row.loaded && kids[i].is_empty() {
            TreeNode::unloaded(key, label)
        } else {
            let children = kids[i].iter().filter_map(|&k| built[k].take()).collect();
            TreeNode::dir(key, label, children)
        });
    }
    top.iter().filter_map(|&i| built[i].take()).collect()
}

impl RustWidget for Shown {
    fn build(&mut self, cx: &mut BuildCx<'_>, node: NodeId, events: &WidgetEvents) {
        self.node = Some(node);
        self.events = Some(events.clone());
        self.make(cx);
    }

    fn set(&mut self, cx: &mut StructureCx<'_>, property: usize, value: &Value) {
        match property {
            ENTRIES => {
                // The same list handed over again changes nothing.
                if *value == self.entries {
                    return;
                }
                self.entries = value.clone();
                if let Some(handle) = self.handle {
                    handle.set_roots(&mut *cx.states, roots(value));
                }
            }
            SELECTED => {
                self.selected = keys(value);
                let echo = self.told.borrow_mut().selected.take();
                if let Some(handle) = self.handle
                    && echo.as_ref() != Some(&self.selected)
                {
                    handle.set_selected(&mut *cx.states, &self.selected);
                }
            }
            OPEN => {
                self.open = keys(value);
                let echo = self.told.borrow_mut().open.take();
                if let Some(handle) = self.handle
                    && echo.as_ref() != Some(&self.open)
                {
                    handle.set_open(&mut *cx.states, &self.open);
                }
            }
            MULTI => {
                let multi = value.as_int().is_some_and(|n| n != 0);
                if multi != self.multi {
                    self.multi = multi;
                    self.rebuild(cx);
                }
            }
            LABEL => {
                let label = value.as_str().unwrap_or_default();
                if label != self.label {
                    self.label = label.to_owned();
                    self.rebuild(cx);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(key: i64, label: &str, parent: Option<i64>, folder: bool, loaded: bool) -> Value {
        Value::record(vec![
            Value::Int(key),
            Value::str(label),
            parent.map_or(Value::Nil, Value::Int),
            Value::bool(folder),
            Value::bool(loaded),
        ])
    }

    fn shape(nodes: &[TreeNode]) -> String {
        nodes
            .iter()
            .map(|n| {
                if n.is_dir && !n.loaded {
                    format!("{}?", n.label)
                } else if n.is_dir {
                    format!("{}[{}]", n.label, shape(&n.children))
                } else {
                    n.label.clone()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn flat_entries_nest_under_their_folders_in_order() {
        let entries = Value::List(Rc::new(vec![
            row(1, "src", None, true, true),
            row(2, "main.rs", Some(1), false, true),
            row(3, "lib", None, true, false),
            row(4, "lib.rs", Some(1), false, true),
            row(5, "lost", Some(99), false, true),
            row(6, "in a file", Some(2), false, true),
            row(7, "a", Some(8), true, true),
            row(8, "b", Some(7), true, true),
            row(9, "empty", None, true, true),
        ]));
        assert_eq!(shape(&roots(&entries)), "src[main.rs lib.rs] lib? empty[]");
        let later = Value::List(Rc::new(vec![
            row(3, "lib", None, true, false),
            row(10, "mod.rs", Some(3), false, true),
        ]));
        assert_eq!(shape(&roots(&later)), "lib[mod.rs]", "entries came");
    }
}
