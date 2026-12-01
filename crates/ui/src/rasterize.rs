//! The boxes drawn as a picture of themselves: a node asked to `rasterize`
//! draws itself and its subtree into a layer the renderer keeps while it
//! holds still, so a subtree costly to draw composites as one image for as
//! long as nothing in it changes.
//!
//! The table is cold: one entry for each such node, in slot order, so paint
//! finds a node's in a binary search and a tree with none checks an empty
//! table.

use crate::component::NodeStore;
use crate::node::NodeId;

/// The nodes drawn as a picture of themselves, in slot order.
#[derive(Debug, Default)]
pub(crate) struct Rasterized {
    nodes: Vec<u32>,
}

impl Rasterized {
    pub(crate) fn clear(&mut self) {
        self.nodes.clear();
    }
}

impl NodeStore {
    /// Whether node `id` draws as a picture of itself and its subtree.
    #[inline]
    pub fn rasterized(&self, id: NodeId) -> bool {
        let nodes = &self.rasterized.nodes;
        !nodes.is_empty() && nodes.binary_search(&id.index()).is_ok()
    }

    /// Makes node `id` draw itself and its subtree into a layer of its own
    /// kept while it holds still (`on`), or in its parent's (`!on`). A change
    /// repaints it. A live-guarded write — a stale handle is a no-op.
    pub fn set_rasterized(&mut self, id: NodeId, on: bool) {
        if !self.arena().is_live(id) {
            return;
        }
        let nodes = &mut self.rasterized.nodes;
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
    pub(crate) fn leave_rasterized(&mut self, id: NodeId) {
        if let Ok(at) = self.rasterized.nodes.binary_search(&id.index()) {
            self.rasterized.nodes.remove(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::{BuildCx, LeafStyle};

    #[test]
    fn a_node_is_rasterized_until_told_otherwise_or_freed() {
        let mut store = NodeStore::new();
        let [a, b] = [(); 2].map(|()| BuildCx::new(&mut store).leaf(LeafStyle::default()).id());
        assert!(!store.rasterized(a));
        store.set_rasterized(b, true);
        store.set_rasterized(a, true);
        assert!(store.rasterized(a) && store.rasterized(b));
        store.set_rasterized(a, false);
        assert!(!store.rasterized(a));
        store.leave_rasterized(b);
        assert!(store.rasterized.nodes.is_empty());
    }

    #[test]
    fn a_rasterized_box_draws_in_a_layer_kept_while_it_holds_still() {
        use viso_render::Primitive;
        let mut store = NodeStore::new();
        let root = BuildCx::new(&mut store)
            .leaf(LeafStyle {
                size: crate::layout::Sizing::fixed(40.0, 20.0),
                style: crate::style::BoxStyle::solid(viso_render::Rgba::new(1.0, 0.0, 0.0, 1.0)),
            })
            .id();
        store.set_rasterized(root, true);
        let surface = viso_render::Rect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        store.relayout_dirty(root, surface, &mut Vec::new(), &mut Vec::new());
        let mut out = Vec::new();
        crate::paint::paint_tree(&store, root, &mut out);
        assert!(matches!(out[0], Primitive::Layer(l) if l.opacity == 1.0));
        assert!(matches!(out[1], Primitive::Snapshot));
        assert!(matches!(out.last(), Some(Primitive::LayerEnd)));
    }
}
