//! Adaptive ink: a node whose drawables and subtree draw as ink that reads
//! what lies behind them. Over dark they draw light, over light dark, one
//! color for the node, chosen on the GPU from the mean light of what its
//! box covers, glass and all. The node composites as an isolated layer
//! reading what lies behind it: the capture the glass under it already
//! takes, or else a snapshot of its own. A node that can read neither,
//! inside another offscreen layer, draws in its own colors.
//!
//! The table is cold: one entry for each such node, in slot order, so paint
//! finds a node's in a binary search and a tree with none checks an empty
//! table.

use crate::component::NodeStore;
use crate::node::NodeId;
use viso_render::{Ink, Rgba};

/// The ink a node reading what lies behind it draws in: white over dark,
/// a near-opaque black over light.
pub(crate) const INK: Ink = Ink {
    light: Rgba::new(1.0, 1.0, 1.0, 1.0),
    dark: Rgba::new(0.0, 0.0, 0.0, 0.85),
};

/// The nodes drawn in adaptive ink, in slot order.
#[derive(Debug, Default)]
pub(crate) struct AdaptiveInk {
    nodes: Vec<u32>,
}

impl AdaptiveInk {
    pub(crate) fn clear(&mut self) {
        self.nodes.clear();
    }
}

impl NodeStore {
    /// Whether node `id` and its subtree draw in ink that reads what lies
    /// behind them.
    #[inline]
    pub fn adaptive_ink(&self, id: NodeId) -> bool {
        let nodes = &self.adaptive_ink.nodes;
        !nodes.is_empty() && nodes.binary_search(&id.index()).is_ok()
    }

    /// Makes node `id` and its subtree draw in ink that reads what lies
    /// behind them (`on`): light over dark, dark over light. Its glass, if it
    /// has one, stays as it is. A change repaints it. A live-guarded write
    /// — a stale handle is a no-op.
    pub fn set_adaptive_ink(&mut self, id: NodeId, on: bool) {
        if !self.arena().is_live(id) {
            return;
        }
        let nodes = &mut self.adaptive_ink.nodes;
        match (nodes.binary_search(&id.index()), on) {
            (Err(at), true) => nodes.insert(at, id.index()),
            (Ok(at), false) => {
                nodes.remove(at);
            }
            _ => return,
        }
        self.mark_dirty(id, crate::dirty::DirtyClass::PAINT);
    }

    /// Drops node `id`'s entry.
    pub(crate) fn leave_adaptive_ink(&mut self, id: NodeId) {
        if let Ok(at) = self.adaptive_ink.nodes.binary_search(&id.index()) {
            self.adaptive_ink.nodes.remove(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::{BuildCx, LeafStyle};
    use crate::layout::Sizing;
    use crate::style::BoxStyle;
    use viso_render::{Primitive, Rect};

    #[test]
    fn an_inked_node_composites_its_drawables_as_ink() {
        let mut store = NodeStore::new();
        let leaf = BuildCx::new(&mut store)
            .leaf(LeafStyle {
                size: Sizing::fixed(20.0, 10.0),
                style: BoxStyle::solid(Rgba::new(1.0, 0.0, 0.0, 1.0)),
            })
            .id();
        store.layout(leaf, Rect::new(0.0, 0.0, 20.0, 10.0), &mut Vec::new());
        store.set_adaptive_ink(leaf, true);
        assert!(store.adaptive_ink(leaf));
        let mut out = Vec::new();
        crate::paint::paint_tree(&store, leaf, &mut out);
        assert!(
            matches!(
                &out[..],
                [
                    Primitive::Layer(_),
                    Primitive::Ink(INK),
                    Primitive::Quad(_),
                    Primitive::LayerEnd
                ]
            ),
            "{out:?}"
        );
        store.set_adaptive_ink(leaf, false);
        out.clear();
        crate::paint::paint_tree(&store, leaf, &mut out);
        assert!(matches!(&out[..], [Primitive::Quad(_)]), "{out:?}");
        store.set_adaptive_ink(leaf, true);
        store.leave_adaptive_ink(leaf);
        assert!(!store.adaptive_ink(leaf));
    }
}
