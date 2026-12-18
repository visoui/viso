//! The file tree's data: the [`TreeNode`]s an app hands over, taken into one
//! flat arena ([`Forest`]) of fixed-size entries linked by index, every label
//! in one shared buffer, and the walks over it the tree's rows come from.
//!
//! The arena holds the whole tree, open or not: per node a 32-byte entry
//! (key, parent, first child, next sibling, depth, flags and where its label
//! lies in the buffer), the label's bytes and a key-to-entry index. A
//! folder's children can come later ([`TreeNode::unloaded`]), and a folder's
//! children can be replaced, the entries they held reused.
//!
//! Open folders and the selection are flags on the entries, so they belong
//! to a node: a folder closed with its parent keeps its own state for when
//! the parent opens again.

use std::collections::HashMap;

/// A stable identity for a tree node: a hash of its path, say. The tree
/// names a node by key only, so a node keeps its open and selected state
/// however the tree around it changes. A key stands for one node: one
/// handed over again under the same key is the same node.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeKey(pub u64);

/// One node of the tree an app hands over: a file, a folder with its
/// children in display order, or a folder whose children come later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeNode {
    /// The node's identity.
    pub key: NodeKey,
    /// What the node shows.
    pub label: String,
    /// Whether the node is a folder.
    pub is_dir: bool,
    /// Whether a folder's children are here: `false` for one whose children
    /// come when it first opens (see [`FileTree::on_load`]).
    ///
    /// [`FileTree::on_load`]: super::FileTree::on_load
    pub loaded: bool,
    /// The node's children, in display order. Empty for a file.
    pub children: Vec<TreeNode>,
}

impl TreeNode {
    /// A file.
    pub fn file(key: NodeKey, label: impl Into<String>) -> TreeNode {
        TreeNode {
            key,
            label: label.into(),
            is_dir: false,
            loaded: true,
            children: Vec::new(),
        }
    }

    /// A folder and its children, in display order.
    pub fn dir(key: NodeKey, label: impl Into<String>, children: Vec<TreeNode>) -> TreeNode {
        TreeNode {
            key,
            label: label.into(),
            is_dir: true,
            loaded: true,
            children,
        }
    }

    /// A folder whose children are not known yet: opening it asks the app
    /// for them ([`FileTree::on_load`]), which hands them over with
    /// [`FileTreeHandle::set_children`].
    ///
    /// [`FileTree::on_load`]: super::FileTree::on_load
    /// [`FileTreeHandle::set_children`]: super::FileTreeHandle::set_children
    pub fn unloaded(key: NodeKey, label: impl Into<String>) -> TreeNode {
        TreeNode {
            key,
            label: label.into(),
            is_dir: true,
            loaded: false,
            children: Vec::new(),
        }
    }

    /// The node with `key` in this subtree.
    pub fn find(&self, key: NodeKey) -> Option<&TreeNode> {
        if self.key == key {
            return Some(self);
        }
        self.children.iter().find_map(|c| c.find(key))
    }
}

/// How a selection gesture combines with the selection there is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectOp {
    /// Just this row (a plain click, an arrow key).
    Replace,
    /// This row in or out, the rest kept (the primary modifier, Space).
    Toggle,
    /// The rows from the anchor to this one (Shift).
    Range,
}

/// No entry: the end of a chain, a root's parent.
pub(super) const NONE: u32 = u32::MAX;

/// A folder.
const DIR: u8 = 1;
/// An open folder.
const OPEN: u8 = 1 << 1;
/// A folder whose children have not come yet.
const UNLOADED: u8 = 1 << 2;
/// A folder whose children were asked for.
const LOADING: u8 = 1 << 3;
/// A selected node.
const SELECTED: u8 = 1 << 4;
/// A freed entry, waiting for reuse.
const FREE: u8 = 1 << 5;

/// One node in the arena.
#[derive(Debug, Clone, Copy)]
struct Entry {
    key: NodeKey,
    parent: u32,
    first: u32,
    next: u32,
    /// Where its label starts in the label buffer, and how long it is.
    name: u32,
    name_len: u32,
    depth: u16,
    flags: u8,
}

/// The whole tree as one arena.
#[derive(Debug, Default)]
pub(super) struct Forest {
    entries: Vec<Entry>,
    /// Every label, end to end.
    names: String,
    /// The bytes of `names` no entry uses any more.
    dead_names: usize,
    index: HashMap<NodeKey, u32>,
    /// The first root, the rest its siblings.
    first_root: u32,
    /// Freed entries.
    free: Vec<u32>,
    /// The selected entries.
    selected: Vec<u32>,
}

impl Forest {
    /// The arena of `roots`, taking their labels, with the folders `open`
    /// names open.
    pub(super) fn new(roots: Vec<TreeNode>, open: impl IntoIterator<Item = NodeKey>) -> Forest {
        let mut forest = Forest {
            first_root: NONE,
            ..Forest::default()
        };
        forest.first_root = forest.attach(roots, NONE, 0);
        for key in open {
            if let Some(n) = forest.find(key) {
                forest.set_open(n, true);
            }
        }
        forest
    }

    /// Takes `nodes` in as the children of `parent` (the roots under
    /// [`NONE`]) at `depth`, linked in order, and returns the first. Walks
    /// with its own stack, so a deep tree does not recurse.
    fn attach(&mut self, nodes: Vec<TreeNode>, parent: u32, depth: u16) -> u32 {
        // Each frame: the nodes left to take, their parent, their depth and
        // the entry taken last among them.
        let mut stack = vec![(nodes.into_iter(), parent, depth, NONE)];
        let mut first = NONE;
        while let Some(top) = stack.last_mut() {
            let Some(node) = top.0.next() else {
                stack.pop();
                continue;
            };
            let (parent, depth, prev) = (top.1, top.2, top.3);
            let n = self.put(&node, parent, depth);
            top.3 = n;
            if prev != NONE {
                self.entries[prev as usize].next = n;
            } else {
                if parent != NONE {
                    self.entries[parent as usize].first = n;
                }
                if stack.len() == 1 {
                    first = n;
                }
            }
            if !node.children.is_empty() {
                stack.push((node.children.into_iter(), n, depth.saturating_add(1), NONE));
            }
        }
        first
    }

    /// An entry for `node` under `parent`, its label copied in.
    fn put(&mut self, node: &TreeNode, parent: u32, depth: u16) -> u32 {
        let name = self.names.len() as u32;
        self.names.push_str(&node.label);
        let mut flags = 0;
        if node.is_dir {
            flags |= DIR;
            if !node.loaded {
                flags |= UNLOADED;
            }
        }
        let entry = Entry {
            key: node.key,
            parent,
            first: NONE,
            next: NONE,
            name,
            name_len: node.label.len() as u32,
            depth,
            flags,
        };
        let n = match self.free.pop() {
            Some(n) => {
                self.entries[n as usize] = entry;
                n
            }
            None => {
                self.entries.push(entry);
                (self.entries.len() - 1) as u32
            }
        };
        // A key given twice names the later node.
        self.index.insert(node.key, n);
        n
    }

    /// The entry of `key`.
    pub(super) fn find(&self, key: NodeKey) -> Option<u32> {
        self.index.get(&key).copied()
    }

    /// How many nodes it holds.
    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len() - self.free.len()
    }

    pub(super) fn key(&self, n: u32) -> NodeKey {
        self.entries[n as usize].key
    }

    pub(super) fn label(&self, n: u32) -> &str {
        let e = &self.entries[n as usize];
        &self.names[e.name as usize..(e.name + e.name_len) as usize]
    }

    pub(super) fn depth(&self, n: u32) -> u16 {
        self.entries[n as usize].depth
    }

    pub(super) fn parent(&self, n: u32) -> Option<u32> {
        let p = self.entries[n as usize].parent;
        (p != NONE).then_some(p)
    }

    fn flag(&self, n: u32, flag: u8) -> bool {
        self.entries[n as usize].flags & flag != 0
    }

    fn set_flag(&mut self, n: u32, flag: u8, on: bool) {
        let flags = &mut self.entries[n as usize].flags;
        if on {
            *flags |= flag;
        } else {
            *flags &= !flag;
        }
    }

    pub(super) fn is_dir(&self, n: u32) -> bool {
        self.flag(n, DIR)
    }

    pub(super) fn is_open(&self, n: u32) -> bool {
        self.flag(n, OPEN)
    }

    /// Whether a folder's children have not come yet.
    #[cfg(test)]
    pub(super) fn is_unloaded(&self, n: u32) -> bool {
        self.flag(n, UNLOADED)
    }

    /// Whether folder `n` still waits for its children and was not asked for
    /// them before; marks it asked.
    pub(super) fn ask_children(&mut self, n: u32) -> bool {
        let ask = self.flag(n, UNLOADED) && !self.flag(n, LOADING);
        self.set_flag(n, LOADING, true);
        ask
    }

    /// Opens or closes folder `n`; whether that changed it.
    pub(super) fn set_open(&mut self, n: u32, open: bool) -> bool {
        if !self.is_dir(n) || self.is_open(n) == open {
            return false;
        }
        self.set_flag(n, OPEN, open);
        true
    }

    /// Whether every folder above `n` is open, so `n` has a row.
    pub(super) fn shown(&self, n: u32) -> bool {
        let mut p = self.entries[n as usize].parent;
        while p != NONE {
            if !self.is_open(p) {
                return false;
            }
            p = self.entries[p as usize].parent;
        }
        true
    }

    /// Opens every folder above `n`; whether any was closed.
    pub(super) fn open_above(&mut self, n: u32) -> bool {
        let mut changed = false;
        let mut p = self.entries[n as usize].parent;
        while p != NONE {
            changed |= self.set_open(p, true);
            p = self.entries[p as usize].parent;
        }
        changed
    }

    /// Appends the rows the nodes under `n` show while it is open, in
    /// display order: its children, and theirs where they are open.
    pub(super) fn rows_under(&self, n: u32, out: &mut Vec<u32>) {
        if self.is_open(n) {
            self.rows_from(self.entries[n as usize].first, out);
        }
    }

    /// Every row the tree shows, into `out`.
    pub(super) fn rows(&self, out: &mut Vec<u32>) {
        out.clear();
        self.rows_from(self.first_root, out);
    }

    /// Appends the rows of the chain of siblings from `first`, and of what
    /// each open one holds.
    fn rows_from(&self, first: u32, out: &mut Vec<u32>) {
        let mut stack = vec![first];
        while let Some(top) = stack.last_mut() {
            let n = *top;
            if n == NONE {
                stack.pop();
                continue;
            }
            *top = self.entries[n as usize].next;
            out.push(n);
            if self.is_open(n) {
                stack.push(self.entries[n as usize].first);
            }
        }
    }

    /// Replaces folder `n`'s children with `nodes`, freeing the entries of
    /// those it held. A node handed over again under its key keeps its open
    /// and selected state.
    pub(super) fn set_children(&mut self, n: u32, nodes: Vec<TreeNode>) {
        let mut kept = Vec::new();
        let mut child = self.entries[n as usize].first;
        while child != NONE {
            let next = self.entries[child as usize].next;
            self.free_subtree(child, &mut kept);
            child = next;
        }
        self.entries[n as usize].first = NONE;
        self.entries[n as usize].flags &= !(UNLOADED | LOADING);
        let depth = self.entries[n as usize].depth.saturating_add(1);
        let first = self.attach(nodes, n, depth);
        self.entries[n as usize].first = first;
        for (key, flags) in kept {
            if let Some(m) = self.find(key) {
                if flags & OPEN != 0 {
                    self.set_open(m, true);
                }
                if flags & SELECTED != 0 {
                    self.set_selected(m, true);
                }
            }
        }
        if self.dead_names > self.names.len() / 2 {
            self.compact_names();
        }
    }

    /// Frees `n` and everything under it, noting the keys of those open or
    /// selected.
    fn free_subtree(&mut self, n: u32, kept: &mut Vec<(NodeKey, u8)>) {
        let mut stack = vec![n];
        while let Some(m) = stack.pop() {
            let e = self.entries[m as usize];
            let mut c = e.first;
            while c != NONE {
                stack.push(c);
                c = self.entries[c as usize].next;
            }
            if e.flags & (OPEN | SELECTED) != 0 {
                kept.push((e.key, e.flags));
            }
            if e.flags & SELECTED != 0
                && let Some(at) = self.selected.iter().position(|&s| s == m)
            {
                self.selected.swap_remove(at);
            }
            if self.index.get(&e.key) == Some(&m) {
                self.index.remove(&e.key);
            }
            self.dead_names += e.name_len as usize;
            self.entries[m as usize] = Entry {
                flags: FREE,
                first: NONE,
                next: NONE,
                parent: NONE,
                name_len: 0,
                ..e
            };
            self.free.push(m);
        }
    }

    /// Rewrites the label buffer with only the labels entries use.
    fn compact_names(&mut self) {
        let mut names = String::with_capacity(self.names.len() - self.dead_names);
        for e in &mut self.entries {
            if e.flags & FREE != 0 {
                continue;
            }
            let start = names.len() as u32;
            names.push_str(&self.names[e.name as usize..(e.name + e.name_len) as usize]);
            e.name = start;
        }
        self.names = names;
        self.dead_names = 0;
    }

    pub(super) fn is_selected(&self, n: u32) -> bool {
        self.flag(n, SELECTED)
    }

    /// Selects or deselects `n`; whether that changed it.
    pub(super) fn set_selected(&mut self, n: u32, on: bool) -> bool {
        if self.is_selected(n) == on {
            return false;
        }
        self.set_flag(n, SELECTED, on);
        if on {
            self.selected.push(n);
        } else if let Some(at) = self.selected.iter().position(|&s| s == n) {
            self.selected.swap_remove(at);
        }
        true
    }

    /// Selects nothing; whether anything was.
    pub(super) fn clear_selection(&mut self) -> bool {
        let any = !self.selected.is_empty();
        for n in std::mem::take(&mut self.selected) {
            self.set_flag(n, SELECTED, false);
        }
        any
    }

    /// Replaces every node with `roots`. A node handed over again under its
    /// key keeps its open, selected and asked-for state, the selection its
    /// order; the keys of those whose row reads otherwise now — another
    /// label, depth or kind — are returned.
    pub(super) fn replace(&mut self, roots: Vec<TreeNode>) -> Vec<NodeKey> {
        let was: HashMap<NodeKey, (String, u16, u8)> = self
            .index
            .iter()
            .map(|(&key, &n)| {
                let e = self.entries[n as usize];
                (key, (self.label(n).to_owned(), e.depth, e.flags & DIR))
            })
            .collect();
        let kept: Vec<(NodeKey, u8)> = self
            .entries
            .iter()
            .filter(|e| e.flags & FREE == 0 && e.flags & (OPEN | LOADING) != 0)
            .map(|e| (e.key, e.flags))
            .collect();
        let selected = self.selected_keys();
        *self = Forest::new(roots, std::iter::empty());
        for (key, flags) in kept {
            let Some(n) = self.find(key) else { continue };
            if flags & OPEN != 0 {
                self.set_open(n, true);
            }
            if flags & LOADING != 0 && self.flag(n, UNLOADED) {
                self.set_flag(n, LOADING, true);
            }
        }
        for key in selected {
            if let Some(n) = self.find(key) {
                self.set_selected(n, true);
            }
        }
        self.index
            .iter()
            .filter(|&(key, &n)| {
                let e = self.entries[n as usize];
                was.get(key).is_some_and(|(label, depth, dir)| {
                    label != self.label(n) || *depth != e.depth || *dir != e.flags & DIR
                })
            })
            .map(|(&key, _)| key)
            .collect()
    }

    /// Opens the folders `keys` names and closes every other; whether any
    /// changed.
    pub(super) fn open_exactly(&mut self, keys: &[NodeKey]) -> bool {
        let want: std::collections::HashSet<NodeKey> = keys.iter().copied().collect();
        let mut changed = false;
        for n in 0..self.entries.len() as u32 {
            let e = self.entries[n as usize];
            if e.flags & FREE == 0 {
                changed |= self.set_open(n, want.contains(&e.key));
            }
        }
        changed
    }

    /// The open folders' keys.
    pub(super) fn open_keys(&self) -> Vec<NodeKey> {
        self.entries
            .iter()
            .filter(|e| e.flags & FREE == 0 && e.flags & OPEN != 0)
            .map(|e| e.key)
            .collect()
    }

    /// The selected nodes' keys, in the order they were selected.
    pub(super) fn selected_keys(&self) -> Vec<NodeKey> {
        self.selected.iter().map(|&n| self.key(n)).collect()
    }

    /// How many nodes are selected.
    pub(super) fn selected_count(&self) -> usize {
        self.selected.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: NodeKey = NodeKey(0);
    const A: NodeKey = NodeKey(1);
    const B: NodeKey = NodeKey(2);
    const A1: NodeKey = NodeKey(11);
    const A2: NodeKey = NodeKey(12);

    /// `root` over a folder `a` (files `a1`, `a2`) and a file `b`.
    fn fixture() -> Vec<TreeNode> {
        vec![TreeNode::dir(
            ROOT,
            "root",
            vec![
                TreeNode::dir(
                    A,
                    "a",
                    vec![TreeNode::file(A1, "a1"), TreeNode::file(A2, "a2")],
                ),
                TreeNode::file(B, "b"),
            ],
        )]
    }

    fn keys(forest: &Forest) -> Vec<(NodeKey, u16)> {
        let mut rows = Vec::new();
        forest.rows(&mut rows);
        rows.iter()
            .map(|&n| (forest.key(n), forest.depth(n)))
            .collect()
    }

    #[test]
    fn rows_descend_only_open_folders_in_order() {
        let forest = Forest::new(fixture(), []);
        assert_eq!(keys(&forest), [(ROOT, 0)]);
        let forest = Forest::new(fixture(), [ROOT]);
        assert_eq!(keys(&forest), [(ROOT, 0), (A, 1), (B, 1)]);
        let forest = Forest::new(fixture(), [ROOT, A]);
        assert_eq!(keys(&forest), [(ROOT, 0), (A, 1), (A1, 2), (A2, 2), (B, 1)]);
        let a = forest.find(A).unwrap();
        assert_eq!(forest.label(a), "a");
        assert_eq!(forest.parent(a), forest.find(ROOT));
        assert_eq!(forest.len(), 5);
    }

    #[test]
    fn replacing_keeps_state_by_key_and_names_the_rows_that_read_otherwise() {
        let mut forest = Forest::new(fixture(), [ROOT, A]);
        let a1 = forest.find(A1).unwrap();
        forest.set_selected(a1, true);
        let mut stale = forest.replace(vec![TreeNode::dir(
            ROOT,
            "root",
            vec![
                TreeNode::dir(A, "renamed", vec![TreeNode::file(A1, "a1")]),
                TreeNode::file(A2, "a2"),
            ],
        )]);
        stale.sort_by_key(|k| k.0);
        assert_eq!(stale, [A, A2], "a relabelled, a2 a level up");
        assert_eq!(keys(&forest), [(ROOT, 0), (A, 1), (A1, 2), (A2, 1)]);
        assert_eq!(forest.selected_keys(), [A1], "still selected");
        assert!(forest.open_exactly(&[ROOT]));
        assert_eq!(forest.open_keys(), [ROOT]);
        assert!(!forest.open_exactly(&[ROOT]), "nothing changed");
    }

    #[test]
    fn several_roots_link_in_order() {
        let forest = Forest::new(
            vec![
                TreeNode::dir(A, "a", vec![TreeNode::file(A1, "a1")]),
                TreeNode::file(B, "b"),
                TreeNode::file(A2, "c"),
            ],
            [A],
        );
        assert_eq!(keys(&forest), [(A, 0), (A1, 1), (B, 0), (A2, 0)]);
    }

    #[test]
    fn a_folder_closed_with_its_parent_stays_open() {
        let mut forest = Forest::new(fixture(), [A]);
        assert_eq!(keys(&forest).len(), 1);
        let root = forest.find(ROOT).unwrap();
        forest.set_open(root, true);
        assert_eq!(keys(&forest).len(), 5, "a came back open");
        let a1 = forest.find(A1).unwrap();
        assert!(forest.shown(a1));
        forest.set_open(root, false);
        assert!(!forest.shown(a1));
        assert!(forest.open_above(a1));
        assert!(forest.shown(a1));
    }

    #[test]
    fn rows_under_a_folder_are_what_opening_it_adds() {
        let forest = Forest::new(fixture(), [ROOT, A]);
        let root = forest.find(ROOT).unwrap();
        let mut under = Vec::new();
        forest.rows_under(root, &mut under);
        let keys: Vec<NodeKey> = under.iter().map(|&n| forest.key(n)).collect();
        assert_eq!(keys, [A, A1, A2, B]);
    }

    #[test]
    fn children_come_later_and_replace_what_was_there() {
        let mut forest = Forest::new(
            vec![TreeNode::dir(
                ROOT,
                "root",
                vec![TreeNode::unloaded(A, "a"), TreeNode::file(B, "b")],
            )],
            [ROOT],
        );
        let a = forest.find(A).unwrap();
        assert!(forest.is_unloaded(a));
        assert!(forest.ask_children(a));
        assert!(!forest.ask_children(a), "asked once");
        forest.set_open(a, true);
        forest.set_children(
            a,
            vec![
                TreeNode::dir(NodeKey(20), "x", vec![TreeNode::file(NodeKey(21), "y")]),
                TreeNode::file(A1, "a1"),
            ],
        );
        assert!(!forest.is_unloaded(a));
        assert!(!forest.ask_children(a), "loaded: nothing to ask");
        let x = forest.find(NodeKey(20)).unwrap();
        forest.set_open(x, true);
        forest.set_selected(forest.find(NodeKey(21)).unwrap(), true);
        forest.set_selected(forest.find(A1).unwrap(), true);
        assert_eq!(
            keys(&forest),
            [
                (ROOT, 0),
                (A, 1),
                (NodeKey(20), 2),
                (NodeKey(21), 3),
                (A1, 2),
                (B, 1)
            ]
        );
        // Again, with `x` and `a1` still there: `x` stays open, `a1`
        // selected; `y` goes, and its selection with it.
        forest.set_children(
            a,
            vec![
                TreeNode::dir(NodeKey(20), "x", vec![]),
                TreeNode::file(A1, "a1"),
            ],
        );
        assert_eq!(forest.selected_keys(), [A1]);
        assert!(forest.find(NodeKey(21)).is_none());
        assert!(forest.is_open(forest.find(NodeKey(20)).unwrap()));
        assert_eq!(forest.len(), 5);
        assert_eq!(forest.label(forest.find(B).unwrap()), "b");
    }

    #[test]
    fn a_deep_chain_does_not_recurse() {
        let mut node = TreeNode::file(NodeKey(100_000), "leaf");
        for k in (0..100_000).rev() {
            node = TreeNode::dir(NodeKey(k), "d", vec![node]);
        }
        let forest = Forest::new(vec![node], (0..100_000).map(NodeKey));
        let mut rows = Vec::new();
        forest.rows(&mut rows);
        assert_eq!(rows.len(), 100_001);
        assert_eq!(forest.depth(*rows.last().unwrap()), u16::MAX);
    }

    #[test]
    fn selection_is_a_flag_with_a_list() {
        let mut forest = Forest::new(fixture(), [ROOT, A]);
        let (a1, b) = (forest.find(A1).unwrap(), forest.find(B).unwrap());
        assert!(forest.set_selected(a1, true));
        assert!(forest.set_selected(b, true));
        assert!(!forest.set_selected(b, true));
        assert_eq!(forest.selected_count(), 2);
        forest.set_selected(a1, false);
        assert_eq!(forest.selected_keys(), [B]);
        assert!(forest.clear_selection());
        assert!(!forest.is_selected(b));
    }
}
