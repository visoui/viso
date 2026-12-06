//! Concentric corners: a box whose corners keep an even distance from the
//! corners of the nearest rounded box around it. Each corner's radius is
//! the matching corner's drawn radius there less the gap between the two
//! corners. Its own corner radius is the least each corner takes, which a
//! corner far from the box's keeps.
//!
//! The table is cold: one entry for each concentric node, in slot order,
//! with the radii it last worked out. It is worked out again after each
//! layout, so it follows the boxes, the padding and the radii around it as
//! they move. An entry whose radius moved repaints its node, and paint reads
//! the radius from the table. A tree with none checks an empty table.

use crate::component::NodeStore;
use crate::dirty::DirtyClass;
use crate::node::NodeId;
use viso_render::Rect;

/// The concentric nodes, in slot order, each with the radii its corners
/// take from the box around it, `left_top` first, clockwise.
#[derive(Debug, Default)]
pub(crate) struct ConcentricCorners {
    entries: Vec<(u32, [f32; 4])>,
}

impl ConcentricCorners {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    fn find(&self, index: u32) -> Result<usize, usize> {
        self.entries.binary_search_by_key(&index, |e| e.0)
    }
}

impl NodeStore {
    /// Makes node `id`'s corners concentric with the corners of the nearest
    /// rounded box around it (`on`), or rounds them by its own radius alone.
    /// Its own radius stays the least it takes. A change repaints it. A
    /// live-guarded write — a stale handle is a no-op.
    pub fn set_concentric(&mut self, id: NodeId, on: bool) {
        if !self.arena().is_live(id) {
            return;
        }
        let index = id.index();
        let entries = &mut self.concentric.entries;
        match (entries.binary_search_by_key(&index, |e| e.0), on) {
            (Err(at), true) => entries.insert(at, (index, [0.0; 4])),
            (Ok(at), false) => {
                entries.remove(at);
            }
            _ => return,
        }
        if on {
            let radius = self.concentric_from_around(id);
            if let Ok(at) = self.concentric.find(index) {
                self.concentric.entries[at].1 = radius;
            }
        }
        self.mark_dirty(id, DirtyClass::PAINT);
    }

    /// Whether node `id`'s corners are concentric with the box around it.
    #[inline]
    pub fn is_concentric(&self, id: NodeId) -> bool {
        let entries = &self.concentric.entries;
        !entries.is_empty() && self.concentric.find(id.index()).is_ok()
    }

    /// The radii concentric node `id`'s corners take from the box around it,
    /// as last worked out, `left_top` first, clockwise; `None` for a node
    /// that is not concentric.
    #[inline]
    pub(crate) fn concentric_radius(&self, id: NodeId) -> Option<[f32; 4]> {
        let table = &self.concentric;
        if table.entries.is_empty() {
            return None;
        }
        table.find(id.index()).ok().map(|at| table.entries[at].1)
    }

    /// Drops node `id`'s entry.
    pub(crate) fn leave_concentric(&mut self, id: NodeId) {
        if let Ok(at) = self.concentric.find(id.index()) {
            self.concentric.entries.remove(at);
        }
    }

    /// Works out each concentric node's radii again from the boxes just
    /// laid out, repainting the nodes whose radii moved. Runs after layout,
    /// each frame. Nothing to do for a tree with none.
    pub(crate) fn sync_concentric(&mut self) {
        for k in 0..self.concentric.entries.len() {
            let (index, was) = self.concentric.entries[k];
            let Some(id) = self.arena().live_id(index) else {
                continue;
            };
            let radius = self.concentric_from_around(id);
            if radius != was {
                self.concentric.entries[k].1 = radius;
                self.mark_dirty(id, DirtyClass::PAINT);
            }
        }
    }

    /// The radii node `id`'s corners take from the nearest rounded box
    /// around it: each of that box's drawn curves less the gap between it
    /// and the matching corner, halved back to a radius, as a corner draws
    /// twice its radius. `0` on every corner when no box around it is
    /// rounded.
    fn concentric_from_around(&self, id: NodeId) -> [f32; 4] {
        let inner = self.bounds(id);
        let mut at = id;
        while let Some(up) = self.arena().parent(at) {
            let outer = self.bounds(up);
            let radii = self.radius_now(up, outer);
            if radii.iter().any(|&r| r > 0.0) {
                let half = 0.5 * outer.w.min(outer.h);
                let gaps = corner_gaps(outer, inner);
                return core::array::from_fn(|k| {
                    0.5 * ((2.0 * radii[k]).min(half) - gaps[k]).max(0.0)
                });
            }
            at = up;
        }
        [0.0; 4]
    }

    /// The radii node `id` rounds a box of `rect` with now, `left_top`
    /// first, clockwise: its own, or the ones it takes from the box around
    /// it where they are larger, no further than half the shorter side. A
    /// concentric node's are worked out afresh, so a chain of them follows
    /// a move at its top in one pass.
    fn radius_now(&self, id: NodeId, rect: Rect) -> [f32; 4] {
        let side = rect.w.min(rect.h);
        let mut radii = self.radii_on(id, side);
        if self.is_concentric(id) {
            let around = self.concentric_from_around(id);
            for (r, around) in radii.iter_mut().zip(around) {
                *r = r.max(around);
            }
        }
        radii.map(|r| r.min(side * 0.5).max(0.0))
    }
}

/// How far each corner of `inner` lies in from the matching corner of
/// `outer`, `left_top` first, clockwise: the larger of its two insets there,
/// never below zero.
fn corner_gaps(outer: Rect, inner: Rect) -> [f32; 4] {
    let left = inner.x - outer.x;
    let top = inner.y - outer.y;
    let right = (outer.x + outer.w) - (inner.x + inner.w);
    let bottom = (outer.y + outer.h) - (inner.y + inner.h);
    [
        left.max(top),
        right.max(top),
        right.max(bottom),
        left.max(bottom),
    ]
    .map(|gap| gap.max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::{BuildCx, FlexStyle, LeafStyle};
    use crate::layout::{Axis, Inset, Sizing};
    use crate::length::LengthTerms;
    use crate::style::BoxStyle;

    const SURFACE: Rect = Rect {
        x: 0.0,
        y: 0.0,
        w: 400.0,
        h: 400.0,
    };

    fn inset(v: f32) -> Inset {
        Inset {
            left: v,
            top: v,
            right: v,
            bottom: v,
        }
    }

    /// A card filling the surface, padded by `pad`, rounded by `radius`,
    /// holding a row 40 high padded by `pad` and two 40-wide boxes in it:
    /// the first in the row's corner, the second apart from it.
    fn card(pad: f32, radius: f32) -> (NodeStore, NodeId, [NodeId; 3]) {
        let mut store = NodeStore::new();
        let (mut row, mut first, mut second) = (None, None, None);
        let card = {
            let mut cx = BuildCx::new(&mut store);
            cx.flex(
                FlexStyle {
                    axis: Axis::Column,
                    padding: inset(pad),
                    size: Sizing::fixed(200.0, 120.0),
                    style: BoxStyle {
                        radius,
                        ..BoxStyle::NONE
                    },
                    ..Default::default()
                },
                |cx| {
                    row = Some(
                        cx.flex(
                            FlexStyle {
                                axis: Axis::Row,
                                gap: 40.0,
                                padding: inset(pad),
                                size: Sizing::fixed(200.0 - 2.0 * pad, 40.0 + 2.0 * pad),
                                ..Default::default()
                            },
                            |cx| {
                                for at in [&mut first, &mut second] {
                                    *at = Some(
                                        cx.leaf(LeafStyle {
                                            size: Sizing::fixed(40.0, 40.0),
                                            style: BoxStyle::NONE,
                                        })
                                        .id(),
                                    );
                                }
                            },
                        )
                        .id(),
                    );
                },
            );
            cx.root().unwrap()
        };
        store.layout(card, SURFACE, &mut Vec::new());
        (store, card, [row, first, second].map(Option::unwrap))
    }

    #[test]
    fn a_box_in_from_a_rounded_one_keeps_the_gap_between_their_corners() {
        // Drawn 32 round, a row 8 in draws 24 round at the top left: a
        // radius of 12. Its other corners lie far from the card's, and stay
        // sharp.
        let (mut store, _, [row, ..]) = card(8.0, 16.0);
        store.set_concentric(row, true);
        assert!(store.is_concentric(row));
        assert_eq!(store.concentric_radius(row), Some([12.0, 0.0, 0.0, 0.0]));
        store.set_concentric(row, false);
        assert_eq!(store.concentric_radius(row), None);
    }

    #[test]
    fn a_chain_of_them_steps_in_and_one_apart_keeps_its_own() {
        let (mut store, _, [row, first, second]) = card(8.0, 16.0);
        store.write_corner_radius(second, 3.0, 0.0);
        for id in [row, first, second] {
            store.set_concentric(id, true);
        }
        // The first box is 8 in from the row's top left corner, which draws
        // 24; its other corners lie by sharp ones or far from any.
        assert_eq!(store.concentric_radius(first), Some([8.0, 0.0, 0.0, 0.0]));
        // The second is 56 from the nearest, and keeps its own 3.
        assert_eq!(store.concentric_radius(second), Some([0.0; 4]));
        let world = store.world(second);
        assert_eq!(
            crate::paint::corners_at(&store, second, world).left_top,
            3.0
        );
    }

    #[test]
    fn it_follows_the_padding_and_the_radius_around_it() {
        let (mut store, card, [row, first, _]) = card(8.0, 16.0);
        store.set_concentric(row, true);
        store.set_concentric(first, true);
        store.clear_dirty();
        let relayout = |store: &mut NodeStore| {
            store.relayout_dirty(card, SURFACE, &mut Vec::new(), &mut Vec::new());
        };
        store.set_padding(card, inset(4.0));
        relayout(&mut store);
        assert_eq!(store.concentric_radius(row), Some([14.0, 0.0, 0.0, 0.0]));
        assert_eq!(
            store.concentric_radius(first),
            Some([10.0, 0.0, 0.0, 0.0]),
            "and down the chain"
        );
        assert!(store.dirty(first).intersects(DirtyClass::PAINT));
        // A radius moving round the card moves the row's with it.
        store.clear_dirty();
        store.set_corner_radius(card, LengthTerms::dp(10.0));
        relayout(&mut store);
        assert_eq!(store.concentric_radius(row), Some([8.0, 0.0, 0.0, 0.0]));
        assert!(store.dirty(row).intersects(DirtyClass::PAINT));
        // A pill draws half its shorter side round.
        store.set_corner_radius(
            card,
            LengthTerms {
                pct: 0.5,
                ..LengthTerms::ZERO
            },
        );
        relayout(&mut store);
        let half = 0.5 * SURFACE.w.min(SURFACE.h);
        assert_eq!(store.bounds(card), SURFACE);
        let top = 0.5 * (half - 4.0);
        assert_eq!(store.concentric_radius(row), Some([top, 0.0, 0.0, 0.0]));
        // Nothing moving repaints nothing.
        store.clear_dirty();
        relayout(&mut store);
        assert!(!store.dirty(row).intersects(DirtyClass::PAINT));
    }

    #[test]
    fn a_box_with_none_rounded_round_it_keeps_its_own() {
        let mut store = NodeStore::new();
        let leaf = BuildCx::new(&mut store).leaf(LeafStyle::default()).id();
        store.write_corner_radius(leaf, 5.0, 0.0);
        store.set_concentric(leaf, true);
        assert_eq!(store.concentric_radius(leaf), Some([0.0; 4]));
        store.leave_concentric(leaf);
        assert!(!store.is_concentric(leaf));
    }
}
