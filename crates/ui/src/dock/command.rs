//! The dock's shared parts and its [`DockHandle`].
//!
//! The parts hold the arrangement — the tree, the panel hosts, their titles —
//! and what the current build of it left: the tab groups a drag drops onto and
//! each tab's nodes. A handler edits the tree and either changes nodes in
//! place (a tab shown) or asks for the structure to be built again (a panel
//! moved), which a structure hook does in the same frame.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use crate::{Controls, EventCx, NodeId, Rect, StateId, StateValue, StateWriter};

use super::tree::{DockTree, DropPart, PanelKey};
use super::{DockStyle, OnDockChange, Titles};

/// A tab group the build made: its node, its strip's, and its panels.
#[derive(Debug, Clone)]
pub(super) struct Zone {
    pub(super) node: NodeId,
    pub(super) strip: Option<NodeId>,
    pub(super) panels: Vec<PanelKey>,
}

/// A tab's nodes: the tab, its title, and the marks that light it when
/// selected or keep its place when not.
#[derive(Debug, Clone, Copy)]
pub(super) struct TabNodes {
    pub(super) tab: NodeId,
    pub(super) text: NodeId,
    pub(super) lit: NodeId,
    pub(super) unlit: NodeId,
}

/// What the current build of the tree left.
#[derive(Default)]
pub(super) struct Skeleton {
    pub(super) zones: Vec<Zone>,
    pub(super) tabs: HashMap<PanelKey, TabNodes>,
}

/// The nodes the dock keeps for its life, inside its own: a stack of the
/// body under the layer.
#[derive(Debug, Clone, Copy)]
pub(super) struct Frame {
    /// What the splits and tab groups are built into.
    pub(super) body: NodeId,
    /// The layer over the body, holding the drop hint and floating panels.
    pub(super) layer: NodeId,
    pub(super) hint: NodeId,
    /// Where hosts not placed wait, hidden.
    pub(super) shelf: NodeId,
}

/// The arrangement and what built it.
pub(super) struct DockState {
    pub(super) tree: DockTree,
    /// Each panel's host, in the order the panels were given.
    pub(super) hosts: Vec<(PanelKey, NodeId)>,
    pub(super) titles: Titles,
    pub(super) style: DockStyle,
    pub(super) on_change: Option<OnDockChange>,
    pub(super) skeleton: Skeleton,
    /// The hosts of panels the dock no longer holds, which the next build
    /// frees.
    pub(super) retired: Vec<NodeId>,
}

impl DockState {
    pub(super) fn host(&self, key: PanelKey) -> Option<NodeId> {
        self.hosts.iter().find(|(k, _)| *k == key).map(|&(_, n)| n)
    }

    pub(super) fn keys(&self) -> Vec<PanelKey> {
        self.hosts.iter().map(|&(k, _)| k).collect()
    }
}

/// What a built dock's handlers and its handle share.
pub(super) struct DockParts {
    pub(super) me: DockHandle,
    pub(super) frame: Frame,
    /// Changed to have the structure built again.
    pub(super) rev: StateId,
    /// Changed to have the tabs shown again: which is selected, their titles.
    pub(super) shown: StateId,
    /// Where the drop hint shows: `zone * 8 + part`, or `-1` for nowhere.
    pub(super) hint_at: StateId,
    pub(super) revs: Cell<i32>,
    pub(super) state: RefCell<DockState>,
}

/// A drop part as the hint cell holds it.
pub(super) fn part_index(part: DropPart) -> i32 {
    match part {
        DropPart::Left => 0,
        DropPart::Right => 1,
        DropPart::Top => 2,
        DropPart::Bottom => 3,
        DropPart::Center => 4,
        DropPart::TabBar => 5,
    }
}

pub(super) fn part_of(index: i32) -> DropPart {
    match index {
        0 => DropPart::Left,
        1 => DropPart::Right,
        2 => DropPart::Top,
        3 => DropPart::Bottom,
        4 => DropPart::Center,
        _ => DropPart::TabBar,
    }
}

impl DockParts {
    /// Has the structure built again from the tree.
    pub(super) fn restructure(&self, w: &mut dyn StateWriter) {
        self.bump(w, self.rev);
    }

    /// Has the tabs shown again as the tree and the titles say.
    pub(super) fn reshow(&self, w: &mut dyn StateWriter) {
        self.bump(w, self.shown);
    }

    fn bump(&self, w: &mut dyn StateWriter, cell: StateId) {
        let next = self.revs.get().wrapping_add(1);
        self.revs.set(next);
        w.set(cell, StateValue::Int(next));
    }

    /// Shows the tab `key` in its group, its siblings hidden. Whether it was
    /// in a group and not shown already.
    pub(super) fn select(&self, w: &mut dyn StateWriter, key: PanelKey) -> bool {
        let changed = {
            let mut state = self.state.borrow_mut();
            let before = super::build::selected(&state.tree, key);
            state.tree.root.select(key).is_some() && !before
        };
        if changed {
            self.reshow(w);
        }
        changed
    }

    /// Calls the change handler with the arrangement as it stands.
    pub(super) fn report(&self, ev: &mut EventCx<'_>) {
        let (on_change, tree) = {
            let state = self.state.borrow();
            (state.on_change.clone(), state.tree.clone())
        };
        if let Some(on_change) = on_change {
            on_change(ev, &tree);
        }
    }

    /// Edits the tree with `edit` and, when it changed, has the structure
    /// built again. Whether it changed.
    pub(super) fn edit(
        &self,
        w: &mut dyn StateWriter,
        edit: impl FnOnce(&mut DockTree) -> bool,
    ) -> bool {
        let changed = edit(&mut self.state.borrow_mut().tree);
        if changed {
            self.restructure(w);
        }
        changed
    }
}

crate::control_handle! {
    /// A handle to a built [`Dock`](super::Dock): shows a tab, moves, floats
    /// and closes panels, reads and sets the whole arrangement, and retitles a
    /// panel. A change made through it is not reported to the dock's
    /// [`on_change`](super::Dock::on_change).
    ///
    /// `Copy`, an id alone: `build` returns it, or mint one first with
    /// [`BuildCx::handle`](crate::BuildCx::handle) for closures declared
    /// before the control. Once the control is gone, every call is a no-op.
    pub struct DockHandle;
}

impl DockHandle {
    /// Show the tab `key` in its group and hide its siblings. A no-op if `key`
    /// is in no group.
    pub fn select_tab(self, w: &mut dyn StateWriter, key: PanelKey) {
        if let Some(parts) = w.control::<DockParts>(self.0) {
            parts.select(w, key);
        }
    }

    /// Move `key` beside the group holding `target`, as `part` says: an edge
    /// splits the group with `key` on that side, the center or the strip
    /// joins it as a tab. A no-op if `target` is not docked, or is `key`.
    pub fn dock(self, w: &mut dyn StateWriter, key: PanelKey, target: PanelKey, part: DropPart) {
        if let Some(parts) = w.control::<DockParts>(self.0) {
            parts.edit(w, |tree| tree.dock(key, target, part));
        }
    }

    /// Float `key` over the docked panels at `rect`, in the dock's own
    /// coordinates. A no-op if `key` is in no place.
    pub fn float(self, w: &mut dyn StateWriter, key: PanelKey, rect: Rect) {
        if let Some(parts) = w.control::<DockParts>(self.0) {
            parts.edit(w, |tree| tree.float(key, rect));
        }
    }

    /// Take `key` out of the arrangement; a split it leaves empty closes. A
    /// no-op if `key` is in no place.
    pub fn close(self, w: &mut dyn StateWriter, key: PanelKey) {
        if let Some(parts) = w.control::<DockParts>(self.0) {
            parts.edit(w, |tree| tree.remove(key));
        }
    }

    /// Take `key` out of the arrangement, as [`close`](Self::close) does.
    pub fn undock(self, w: &mut dyn StateWriter, key: PanelKey) {
        self.close(w, key);
    }

    /// Lay the panels out as `tree` says: a panel it does not name joins its
    /// first group, one it names that the dock does not hold is left out.
    pub fn set_tree(self, w: &mut dyn StateWriter, mut tree: DockTree) {
        if let Some(parts) = w.control::<DockParts>(self.0) {
            tree.fit(&parts.state.borrow().keys());
            parts.edit(w, |now| {
                if *now == tree {
                    return false;
                }
                *now = tree;
                true
            });
        }
    }

    /// Hold the panels `panels`, each its key and the node it shows, built
    /// already, in place of those held: a new one goes where the arrangement
    /// names it, else into the first group; one left out leaves the
    /// arrangement, its node freed.
    pub fn set_panels(self, w: &mut dyn StateWriter, panels: &[(PanelKey, NodeId)]) {
        let Some(parts) = w.control::<DockParts>(self.0) else {
            return;
        };
        let mut state = parts.state.borrow_mut();
        if state.hosts == panels {
            return;
        }
        let gone: Vec<NodeId> = state
            .hosts
            .iter()
            .filter(|held| !panels.iter().any(|p| p.1 == held.1))
            .map(|&(_, host)| host)
            .collect();
        state.retired.extend(gone);
        state.hosts = panels.to_vec();
        let keys = state.keys();
        state.tree.fit(&keys);
        drop(state);
        parts.restructure(w);
    }

    /// The panels the dock holds, each its key and the node it shows.
    pub fn panels(self, cx: &impl Controls) -> Option<Vec<(PanelKey, NodeId)>> {
        Some(
            cx.control::<DockParts>(self.0)?
                .state
                .borrow()
                .hosts
                .clone(),
        )
    }

    /// The arrangement as it stands.
    pub fn tree(self, cx: &impl Controls) -> Option<DockTree> {
        Some(cx.control::<DockParts>(self.0)?.state.borrow().tree.clone())
    }

    /// Title the panel `key` `title`: its tab shows it and its panel is
    /// named by it.
    pub fn set_title(self, w: &mut dyn StateWriter, key: PanelKey, title: &str) {
        let Some(parts) = w.control::<DockParts>(self.0) else {
            return;
        };
        let mut state = parts.state.borrow_mut();
        if state.titles.get(&key).map(String::as_str) == Some(title) {
            return;
        }
        state.titles.insert(key, title.to_owned());
        drop(state);
        parts.reshow(w);
    }
}
