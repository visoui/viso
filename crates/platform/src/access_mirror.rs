//! The backend's copy of a published semantics tree, for the bridges Viso
//! builds itself (iOS, Web, Linux's AT-SPI). They fold each
//! [`SemanticsDelta`] in directly.

// Each bridge reads the part of the mirror it needs.
#![allow(dead_code)]

use std::collections::{HashMap, HashSet};

use crate::accessibility::{AccessAction, SemanticsTransform};
use crate::accessibility::{AccessNode, SemanticsDelta, SemanticsId};

/// The tree as of the last delta: applies each one and reports which nodes
/// the native side has to patch.
pub(crate) struct TreeMirror {
    nodes: HashMap<SemanticsId, AccessNode>,
    /// Each node's parent, for walking up from an element.
    parents: HashMap<SemanticsId, SemanticsId>,
    root: Option<SemanticsId>,
    focus: SemanticsId,
}

/// What one delta changed in a [`TreeMirror`].
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct MirrorChanges {
    /// Nodes the delta carried that are still in the tree.
    pub(crate) changed: Vec<SemanticsId>,
    /// Nodes no longer reachable from the root, now dropped.
    pub(crate) removed: Vec<SemanticsId>,
    /// The focus moved.
    pub(crate) focus_moved: bool,
}

impl TreeMirror {
    pub(crate) fn new() -> Self {
        Self {
            nodes: HashMap::new(),
            parents: HashMap::new(),
            root: None,
            focus: SemanticsId::default(),
        }
    }

    /// Fold `delta` in, dropping every node it left unreachable.
    pub(crate) fn apply(&mut self, delta: SemanticsDelta) -> MirrorChanges {
        if let Some(root) = delta.root {
            self.root = Some(root);
        }
        let focus_moved = self.focus != delta.focus;
        self.focus = delta.focus;
        let mut changed = Vec::with_capacity(delta.nodes.len());
        for node in delta.nodes {
            changed.push(node.id);
            self.nodes.insert(node.id, node);
        }
        let mut reachable = HashSet::with_capacity(self.nodes.len());
        let mut parents = HashMap::with_capacity(self.nodes.len());
        self.walk(|node, _parent| {
            reachable.insert(node.id);
            if let Some(parent) = _parent {
                parents.insert(node.id, parent);
            }
        });
        {
            self.parents = parents;
        }
        let mut removed: Vec<SemanticsId> = self
            .nodes
            .keys()
            .copied()
            .filter(|id| !reachable.contains(id))
            .collect();
        removed.sort_unstable();
        for id in &removed {
            self.nodes.remove(id);
        }
        changed.retain(|id| reachable.contains(id));
        MirrorChanges {
            changed,
            removed,
            focus_moved,
        }
    }

    pub(crate) fn get(&self, id: SemanticsId) -> Option<&AccessNode> {
        self.nodes.get(&id)
    }

    /// The node holding `id` among its children.
    pub(crate) fn parent(&self, id: SemanticsId) -> Option<SemanticsId> {
        self.parents.get(&id).copied()
    }

    /// The transform mapping `id`'s bounds into the window: its own
    /// composed with every ancestor's.
    pub(crate) fn placed(&self, id: SemanticsId) -> SemanticsTransform {
        let mut placed = SemanticsTransform::IDENTITY;
        let mut at = Some(id);
        while let Some(node) = at.and_then(|id| self.nodes.get(&id)) {
            if let Some(own) = &node.transform {
                placed = placed.then(own);
            }
            at = self.parents.get(&node.id).copied();
        }
        placed
    }

    pub(crate) fn root(&self) -> Option<SemanticsId> {
        self.root
    }

    pub(crate) fn focus(&self) -> SemanticsId {
        self.focus
    }

    /// The nearest of `from` and the nodes about it that offers `action`.
    pub(crate) fn offering(&self, from: SemanticsId, action: AccessAction) -> Option<SemanticsId> {
        let mut at = Some(from);
        while let Some(id) = at {
            if self.nodes.get(&id)?.actions.contains(action) {
                return Some(id);
            }
            at = self.parents.get(&id).copied();
        }
        None
    }

    /// Visit every node in document order with its parent's id.
    pub(crate) fn walk(&self, mut visit: impl FnMut(&AccessNode, Option<SemanticsId>)) {
        self.walk_down((), |node, parent, ()| visit(node, parent));
    }

    /// [`walk`](Self::walk), handing each node what `visit` returned for
    /// its parent, `seed` for the root.
    pub(crate) fn walk_down<T: Copy>(
        &self,
        seed: T,
        mut visit: impl FnMut(&AccessNode, Option<SemanticsId>, T) -> T,
    ) {
        let Some(root) = self.root else { return };
        let mut stack = vec![(root, None, seed)];
        while let Some((id, parent, above)) = stack.pop() {
            let Some(node) = self.nodes.get(&id) else {
                continue;
            };
            let carried = visit(node, parent, above);
            stack.extend(
                node.children
                    .iter()
                    .rev()
                    .map(|&child| (child, Some(id), carried)),
            );
        }
    }

    /// Visit every node in document order with its parent's id and its
    /// screen transform: its own composed with every ancestor's, which maps
    /// its bounds into the window.
    pub(crate) fn walk_placed(
        &self,
        mut visit: impl FnMut(&AccessNode, Option<SemanticsId>, SemanticsTransform),
    ) {
        self.walk_down(SemanticsTransform::IDENTITY, |node, parent, above| {
            let placed = match &node.transform {
                Some(own) => own.then(&above),
                None => above,
            };
            visit(node, parent, placed);
            placed
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::accessibility::SemanticsRole;

    fn node(id: u64, role: SemanticsRole, children: &[u64]) -> AccessNode {
        AccessNode {
            id: SemanticsId(id),
            role,
            children: children.iter().map(|&c| SemanticsId(c)).collect(),
            ..AccessNode::default()
        }
    }

    fn delta(nodes: Vec<AccessNode>, root: Option<u64>, focus: u64) -> SemanticsDelta {
        SemanticsDelta {
            root: root.map(SemanticsId),
            nodes,
            focus: SemanticsId(focus),
        }
    }

    fn ids(ids: &[u64]) -> Vec<SemanticsId> {
        ids.iter().map(|&id| SemanticsId(id)).collect()
    }

    #[test]
    fn the_mirror_folds_deltas_and_drops_what_they_orphan() {
        use SemanticsRole as R;
        let mut mirror = TreeMirror::new();
        let first = mirror.apply(delta(
            vec![
                node(1, R::Window, &[2, 3]),
                node(2, R::Button, &[]),
                node(3, R::Group, &[4]),
                node(4, R::Label, &[]),
            ],
            Some(1),
            1,
        ));
        assert_eq!(first.changed, ids(&[1, 2, 3, 4]));
        assert!(first.removed.is_empty());
        assert_eq!(mirror.root(), Some(SemanticsId(1)));

        let mut order = Vec::new();
        mirror.walk(|node, parent| order.push((node.id.0, parent.map(|p| p.0))));
        assert_eq!(order, [(1, None), (2, Some(1)), (3, Some(1)), (4, Some(3))]);

        let second = mirror.apply(delta(vec![node(1, R::Window, &[2])], None, 2));
        assert_eq!(second.changed, ids(&[1]));
        assert_eq!(second.removed, ids(&[3, 4]), "the group and its label left");
        assert!(second.focus_moved);
        assert_eq!(mirror.focus(), SemanticsId(2));
        assert!(mirror.get(SemanticsId(4)).is_none());
        assert!(
            mirror.get(SemanticsId(2)).is_some(),
            "an unchanged node stays"
        );
        assert_eq!(
            mirror.root(),
            Some(SemanticsId(1)),
            "an incremental delta keeps the root"
        );
    }

    #[test]
    fn a_changed_node_replaces_its_facts_and_a_moved_child_keeps_its_node() {
        use SemanticsRole as R;
        let mut mirror = TreeMirror::new();
        mirror.apply(delta(
            vec![
                node(1, R::Window, &[2, 3]),
                node(2, R::Group, &[]),
                node(3, R::Slider, &[]),
            ],
            Some(1),
            1,
        ));
        let mut slider = node(3, R::Slider, &[]);
        slider.label = Some("Volume".into());
        let changes = mirror.apply(delta(
            vec![node(1, R::Window, &[2]), node(2, R::Group, &[3]), slider],
            None,
            1,
        ));
        assert!(changes.removed.is_empty(), "the slider only moved");
        assert!(!changes.focus_moved);
        assert_eq!(changes.changed, ids(&[1, 2, 3]));
        assert_eq!(
            mirror.get(SemanticsId(3)).and_then(|n| n.label.as_deref()),
            Some("Volume")
        );
    }

    #[test]
    fn a_walk_composes_each_node_s_transform_with_its_ancestors() {
        use crate::accessibility::SemanticsRect;
        use SemanticsRole as R;
        let mut viewport = node(2, R::List, &[3]);
        viewport.transform = Some(SemanticsTransform::translate(10.0, 20.0));
        let mut content = node(3, R::Group, &[4]);
        content.transform = Some(SemanticsTransform::translate(0.0, -300.0));
        let mut row = node(4, R::ListItem, &[]);
        row.bounds = SemanticsRect {
            x: 0.0,
            y: 400.0,
            width: 50.0,
            height: 40.0,
        };
        let mut mirror = TreeMirror::new();
        mirror.apply(delta(
            vec![node(1, R::Window, &[2]), viewport, content, row],
            Some(1),
            1,
        ));
        let mut placed = Vec::new();
        mirror.walk_placed(|node, _, at| placed.push((node.id.0, at.rect(node.bounds))));
        let (_, row) = placed.iter().find(|(id, _)| *id == 4).copied().unwrap();
        assert_eq!(
            row,
            SemanticsRect {
                x: 10.0,
                y: 120.0,
                width: 50.0,
                height: 40.0,
            },
            "the scroll and the viewport's move both apply"
        );
    }

    #[test]
    fn a_walk_up_finds_the_nearest_node_offering_an_action() {
        use crate::accessibility::AccessActions;
        use SemanticsRole as R;
        let mut list = node(2, R::List, &[3]);
        list.actions = AccessActions::NONE.with(AccessAction::ScrollDown);
        let mut mirror = TreeMirror::new();
        mirror.apply(delta(
            vec![
                node(1, R::Window, &[2]),
                list,
                node(3, R::ListItem, &[4]),
                node(4, R::Label, &[]),
            ],
            Some(1),
            1,
        ));
        let down = AccessAction::ScrollDown;
        assert_eq!(mirror.offering(SemanticsId(4), down), Some(SemanticsId(2)));
        assert_eq!(mirror.offering(SemanticsId(2), down), Some(SemanticsId(2)));
        assert_eq!(
            mirror.offering(SemanticsId(4), AccessAction::ScrollUp),
            None
        );
    }
}
