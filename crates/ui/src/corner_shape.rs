//! The curve a box's corners take, for the boxes whose corners are not
//! round: its fill, border, layers, shadows, clip, image mask and focus
//! ring all follow it.
//!
//! The table is cold: one entry for each node with a shape, kept in slot
//! order so paint finds a node's in a binary search and a tree with none
//! checks an empty table.

use crate::component::NodeStore;
use crate::node::NodeId;
use viso_render::{CornerShape, Corners};

/// The nodes whose corners are not round, in slot order.
#[derive(Debug, Default)]
pub(crate) struct CornerShapes {
    entries: Vec<(u32, CornerShape)>,
}

impl CornerShapes {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    fn find(&self, index: u32) -> Result<usize, usize> {
        self.entries.binary_search_by_key(&index, |e| e.0)
    }
}

impl NodeStore {
    /// The curve node `id`'s corners take: round unless set.
    #[inline]
    pub fn corner_shape(&self, id: NodeId) -> CornerShape {
        let shapes = &self.corner_shapes;
        if shapes.entries.is_empty() {
            return CornerShape::ROUND;
        }
        shapes
            .find(id.index())
            .map_or(CornerShape::ROUND, |at| shapes.entries[at].1)
    }

    /// Makes node `id`'s corners take `shape`, round for
    /// [`CornerShape::ROUND`]. A change repaints it. A live-guarded write —
    /// a stale handle is a no-op.
    pub fn set_corner_shape(&mut self, id: NodeId, shape: CornerShape) {
        if !self.arena().is_live(id) || self.corner_shape(id) == shape {
            return;
        }
        let index = id.index();
        let shapes = &mut self.corner_shapes.entries;
        match (
            shapes.binary_search_by_key(&index, |e| e.0),
            shape.is_round(),
        ) {
            (Ok(at), false) => shapes[at].1 = shape,
            (Ok(at), true) => {
                shapes.remove(at);
            }
            (Err(at), false) => shapes.insert(at, (index, shape)),
            (Err(_), true) => {}
        }
        self.mark_dirty(id, crate::dirty::DirtyClass::PAINT);
    }

    /// Drops node `id`'s shape.
    pub(crate) fn leave_corner_shape(&mut self, id: NodeId) {
        if let Ok(at) = self.corner_shapes.find(id.index()) {
            self.corner_shapes.entries.remove(at);
        }
    }

    /// The corners of node `id`'s box, rounded by `radii` (`left_top`
    /// first, clockwise), their curves its shape.
    #[inline]
    pub(crate) fn box_corners(&self, id: NodeId, radii: [f32; 4]) -> Corners {
        let corners = Corners::of(radii);
        if corners.is_sharp() {
            corners
        } else {
            corners.shaped(self.corner_shape(id))
        }
    }
}

/// The radius of a curve `by` in from one rounded by `radius` (out, for a
/// negative `by`), the two drawn alike far apart all along: a corner draws
/// as far round as twice its radius.
#[inline]
pub(crate) fn concentric(radius: f32, by: f32) -> f32 {
    (radius - 0.5 * by).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::{BuildCx, LeafStyle};

    #[test]
    fn a_shape_is_kept_until_it_goes_round_or_its_node_goes() {
        let mut store = NodeStore::new();
        let [a, b] = [(); 2].map(|()| BuildCx::new(&mut store).leaf(LeafStyle::default()).id());
        assert_eq!(store.corner_shape(a), CornerShape::ROUND);
        store.set_corner_shape(b, CornerShape::SQUIRCLE);
        store.set_corner_shape(a, CornerShape::BEVEL);
        assert_eq!(store.corner_shape(a), CornerShape::BEVEL);
        assert_eq!(store.corner_shape(b), CornerShape::SQUIRCLE);
        assert_eq!(
            store.box_corners(b, [6.0; 4]),
            Corners::uniform(6.0).shaped(CornerShape::SQUIRCLE)
        );
        // A sharp box has no curve to shape.
        assert_eq!(store.box_corners(b, [0.0; 4]), Corners::uniform(0.0));
        store.set_corner_shape(a, CornerShape::ROUND);
        assert_eq!(store.corner_shape(a), CornerShape::ROUND);
        assert_eq!(store.corner_shapes.entries.len(), 1);
        store.leave_corner_shape(b);
        assert!(store.corner_shapes.entries.is_empty());
    }

    #[test]
    fn a_curve_in_from_another_keeps_its_distance() {
        // Drawn 16 round, a curve 4 in is drawn 12 round.
        assert_eq!(concentric(8.0, 4.0), 6.0);
        assert_eq!(concentric(8.0, -4.0), 10.0);
        assert_eq!(concentric(1.0, 4.0), 0.0);
    }
}
