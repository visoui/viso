//! The boxes seen in perspective: a node turned about the axes in its own
//! plane, `x` radians about the horizontal one (its top edge going away for a
//! positive turn) and then `y` about the vertical one (its right edge going
//! away), seen from `perspective` dp in front of its transform origin. It
//! draws itself and its subtree into a layer of its own, composited through
//! the homography the turn makes; the renderer keeps what the layer drew
//! while only the turn moves. A pointer is taken back through the inverse to
//! the point of the plane it falls on.
//!
//! A tilted node in another flattens into it: there is no depth shared
//! between planes. Its box as laid out and as the accessibility tree sees it
//! is the one before its turn.
//!
//! The table is cold: one entry for each such node, in slot order, so paint
//! finds a node's in a binary search and a tree with none checks an empty
//! table.

use viso_math::{Homography, Vec2};

use crate::component::NodeStore;
use crate::node::NodeId;

/// How a node is turned out of the screen's plane.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tilt {
    /// Radians about the horizontal axis through its origin: positive turns
    /// its top edge away.
    pub x: f32,
    /// Radians about the vertical axis, after `x`: positive turns its right
    /// edge away.
    pub y: f32,
    /// How far in front of its origin it is seen from, in dp; `0` sees it
    /// from infinitely far, so a turn only foreshortens.
    pub perspective: f32,
    /// Whether it shows nothing while turned to show its back.
    pub hide_back: bool,
}

impl Tilt {
    /// Not turned, seen from infinitely far, its back shown.
    pub const NONE: Tilt = Tilt {
        x: 0.0,
        y: 0.0,
        perspective: 0.0,
        hide_back: false,
    };

    /// Whether it turns the node at all.
    #[inline]
    pub fn turns(&self) -> bool {
        self.x != 0.0 || self.y != 0.0
    }

    /// The homography it makes of a box whose origin lies at `origin`.
    pub fn homography(&self, origin: Vec2) -> Homography {
        Homography::tilt(origin, self.x, self.y, self.perspective)
    }
}

impl Default for Tilt {
    fn default() -> Tilt {
        Tilt::NONE
    }
}

/// The nodes turned out of the screen's plane, in slot order.
#[derive(Debug, Default)]
pub(crate) struct Tilts {
    nodes: Vec<(u32, Tilt)>,
}

impl Tilts {
    pub(crate) fn clear(&mut self) {
        self.nodes.clear();
    }
}

impl NodeStore {
    /// How node `id` is turned out of the screen's plane.
    #[inline]
    pub fn tilt(&self, id: NodeId) -> Tilt {
        let nodes = &self.tilts.nodes;
        if nodes.is_empty() {
            return Tilt::NONE;
        }
        nodes
            .binary_search_by_key(&id.index(), |&(slot, _)| slot)
            .map_or(Tilt::NONE, |at| nodes[at].1)
    }

    /// Turns node `id` out of the screen's plane by `tilt`, marking it
    /// `PAINT`. Ends a turn in flight. A live-guarded write; an unchanged
    /// tilt schedules nothing.
    pub fn set_tilt(&mut self, id: NodeId, tilt: Tilt) {
        if self.arena().is_live(id) {
            self.settle(id, &crate::animation::LookValue::RotationX(tilt.x));
            self.settle(id, &crate::animation::LookValue::RotationY(tilt.y));
            self.write_tilt(id, tilt);
        }
    }

    /// Sees node `id` from `perspective` dp in front of its origin, hiding
    /// its back when `hide_back`, leaving its turn and any turn in flight. A
    /// live-guarded write.
    pub fn set_perspective(&mut self, id: NodeId, perspective: f32, hide_back: bool) {
        if self.arena().is_live(id) {
            let tilt = Tilt {
                perspective,
                hide_back,
                ..self.tilt(id)
            };
            self.write_tilt(id, tilt);
        }
    }

    /// Writes node `id`'s tilt, leaving any turn in flight. `id` is live.
    pub(crate) fn write_tilt(&mut self, id: NodeId, tilt: Tilt) {
        let nodes = &mut self.tilts.nodes;
        match (
            nodes.binary_search_by_key(&id.index(), |&(slot, _)| slot),
            tilt == Tilt::NONE,
        ) {
            (Ok(at), false) if nodes[at].1 == tilt => return,
            (Ok(at), false) => nodes[at].1 = tilt,
            (Ok(at), true) => {
                nodes.remove(at);
            }
            (Err(at), false) => nodes.insert(at, (id.index(), tilt)),
            (Err(_), true) => return,
        }
        self.mark_dirty(id, crate::dirty::DirtyClass::PAINT);
    }

    /// Whether any node is turned out of the screen's plane.
    #[inline]
    pub(crate) fn tilts_any(&self) -> bool {
        !self.tilts.nodes.is_empty()
    }

    /// The homography node `id`'s tilt makes of its box laid at `rect`,
    /// about its transform origin there, and whether it hides its back, if
    /// it turns.
    pub(crate) fn tilted(&self, id: NodeId, rect: viso_render::Rect) -> Option<(Homography, bool)> {
        let tilt = self.tilt(id);
        tilt.turns().then(|| {
            let (ox, oy) = self.origin_in(id, rect);
            (tilt.homography(Vec2::new(ox, oy)), tilt.hide_back)
        })
    }

    /// Point `(x, y)` of the screen taken back through node `id`'s tilt,
    /// `own` placing its layout space on the screen: the point of the screen
    /// it would lie at were `id` not turned. `None` when it falls on no point
    /// of the plane: past its horizon, or on a plane turned to show the back
    /// it hides.
    pub(crate) fn untilt(
        &self,
        id: NodeId,
        own: &viso_math::Affine2,
        x: f32,
        y: f32,
    ) -> Option<Vec2> {
        let (h, hide_back) = self.tilted(id, self.bounds(id))?;
        if hide_back && h.determinant() < 0.0 {
            return None;
        }
        let local = own.invert()?.transform_point(Vec2::new(x, y));
        let plane = h.invert()?.apply(local)?;
        Some(own.transform_point(plane))
    }

    /// Point `(x, y)` of the screen taken back through the tilt of every
    /// tilted node from the outermost down to `id`, `id`'s own included.
    pub(crate) fn untilt_above(&self, id: NodeId, x: f32, y: f32) -> Option<Vec2> {
        if !self.tilts_any() {
            return Some(Vec2::new(x, y));
        }
        let p = match self.arena().parent(id) {
            Some(parent) => self.untilt_above(parent, x, y)?,
            None => Vec2::new(x, y),
        };
        if self.tilt(id).turns() {
            self.untilt(id, &self.world_transform(id), p.x, p.y)
        } else {
            Some(p)
        }
    }

    /// Rect `rect` of the screen, laid out under node `id`, as the tilt of
    /// every tilted node from `id` up shows it: the bounds of where its
    /// corners land. Unchanged when nothing turns, or when a corner falls
    /// past a horizon.
    pub fn tilt_rect(&self, id: NodeId, rect: viso_render::Rect) -> viso_render::Rect {
        if !self.tilts_any() {
            return rect;
        }
        let (r, b) = (rect.x + rect.w, rect.y + rect.h);
        let mut corners =
            [(rect.x, rect.y), (r, rect.y), (rect.x, b), (r, b)].map(|(x, y)| Vec2::new(x, y));
        let mut at = self.arena().is_live(id).then_some(id);
        while let Some(node) = at {
            if let Some((h, _)) = self.tilted(node, self.bounds(node)) {
                let own = self.world_transform(node);
                let Some(back) = own.invert() else {
                    return rect;
                };
                for corner in &mut corners {
                    let Some(p) = h.apply(back.transform_point(*corner)) else {
                        return rect;
                    };
                    *corner = own.transform_point(p);
                }
            }
            at = self.arena().parent(node);
        }
        let (mut lo, mut hi) = (corners[0], corners[0]);
        for c in &corners[1..] {
            lo = Vec2::new(lo.x.min(c.x), lo.y.min(c.y));
            hi = Vec2::new(hi.x.max(c.x), hi.y.max(c.y));
        }
        viso_render::Rect::new(lo.x, lo.y, hi.x - lo.x, hi.y - lo.y)
    }

    /// Drops node `id`'s entry.
    pub(crate) fn leave_tilt(&mut self, id: NodeId) {
        if let Ok(at) = self
            .tilts
            .nodes
            .binary_search_by_key(&id.index(), |&(slot, _)| slot)
        {
            self.tilts.nodes.remove(at);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::{BuildCx, LeafStyle};

    fn turned(y: f32) -> Tilt {
        Tilt {
            y,
            perspective: 300.0,
            ..Tilt::NONE
        }
    }

    #[test]
    fn a_node_keeps_its_tilt_until_told_otherwise_or_freed() {
        let mut store = NodeStore::new();
        let [a, b] = [(); 2].map(|()| BuildCx::new(&mut store).leaf(LeafStyle::default()).id());
        assert_eq!(store.tilt(a), Tilt::NONE);
        store.set_tilt(b, turned(0.5));
        store.set_tilt(a, turned(0.25));
        assert_eq!(store.tilt(a), turned(0.25));
        assert_eq!(store.tilt(b), turned(0.5));
        store.set_tilt(a, Tilt::NONE);
        assert_eq!(store.tilt(a), Tilt::NONE);
        store.leave_tilt(b);
        assert!(store.tilts.nodes.is_empty());
    }

    #[test]
    fn a_tilted_box_composites_its_plane_and_is_hit_on_it() {
        use viso_render::Primitive;
        let mut store = NodeStore::new();
        let root = BuildCx::new(&mut store)
            .leaf(LeafStyle {
                size: crate::layout::Sizing::fixed(80.0, 60.0),
                style: crate::style::BoxStyle::solid(viso_render::Rgba::new(1.0, 0.0, 0.0, 1.0)),
            })
            .id();
        store.set_hittable(root, true);
        store.set_tilt(root, turned(1.0));
        let surface = viso_render::Rect {
            x: 0.0,
            y: 0.0,
            w: 100.0,
            h: 100.0,
        };
        store.layout(root, surface, &mut Vec::new());
        let mut out = Vec::new();
        crate::paint::paint_tree(&store, root, &mut out);
        assert!(matches!(out[0], Primitive::Layer(l) if l.opacity == 1.0));
        assert!(matches!(out[1], Primitive::Project(p) if !p.homography.is_affine()));
        assert!(matches!(out.last(), Some(Primitive::LayerEnd)));
        // Turned about its upright, its sides draw in toward the middle: the
        // box's own left edge is no longer on it, its middle still is, and a
        // point off the middle lies further out on the plane.
        let hit = |x, y| crate::hit_test::hit_test(&store, root, x, y);
        assert_eq!(hit(2.0, 50.0), None);
        assert_eq!(hit(50.0, 50.0), Some(root));
        let middle = store.to_local(root, 50.0, 50.0);
        assert!((middle.x - 50.0).abs() < 0.01 && (middle.y - 50.0).abs() < 0.01);
        assert!(store.to_local(root, 40.0, 50.0).x < 35.0);
        // A caret drawn on the box is where the turn shows it: its near
        // edge, on the left, taller than laid out.
        let caret = viso_render::Rect::new(12.0, 40.0, 1.0, 20.0);
        let shown = store.tilt_rect(root, caret);
        assert!(shown.x > 12.0 && shown.h > 20.0, "{shown:?}");
        let back = store.to_local(root, shown.x + shown.w * 0.5, 50.0);
        assert!((back.x - 12.5).abs() < 0.5, "{back:?}");
    }
}
