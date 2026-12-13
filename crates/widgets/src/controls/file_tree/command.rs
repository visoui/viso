//! [`FileTreeHandle`]: what an app drives a built tree with.

use std::rc::Rc;

use viso_ui::{Controls, EventCx};

use super::model::{NodeKey, SelectOp, TreeNode};
use super::tree::Tree;

viso_ui::control_handle! {
    /// Drives a built [`FileTree`](super::FileTree): opens and closes its
    /// folders, moves its cursor and selection, hands over the children of
    /// a folder that asked for them, and reads what is selected. A key that
    /// names no node does nothing.
    ///
    /// `Copy`, an id alone: `build` returns it, or mint one first with
    /// [`BuildCx::handle`](viso_ui::BuildCx::handle) for closures declared
    /// before the tree. Once the tree is gone, every call does nothing.
    pub struct FileTreeHandle;
}

/// What a built tree's handle reaches.
pub(super) struct FileTreeParts(pub(super) Rc<Tree>);

impl FileTreeHandle {
    fn with(self, ev: &mut EventCx<'_>, f: impl FnOnce(&Tree, &mut EventCx<'_>)) {
        if let Some(parts) = ev.control::<FileTreeParts>(self.0) {
            f(&parts.0, ev);
        }
    }

    /// Open folder `key` if it is closed, close it if it is open.
    pub fn toggle(self, ev: &mut EventCx<'_>, key: NodeKey) {
        self.with(ev, |tree, ev| tree.toggle_key(ev, key));
    }

    /// Open folder `key`. One whose children have not come asks for them
    /// ([`FileTree::on_load`](super::FileTree::on_load)).
    pub fn expand(self, ev: &mut EventCx<'_>, key: NodeKey) {
        self.with(ev, |tree, ev| tree.set_open_key(ev, key, true));
    }

    /// Close folder `key`. The folders under it keep their own state for
    /// when it opens again.
    pub fn collapse(self, ev: &mut EventCx<'_>, key: NodeKey) {
        self.with(ev, |tree, ev| tree.set_open_key(ev, key, false));
    }

    /// Put the cursor on `key`, if it has a row, leaving the selection be.
    pub fn focus(self, ev: &mut EventCx<'_>, key: NodeKey) {
        self.with(ev, |tree, ev| tree.focus_key(ev, key));
    }

    /// Select `key` as `op` says, and put the cursor on it.
    pub fn select(self, ev: &mut EventCx<'_>, key: NodeKey, op: SelectOp) {
        self.with(ev, |tree, ev| tree.select_key(ev, key, op));
    }

    /// Open the folders above `key`, put the cursor on it and scroll it
    /// into view.
    pub fn reveal(self, ev: &mut EventCx<'_>, key: NodeKey) {
        self.with(ev, |tree, ev| tree.reveal(ev, key));
    }

    /// Hand over folder `key`'s children, replacing those it had: the answer
    /// to [`FileTree::on_load`](super::FileTree::on_load), or a folder read
    /// again. A node handed over again under its key keeps its state.
    pub fn set_children(self, ev: &mut EventCx<'_>, key: NodeKey, children: Vec<TreeNode>) {
        self.with(ev, |tree, ev| tree.set_children(ev, key, children));
    }

    /// The selected keys, in the order they were selected.
    pub fn selected(self, cx: &impl Controls) -> Vec<NodeKey> {
        cx.control::<FileTreeParts>(self.0)
            .map(|parts| parts.0.selected())
            .unwrap_or_default()
    }

    /// The key under the cursor.
    pub fn cursor(self, cx: &impl Controls) -> Option<NodeKey> {
        cx.control::<FileTreeParts>(self.0)
            .and_then(|parts| parts.0.cursor_key())
    }
}
