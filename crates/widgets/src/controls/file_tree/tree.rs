//! The file tree's shared state and every edit to it.
//!
//! The handlers, the handle and the row builder share one [`Tree`]: the
//! [`Forest`], the rows it shows (entries, in display order), the cursor,
//! the selection anchor and the hovered row. An edit changes them at once,
//! in the handler, so the next key of the same frame sees it, and asks the
//! tree's structure hook ([`apply`]) to bring the list along: its count and
//! the looks of the rows it has mounted, both bounded by what changed and
//! what is on screen.

use std::cell::{Cell, RefCell};

use viso_ui::virtual_list::{ItemKey, set_item_count};
use viso_ui::{BuildCx, EventCx, NodeId, NodeStore, StateId, StateValue, StateWriter, StructureCx};

use super::build::{build_row, restyle_row};
use super::model::{Forest, NodeKey, SelectOp, TreeNode};
use super::{FileTreeStyle, SelectMode};

/// What the structure hook has to bring the list along to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Pending(u8);

impl Pending {
    /// The rows changed: the list's count, and which rows its keys name.
    pub(super) const ROWS: Pending = Pending(1);
    /// Selection, cursor, hover or focus changed: the mounted rows' looks.
    pub(super) const LOOKS: Pending = Pending(1 << 1);
    /// The cursor's row comes into view.
    pub(super) const REVEAL: Pending = Pending(1 << 2);

    fn has(self, other: Pending) -> bool {
        self.0 & other.0 != 0
    }
}

impl std::ops::BitOr for Pending {
    type Output = Pending;
    fn bitor(self, other: Pending) -> Pending {
        Pending(self.0 | other.0)
    }
}

/// What the build made that the edits reach: the list and the cell that
/// wakes the hook.
#[derive(Debug, Clone, Copy)]
pub(super) struct Built {
    pub(super) viewport: NodeId,
    pub(super) canvas: NodeId,
    pub(super) revision: StateId,
}

type OnSelect = Box<dyn FnMut(&mut EventCx<'_>, &[NodeKey])>;
type OnKey = Box<dyn FnMut(&mut EventCx<'_>, NodeKey)>;

/// The handlers an app gave the tree.
#[derive(Default)]
pub(super) struct Handlers {
    pub(super) on_select: Option<OnSelect>,
    pub(super) on_activate: Option<OnKey>,
    pub(super) on_load: Option<OnKey>,
    pub(super) on_open: Option<OnSelect>,
}

/// One file tree's state.
pub(super) struct Tree {
    pub(super) forest: RefCell<Forest>,
    /// The entries the tree shows, in display order: row `i` is `rows[i]`.
    pub(super) rows: RefCell<Vec<u32>>,
    pub(super) style: FileTreeStyle,
    pub(super) mode: SelectMode,
    /// The cursor's entry and its row.
    cursor: Cell<Option<(u32, usize)>>,
    /// Where a Shift range grows from: an entry and its row.
    anchor: Cell<Option<(u32, usize)>>,
    /// The entry under the pointer.
    pub(super) hovered: Cell<Option<u32>>,
    /// Whether the tree holds the focus.
    pub(super) focused: Cell<bool>,
    pending: Cell<Pending>,
    pub(super) built: Cell<Option<Built>>,
    handlers: RefCell<Handlers>,
    /// Reused: the rows an open folder adds.
    scratch: RefCell<Vec<u32>>,
    /// The keys whose rows read otherwise since they were built: the hook
    /// builds those mounted again.
    stale: RefCell<Vec<NodeKey>>,
}

impl Tree {
    pub(super) fn new(
        roots: Vec<TreeNode>,
        open: Vec<NodeKey>,
        selected: &[NodeKey],
        style: FileTreeStyle,
        mode: SelectMode,
        handlers: Handlers,
    ) -> Tree {
        let mut forest = Forest::new(roots, open);
        let chosen = match mode {
            SelectMode::Single => selected.last().map_or(&[][..], std::slice::from_ref),
            SelectMode::Multi => selected,
        };
        for &key in chosen {
            if let Some(n) = forest.find(key) {
                forest.set_selected(n, true);
            }
        }
        let mut rows = Vec::new();
        forest.rows(&mut rows);
        Tree {
            forest: RefCell::new(forest),
            rows: RefCell::new(rows),
            style,
            mode,
            cursor: Cell::new(None),
            anchor: Cell::new(None),
            hovered: Cell::new(None),
            focused: Cell::new(false),
            pending: Cell::new(Pending::default()),
            built: Cell::new(None),
            handlers: RefCell::new(handlers),
            scratch: RefCell::new(Vec::new()),
            stale: RefCell::new(Vec::new()),
        }
    }

    /// How many rows it shows.
    pub(super) fn row_count(&self) -> usize {
        self.rows.borrow().len()
    }

    /// Row `i`'s entry.
    pub(super) fn entry(&self, i: usize) -> Option<u32> {
        self.rows.borrow().get(i).copied()
    }

    /// Row `i`'s key, as the list knows it.
    pub(super) fn item_key(&self, i: usize) -> ItemKey {
        let n = self.entry(i);
        ItemKey(n.map_or(u64::MAX - i as u64, |n| self.forest.borrow().key(n).0))
    }

    /// The cursor's row.
    pub(super) fn cursor_row(&self) -> Option<usize> {
        self.cursor.get().map(|(_, r)| r)
    }

    /// The cursor's entry.
    pub(super) fn cursor_entry(&self) -> Option<u32> {
        self.cursor.get().map(|(n, _)| n)
    }

    /// The row entry `n` shows on, found by walking the rows: cold.
    fn row_of(&self, n: u32) -> Option<usize> {
        if let Some((c, r)) = self.cursor.get()
            && c == n
        {
            return Some(r);
        }
        self.rows.borrow().iter().position(|&m| m == n)
    }

    /// Ask the hook for `pending`, waking it through the revision cell.
    pub(super) fn ask(&self, w: &mut dyn StateWriter, pending: Pending) {
        let Some(built) = self.built.get() else {
            self.pending.set(self.pending.get() | pending);
            return;
        };
        self.pending.set(self.pending.get() | pending);
        let n = match w.read(built.revision) {
            Some(StateValue::Int(n)) => n,
            _ => 0,
        };
        w.set(built.revision, StateValue::Int(n.wrapping_add(1)));
    }

    /// Open or close the folder on row `r`. Opening one whose children have
    /// not come asks the app for them.
    pub(super) fn set_open_row(&self, ev: &mut EventCx<'_>, r: usize, open: bool) {
        let Some(n) = self.entry(r) else {
            return;
        };
        let (key, ask) = {
            let mut forest = self.forest.borrow_mut();
            if !forest.set_open(n, open) {
                return;
            }
            (forest.key(n), open && forest.ask_children(n))
        };
        self.respan(r);
        self.ask(ev, Pending::ROWS | Pending::LOOKS);
        self.tell_open(ev);
        if ask {
            self.load(ev, key);
        }
    }

    /// Lay the rows under row `r`'s entry anew: drop the ones it showed and
    /// put in the ones it shows now. The cursor, the anchor and the hover
    /// follow their entries; one whose row went lands on row `r`.
    fn respan(&self, r: usize) {
        let forest = self.forest.borrow();
        let mut rows = self.rows.borrow_mut();
        let n = rows[r];
        let depth = forest.depth(n);
        let end = r
            + 1
            + rows[r + 1..]
                .iter()
                .position(|&m| forest.depth(m) <= depth)
                .unwrap_or(rows.len() - r - 1);
        let mut scratch = self.scratch.borrow_mut();
        scratch.clear();
        forest.rows_under(n, &mut scratch);
        let added = scratch.len();
        rows.splice(r + 1..end, scratch.drain(..));
        let removed = end - r - 1;
        let follow = |at: Option<(u32, usize)>| {
            at.map(|(m, i)| {
                if i <= r {
                    (m, i)
                } else if i < end {
                    (n, r)
                } else {
                    (m, i + added - removed)
                }
            })
        };
        self.cursor.set(follow(self.cursor.get()));
        self.anchor.set(follow(self.anchor.get()));
        if self.hovered.get().is_some_and(|m| !forest.shown(m)) {
            self.hovered.set(None);
        }
    }

    /// Open or close the folder `key`, wherever it is.
    pub(super) fn set_open_key(&self, ev: &mut EventCx<'_>, key: NodeKey, open: bool) {
        let Some(n) = self.forest.borrow().find(key) else {
            return;
        };
        let shown = self.forest.borrow().shown(n);
        if shown {
            if let Some(r) = self.row_of(n) {
                self.set_open_row(ev, r, open);
            }
            return;
        }
        // A folder under a closed one shows no rows yet: its state waits.
        let (changed, ask) = {
            let mut forest = self.forest.borrow_mut();
            let changed = forest.set_open(n, open);
            (changed, changed && open && forest.ask_children(n))
        };
        if changed {
            self.tell_open(ev);
        }
        if ask {
            self.load(ev, key);
        }
    }

    /// Flip the folder `key`.
    pub(super) fn toggle_key(&self, ev: &mut EventCx<'_>, key: NodeKey) {
        let open = {
            let forest = self.forest.borrow();
            let Some(n) = forest.find(key) else {
                return;
            };
            forest.is_open(n)
        };
        self.set_open_key(ev, key, !open);
    }

    /// Replace folder `key`'s children with `nodes`.
    pub(super) fn set_children(&self, ev: &mut EventCx<'_>, key: NodeKey, nodes: Vec<TreeNode>) {
        let Some(n) = self.forest.borrow().find(key) else {
            return;
        };
        if !self.forest.borrow().is_dir(n) {
            return;
        }
        let before = self.forest.borrow().selected_count();
        let shown = {
            let mut forest = self.forest.borrow_mut();
            forest.set_children(n, nodes);
            forest.shown(n)
        };
        // The rows of the old children name freed entries: lay them anew.
        let r = shown
            .then(|| self.rows.borrow().iter().position(|&m| m == n))
            .flatten();
        if let Some(r) = r {
            self.respan(r);
        }
        self.ask(ev, Pending::ROWS | Pending::LOOKS);
        if self.forest.borrow().selected_count() != before {
            self.tell_selection(ev);
        }
    }

    /// Move the cursor to row `r` and select as `op` says, `None` to leave
    /// the selection be.
    pub(super) fn go(&self, ev: &mut EventCx<'_>, r: usize, op: Option<SelectOp>) {
        let Some(n) = self.entry(r) else {
            return;
        };
        self.cursor.set(Some((n, r)));
        if let Some(op) = op {
            self.select_row(ev, r, op);
        }
        self.ask(ev, Pending::LOOKS | Pending::REVEAL);
    }

    /// Select row `r` as `op` says, the mode allowing.
    pub(super) fn select_row(&self, ev: &mut EventCx<'_>, r: usize, op: SelectOp) {
        let Some(n) = self.entry(r) else {
            return;
        };
        let op = match self.mode {
            SelectMode::Single => SelectOp::Replace,
            SelectMode::Multi => op,
        };
        let changed = {
            let mut forest = self.forest.borrow_mut();
            match op {
                SelectOp::Replace => {
                    let only = forest.selected_count() == 1 && forest.is_selected(n);
                    if only {
                        false
                    } else {
                        forest.clear_selection();
                        forest.set_selected(n, true)
                    }
                }
                SelectOp::Toggle => {
                    let on = !forest.is_selected(n);
                    forest.set_selected(n, on)
                }
                SelectOp::Range => {
                    let (_, from) = self.anchor.get().unwrap_or((n, r));
                    let (lo, hi) = (from.min(r), from.max(r));
                    forest.clear_selection();
                    let rows = self.rows.borrow();
                    for &m in &rows[lo..=hi.min(rows.len() - 1)] {
                        forest.set_selected(m, true);
                    }
                    true
                }
            }
        };
        if op != SelectOp::Range {
            self.anchor.set(Some((n, r)));
        }
        if changed {
            self.ask(ev, Pending::LOOKS);
            self.tell_selection(ev);
        }
    }

    /// Select every row, a multiple selection's.
    pub(super) fn select_all(&self, ev: &mut EventCx<'_>) {
        if self.mode != SelectMode::Multi {
            return;
        }
        {
            let mut forest = self.forest.borrow_mut();
            for &m in self.rows.borrow().iter() {
                forest.set_selected(m, true);
            }
        }
        self.ask(ev, Pending::LOOKS);
        self.tell_selection(ev);
    }

    /// Select `key` as `op` says, wherever it is: a node under a closed folder
    /// has no row to range over, so a range from it selects it alone.
    pub(super) fn select_key(&self, ev: &mut EventCx<'_>, key: NodeKey, op: SelectOp) {
        let Some(n) = self.forest.borrow().find(key) else {
            return;
        };
        let shown = self.forest.borrow().shown(n);
        if let Some(r) = shown.then(|| self.row_of(n)).flatten() {
            self.select_row(ev, r, op);
            self.cursor.set(Some((n, r)));
            return;
        }
        {
            let mut forest = self.forest.borrow_mut();
            if op == SelectOp::Toggle && self.mode == SelectMode::Multi {
                let on = !forest.is_selected(n);
                forest.set_selected(n, on);
            } else {
                forest.clear_selection();
                forest.set_selected(n, true);
            }
        }
        self.ask(ev, Pending::LOOKS);
        self.tell_selection(ev);
    }

    /// Open the folders above `key`, put the cursor on it and bring it into
    /// view.
    pub(super) fn reveal(&self, ev: &mut EventCx<'_>, key: NodeKey) {
        let Some(n) = self.forest.borrow().find(key) else {
            return;
        };
        if self.forest.borrow_mut().open_above(n) {
            self.relay();
            self.ask(ev, Pending::ROWS);
            self.tell_open(ev);
        }
        if let Some(r) = self.row_of(n) {
            self.cursor.set(Some((n, r)));
        }
        self.ask(ev, Pending::LOOKS | Pending::REVEAL);
    }

    /// Lay every row anew, the cursor and the anchor following their
    /// entries; one whose entry has no row any more goes.
    fn relay(&self) {
        let forest = self.forest.borrow();
        let mut rows = self.rows.borrow_mut();
        forest.rows(&mut rows);
        let refind = |at: Option<(u32, usize)>| {
            at.and_then(|(m, _)| rows.iter().position(|&x| x == m).map(|i| (m, i)))
        };
        self.cursor.set(refind(self.cursor.get()));
        self.anchor.set(refind(self.anchor.get()));
        if self.hovered.get().is_some_and(|m| !forest.shown(m)) {
            self.hovered.set(None);
        }
    }

    /// Replace every node with `roots`, as code tells it: a node handed over
    /// again under its key keeps its open and selected state, the cursor and
    /// the anchor stay on their keys, and nothing is reported.
    pub(super) fn replace(&self, w: &mut dyn StateWriter, roots: Vec<TreeNode>) {
        let key_of = |at: Option<(u32, usize)>| at.map(|(n, _)| self.forest.borrow().key(n));
        let (cursor, anchor) = (key_of(self.cursor.get()), key_of(self.anchor.get()));
        let stale = self.forest.borrow_mut().replace(roots);
        self.stale.borrow_mut().extend(stale);
        {
            let forest = self.forest.borrow();
            let mut rows = self.rows.borrow_mut();
            forest.rows(&mut rows);
            let at = |key: Option<NodeKey>| {
                let n = forest.find(key?)?;
                rows.iter().position(|&m| m == n).map(|r| (n, r))
            };
            self.cursor.set(at(cursor));
            self.anchor.set(at(anchor));
            self.hovered.set(None);
        }
        self.ask(w, Pending::ROWS | Pending::LOOKS);
    }

    /// Select exactly `keys`, as code tells it: nothing is reported.
    pub(super) fn set_selected_keys(&self, w: &mut dyn StateWriter, keys: &[NodeKey]) {
        {
            let mut forest = self.forest.borrow_mut();
            if forest.selected_keys() == keys {
                return;
            }
            forest.clear_selection();
            let keys = match self.mode {
                SelectMode::Single => keys.last().map_or(&[][..], std::slice::from_ref),
                SelectMode::Multi => keys,
            };
            for &key in keys {
                if let Some(n) = forest.find(key) {
                    forest.set_selected(n, true);
                }
            }
        }
        self.ask(w, Pending::LOOKS);
    }

    /// Open exactly the folders `keys` names, as code tells it: nothing is
    /// reported, and a folder whose children have not come does not ask for
    /// them.
    pub(super) fn set_open_keys(&self, w: &mut dyn StateWriter, keys: &[NodeKey]) {
        if !self.forest.borrow_mut().open_exactly(keys) {
            return;
        }
        self.relay();
        self.ask(w, Pending::ROWS | Pending::LOOKS);
    }

    /// The open folders' keys.
    pub(super) fn open_keys(&self) -> Vec<NodeKey> {
        self.forest.borrow().open_keys()
    }

    /// Tell the app the open folders.
    fn tell_open(&self, ev: &mut EventCx<'_>) {
        let Some(mut on_open) = self.handlers.borrow_mut().on_open.take() else {
            return;
        };
        let keys = self.forest.borrow().open_keys();
        on_open(ev, &keys);
        self.handlers.borrow_mut().on_open.get_or_insert(on_open);
    }

    /// Tell the app the selection. A handler is taken out while it runs, so
    /// it can drive the tree again.
    fn tell_selection(&self, ev: &mut EventCx<'_>) {
        let Some(mut on_select) = self.handlers.borrow_mut().on_select.take() else {
            return;
        };
        let keys = self.forest.borrow().selected_keys();
        on_select(ev, &keys);
        self.handlers
            .borrow_mut()
            .on_select
            .get_or_insert(on_select);
    }

    /// Ask the app for folder `key`'s children.
    fn load(&self, ev: &mut EventCx<'_>, key: NodeKey) {
        let Some(mut on_load) = self.handlers.borrow_mut().on_load.take() else {
            return;
        };
        on_load(ev, key);
        self.handlers.borrow_mut().on_load.get_or_insert(on_load);
    }

    /// Tell the app row `r` was activated: a file opened.
    pub(super) fn activate(&self, ev: &mut EventCx<'_>, r: usize) {
        let Some(n) = self.entry(r) else {
            return;
        };
        let key = self.forest.borrow().key(n);
        let Some(mut on_activate) = self.handlers.borrow_mut().on_activate.take() else {
            return;
        };
        on_activate(ev, key);
        self.handlers
            .borrow_mut()
            .on_activate
            .get_or_insert(on_activate);
    }

    /// The selected keys.
    pub(super) fn selected(&self) -> Vec<NodeKey> {
        self.forest.borrow().selected_keys()
    }

    /// The key under the cursor.
    pub(super) fn cursor_key(&self) -> Option<NodeKey> {
        self.cursor_entry().map(|n| self.forest.borrow().key(n))
    }

    /// Put the cursor on `key` if it has a row.
    pub(super) fn focus_key(&self, ev: &mut EventCx<'_>, key: NodeKey) {
        let Some(n) = self.forest.borrow().find(key) else {
            return;
        };
        let shown = self.forest.borrow().shown(n);
        if let Some(r) = shown.then(|| self.row_of(n)).flatten() {
            self.go(ev, r, None);
        }
    }
}

/// Bring the list along to what the edits since the last run changed.
pub(super) fn apply(tree: &Tree, s: &mut StructureCx<'_>) {
    let pending = tree.pending.replace(Pending::default());
    let Some(built) = tree.built.get() else {
        return;
    };
    if pending.has(Pending::ROWS) {
        let count = tree.row_count();
        set_item_count(s.lists, built.viewport, count);
        // The same count can name other rows: the list asks its keys again.
        if let Some(list) = s.lists.get_mut(built.viewport) {
            list.mark_data_dirty();
        }
    }
    if pending.has(Pending::REVEAL)
        && let Some(r) = tree.cursor_row()
        && let Some(list) = s.lists.get_mut(built.viewport)
    {
        list.show_index(r);
    }
    rebuild_stale(tree, built.viewport, s);
    restyle_mounted(tree, built.viewport, s);
}

/// Build again the mounted rows whose entries read otherwise now.
fn rebuild_stale(tree: &Tree, viewport: NodeId, s: &mut StructureCx<'_>) {
    let stale = std::mem::take(&mut *tree.stale.borrow_mut());
    if stale.is_empty() {
        return;
    }
    let Some(list) = s.lists.get(viewport) else {
        return;
    };
    let hosts: Vec<(NodeKey, NodeId)> = list
        .mounted_keys()
        .map(|(key, host)| (NodeKey(key.0), host))
        .filter(|(key, _)| stale.contains(key))
        .collect();
    let mut scratch = Vec::new();
    for (key, host) in hosts {
        let Some(n) = tree.forest.borrow().find(key) else {
            continue;
        };
        let kids: Vec<NodeId> = s.store.arena().children(host).collect();
        for kid in kids {
            s.store.free_tree(kid, &mut *s.effects, &mut scratch);
        }
        let mut cx = BuildCx::with_parent(s.store, s.states, s.bindings, host);
        build_row(&mut cx, tree, n);
    }
}

/// Restyle every row the list has mounted, found by its key.
fn restyle_mounted(tree: &Tree, viewport: NodeId, s: &mut StructureCx<'_>) {
    let Some(list) = s.lists.get(viewport) else {
        return;
    };
    let forest = tree.forest.borrow();
    for (key, host) in list.mounted_keys() {
        if let Some(n) = forest.find(NodeKey(key.0)) {
            restyle_host(tree, &forest, n, host, s.store);
        }
    }
}

fn restyle_host(tree: &Tree, forest: &Forest, n: u32, host: NodeId, store: &mut NodeStore) {
    if let Some(body) = store.arena().first_child(host) {
        restyle_row(tree, forest, n, body, store);
    }
}
