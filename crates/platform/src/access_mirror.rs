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

/// The children a changed node keeps, asked of each child it had: a set
/// when there are many, so a long list changing costs its length.
enum Kept {
    Few,
    Many(HashSet<SemanticsId>),
}

impl Kept {
    fn of(children: &[SemanticsId]) -> Kept {
        if children.len() > 16 {
            Kept::Many(children.iter().copied().collect())
        } else {
            Kept::Few
        }
    }

    fn holds(&self, child: &SemanticsId, children: &[SemanticsId]) -> bool {
        match self {
            Kept::Few => children.contains(child),
            Kept::Many(set) => set.contains(child),
        }
    }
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
    /// What holds what changed: a node came or went, a changed node holds
    /// other children, or the root is another.
    pub(crate) restructured: bool,
    /// The changed nodes whose own transform changed, which moves every
    /// node under them.
    pub(crate) moved: Vec<SemanticsId>,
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

    /// Fold `delta` in, dropping every node it left unreachable. Costs the
    /// nodes it carries and the ones it drops, not the tree: a node leaves
    /// when the parent that held it lets it go and none other takes it.
    pub(crate) fn apply(&mut self, delta: SemanticsDelta) -> MirrorChanges {
        // What was let go, by whom: `None` for a root replaced.
        let mut dropped: Vec<(SemanticsId, Option<SemanticsId>)> = Vec::new();
        let mut restructured = false;
        let mut moved = Vec::new();
        if let Some(root) = delta.root {
            if let Some(old) = self.root.filter(|&old| old != root) {
                dropped.push((old, None));
            }
            restructured |= self.root != Some(root);
            self.root = Some(root);
            self.parents.remove(&root);
        }
        let focus_moved = self.focus != delta.focus;
        self.focus = delta.focus;
        let mut changed = Vec::with_capacity(delta.nodes.len());
        for node in delta.nodes {
            match self.nodes.get(&node.id) {
                Some(old) => {
                    restructured |= old.children != node.children;
                    if old.transform != node.transform {
                        moved.push(node.id);
                    }
                }
                None => restructured = true,
            }
            if let Some(old) = self.nodes.get(&node.id) {
                let kept = Kept::of(&node.children);
                dropped.extend(
                    old.children
                        .iter()
                        .filter(|c| !kept.holds(c, &node.children))
                        .map(|&c| (c, Some(node.id))),
                );
            }
            for &child in &node.children {
                self.parents.insert(child, node.id);
            }
            changed.push(node.id);
            self.nodes.insert(node.id, node);
        }
        let mut removed = Vec::new();
        for (id, from) in dropped {
            if Some(id) != self.root && self.parents.get(&id).copied() == from {
                self.remove_subtree(id, &mut removed);
            }
        }
        // A node carried that nothing holds is not in the tree.
        for &id in &changed {
            if Some(id) != self.root
                && !self.parents.contains_key(&id)
                && self.nodes.contains_key(&id)
            {
                self.remove_subtree(id, &mut removed);
            }
        }
        removed.sort_unstable();
        if !removed.is_empty() {
            restructured = true;
            changed.retain(|id| self.nodes.contains_key(id));
            moved.retain(|id| self.nodes.contains_key(id));
        }
        MirrorChanges {
            changed,
            removed,
            focus_moved,
            restructured,
            moved,
        }
    }

    /// Drop `id` and every node under it still held there into `removed`.
    fn remove_subtree(&mut self, id: SemanticsId, removed: &mut Vec<SemanticsId>) {
        let mut stack = vec![id];
        while let Some(at) = stack.pop() {
            self.parents.remove(&at);
            let Some(node) = self.nodes.remove(&at) else {
                continue;
            };
            removed.push(at);
            stack.extend(
                node.children
                    .iter()
                    .copied()
                    .filter(|c| self.parents.get(c) == Some(&at)),
            );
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
        visit: impl FnMut(&AccessNode, Option<SemanticsId>, T) -> T,
    ) {
        let Some(root) = self.root else { return };
        self.walk_down_from(root, None, seed, visit);
    }

    /// [`walk_down`](Self::walk_down) from node `from`, held by `parent`,
    /// over it and every node under it.
    pub(crate) fn walk_down_from<T: Copy>(
        &self,
        from: SemanticsId,
        parent: Option<SemanticsId>,
        seed: T,
        mut visit: impl FnMut(&AccessNode, Option<SemanticsId>, T) -> T,
    ) {
        let mut stack = vec![(from, parent, seed)];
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
        visit: impl FnMut(&AccessNode, Option<SemanticsId>, SemanticsTransform),
    ) {
        if let Some(root) = self.root {
            self.walk_placed_from(root, visit);
        }
    }

    /// [`walk_placed`](Self::walk_placed) over node `from` and every node
    /// under it.
    pub(crate) fn walk_placed_from(
        &self,
        from: SemanticsId,
        mut visit: impl FnMut(&AccessNode, Option<SemanticsId>, SemanticsTransform),
    ) {
        let parent = self.parent(from);
        let above = parent.map_or(SemanticsTransform::IDENTITY, |p| self.placed(p));
        self.walk_down_from(from, parent, above, |node, parent, above| {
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
        assert!(first.restructured);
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
        assert!(changes.restructured);
        assert!(!changes.focus_moved);
        assert_eq!(changes.changed, ids(&[1, 2, 3]));
        assert_eq!(
            mirror.get(SemanticsId(3)).and_then(|n| n.label.as_deref()),
            Some("Volume")
        );
        let mut volume = node(3, R::Slider, &[]);
        volume.label = Some("Level".into());
        let relabeled = mirror.apply(delta(vec![volume], None, 1));
        assert!(!relabeled.restructured, "a label alone holds nothing new");
        assert!(relabeled.moved.is_empty());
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

    /// The nodes a full walk from the root reaches, the reference the
    /// incremental fold must equal.
    fn reached(mirror: &TreeMirror) -> Vec<(u64, Option<u64>)> {
        let mut out = Vec::new();
        mirror.walk(|node, parent| out.push((node.id.0, parent.map(|p| p.0))));
        out.sort_unstable();
        out
    }

    #[test]
    fn folding_deltas_keeps_just_what_the_root_reaches() {
        use SemanticsRole as R;
        let mut lcg = 0x2545_f491_4f6c_dd1du64;
        let mut below = |n: u64| {
            lcg = lcg
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (lcg >> 33) % n
        };
        for _ in 0..40 {
            let mut mirror = TreeMirror::new();
            // The truth: each live node's children.
            let mut tree: HashMap<u64, Vec<u64>> = HashMap::new();
            tree.insert(1, Vec::new());
            mirror.apply(delta(vec![node(1, R::Window, &[])], Some(1), 1));
            let mut next = 2;
            for _ in 0..60 {
                let mut carried: Vec<u64> = Vec::new();
                let live: Vec<u64> = {
                    let mut l: Vec<u64> = tree.keys().copied().collect();
                    l.sort_unstable();
                    l
                };
                for _ in 0..1 + below(3) {
                    let parent = live[below(live.len() as u64) as usize];
                    let kids = tree.get_mut(&parent).unwrap();
                    match below(3) {
                        // A new child, maybe with a child of its own.
                        0 => {
                            kids.push(next);
                            let leaf = below(2) == 0;
                            tree.insert(next, if leaf { vec![] } else { vec![next + 1] });
                            carried.push(next);
                            if !leaf {
                                tree.insert(next + 1, vec![]);
                                carried.push(next + 1);
                                next += 1;
                            }
                            next += 1;
                        }
                        // A child let go.
                        1 if !kids.is_empty() => {
                            let at = below(kids.len() as u64) as usize;
                            kids.remove(at);
                        }
                        // A child moved under another live node.
                        _ if !kids.is_empty() => {
                            let at = below(kids.len() as u64) as usize;
                            let child = kids.remove(at);
                            let to = live[below(live.len() as u64) as usize];
                            let mut under = Some(to);
                            let mut inside = false;
                            // Not under itself.
                            while let Some(u) = under {
                                if u == child {
                                    inside = true;
                                }
                                under = tree.iter().find(|(_, k)| k.contains(&u)).map(|(&p, _)| p);
                            }
                            let back = if inside { parent } else { to };
                            tree.get_mut(&back).unwrap().push(child);
                            carried.push(back);
                        }
                        _ => {}
                    }
                    carried.push(parent);
                }
                // Drop from the truth what is no longer reached.
                let mut reach = HashSet::new();
                let mut stack = vec![1u64];
                while let Some(n) = stack.pop() {
                    reach.insert(n);
                    stack.extend(tree[&n].iter().copied());
                }
                tree.retain(|id, _| reach.contains(id));
                carried.sort_unstable();
                carried.dedup();
                carried.retain(|id| tree.contains_key(id));
                let nodes = carried
                    .iter()
                    .map(|&id| node(id, R::Group, &tree[&id]))
                    .collect();
                mirror.apply(delta(nodes, None, 1));
                let mut truth: Vec<(u64, Option<u64>)> = Vec::new();
                for (&p, kids) in &tree {
                    for &k in kids {
                        truth.push((k, Some(p)));
                    }
                }
                truth.push((1, None));
                truth.sort_unstable();
                assert_eq!(reached(&mirror), truth);
                assert_eq!(mirror.nodes.len(), tree.len(), "nothing unreached is kept");
                for &(id, parent) in &truth {
                    assert_eq!(mirror.parent(SemanticsId(id)).map(|p| p.0), parent);
                }
            }
        }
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
