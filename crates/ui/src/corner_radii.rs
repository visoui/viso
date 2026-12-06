//! Corner radii that differ from corner to corner. A box rounded alike keeps
//! its one radius in its style; a box whose corners differ keeps each
//! corner's here, and paint, clip, hit testing, glass and the focus ring
//! read them from the table.
//!
//! The table is cold: one entry for each node whose corners differ, in slot
//! order, so paint finds a node's in a binary search and a tree with none
//! checks an empty table.

use crate::component::NodeStore;
use crate::dirty::DirtyClass;
use crate::node::NodeId;

/// A box's corner radii: each corner's fixed part in dp and its share of the
/// shorter side of the box, in `left_top`, `right_top`, `right_bottom`,
/// `left_bottom` order.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CornerRadii {
    /// Each corner's fixed part, in dp.
    pub dp: [f32; 4],
    /// Each corner's share of the shorter side of the box.
    pub pct: [f32; 4],
}

impl CornerRadii {
    /// `dp` and `pct` on every corner.
    pub const fn uniform(dp: f32, pct: f32) -> CornerRadii {
        CornerRadii {
            dp: [dp; 4],
            pct: [pct; 4],
        }
    }

    /// The one radius every corner has, `None` when they differ.
    #[inline]
    pub fn alike(&self) -> Option<(f32, f32)> {
        let (dp, pct) = (self.dp[0], self.pct[0]);
        (self.dp.iter().all(|&v| v == dp) && self.pct.iter().all(|&v| v == pct))
            .then_some((dp, pct))
    }

    /// Each corner's radius on a box whose shorter side is `side`.
    #[inline]
    pub fn on(&self, side: f32) -> [f32; 4] {
        core::array::from_fn(|k| self.dp[k] + self.pct[k] * side)
    }
}

/// The nodes whose corners differ, in slot order.
#[derive(Debug, Default)]
pub(crate) struct RadiiTable {
    entries: Vec<(u32, CornerRadii)>,
}

impl RadiiTable {
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    fn find(&self, index: u32) -> Result<usize, usize> {
        self.entries.binary_search_by_key(&index, |e| e.0)
    }
}

impl NodeStore {
    /// Node `id`'s corner radii: each corner's own where they differ, else
    /// its one radius on every corner.
    pub fn corner_radii(&self, id: NodeId) -> CornerRadii {
        self.differing_radii(id).unwrap_or_else(|| {
            let style = self.style(id);
            CornerRadii::uniform(style.radius, style.radius_pct)
        })
    }

    /// Node `id`'s radii when its corners differ.
    #[inline]
    fn differing_radii(&self, id: NodeId) -> Option<CornerRadii> {
        let table = &self.radii_table;
        if table.entries.is_empty() {
            return None;
        }
        table.find(id.index()).ok().map(|at| table.entries[at].1)
    }

    /// Each corner's radius on node `id`'s box, its shorter side `side`.
    #[inline]
    pub(crate) fn radii_on(&self, id: NodeId, side: f32) -> [f32; 4] {
        match self.differing_radii(id) {
            Some(radii) => radii.on(side),
            None => {
                let style = self.style(id);
                [style.radius + style.radius_pct * side; 4]
            }
        }
    }

    /// Rounds node `id`'s corners by `radii`, each never negative: in its
    /// style when they are alike, else in the table. A live-guarded write
    /// that marks PAINT only when the radii change.
    pub(crate) fn write_corner_radii(&mut self, id: NodeId, radii: CornerRadii) {
        if !self.arena().is_live(id) {
            return;
        }
        let radii = CornerRadii {
            dp: radii.dp.map(|v| v.max(0.0)),
            pct: radii.pct.map(|v| v.max(0.0)),
        };
        if let Some((dp, pct)) = radii.alike() {
            self.write_corner_radius(id, dp, pct);
            return;
        }
        // The style's radius stays clear while the table holds the corners.
        let style = self.style_mut(self.arena().slot(id));
        style.radius = 0.0;
        style.radius_pct = 0.0;
        let index = id.index();
        let entries = &mut self.radii_table.entries;
        match entries.binary_search_by_key(&index, |e| e.0) {
            Ok(at) if entries[at].1 == radii => return,
            Ok(at) => entries[at].1 = radii,
            Err(at) => entries.insert(at, (index, radii)),
        }
        self.mark_dirty(id, DirtyClass::PAINT);
    }

    /// Drops node `id`'s entry: whether it had one.
    pub(crate) fn leave_corner_radii(&mut self, id: NodeId) -> bool {
        match self.radii_table.find(id.index()) {
            Ok(at) => {
                self.radii_table.entries.remove(at);
                true
            }
            Err(_) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::{BuildCx, LeafStyle};
    use crate::length::{CornerTerms, LengthTerms};

    #[test]
    fn differing_corners_keep_an_entry_until_they_round_alike_or_their_node_goes() {
        let mut store = NodeStore::new();
        let id = BuildCx::new(&mut store).leaf(LeafStyle::default()).id();
        store.set_corner_radius(
            id,
            CornerTerms {
                top_start: LengthTerms::dp(12.0),
                top_end: LengthTerms::dp(12.0),
                ..CornerTerms::default()
            },
        );
        assert_eq!(store.radii_on(id, 100.0), [12.0, 12.0, 0.0, 0.0]);
        assert_eq!(store.radii_table.entries.len(), 1);
        store.set_corner_radius(id, LengthTerms::dp(6.0));
        assert_eq!(store.radii_on(id, 100.0), [6.0; 4]);
        assert!(store.radii_table.entries.is_empty());
        store.set_corner_radius(
            id,
            CornerTerms {
                bottom_end: LengthTerms::pct(25.0),
                bottom_start: LengthTerms::pct(25.0),
                ..CornerTerms::default()
            },
        );
        assert_eq!(store.radii_on(id, 40.0), [0.0, 0.0, 10.0, 10.0]);
        assert!(store.leave_corner_radii(id));
        assert!(store.radii_table.entries.is_empty());
    }

    /// A leaf 100 by 60 filling the root, its corners `radii`.
    fn rounded(radii: CornerTerms) -> (NodeStore, NodeId) {
        let mut store = NodeStore::new();
        let id = BuildCx::new(&mut store)
            .leaf(LeafStyle {
                size: crate::layout::Sizing::fixed(100.0, 60.0),
                style: crate::style::BoxStyle::solid(viso_render::Rgba::new(1.0, 1.0, 1.0, 1.0)),
            })
            .id();
        store.set_corner_radius(id, radii);
        (store, id)
    }

    const SURFACE: viso_render::Rect = viso_render::Rect {
        x: 0.0,
        y: 0.0,
        w: 100.0,
        h: 60.0,
    };

    #[test]
    fn a_start_corner_lies_where_a_line_begins() {
        let (mut store, id) = rounded(CornerTerms {
            top_start: LengthTerms::dp(16.0),
            ..CornerTerms::default()
        });
        store.layout(id, SURFACE, &mut Vec::new());
        assert_eq!(store.radii_on(id, 60.0), [16.0, 0.0, 0.0, 0.0]);
        store.set_layout_direction(id, Some(crate::adaptive::LayoutDirection::Rtl));
        store.relayout_dirty(id, SURFACE, &mut Vec::new(), &mut Vec::new());
        assert_eq!(store.radii_on(id, 60.0), [0.0, 16.0, 0.0, 0.0]);
        assert!(store.dirty(id).intersects(DirtyClass::PAINT));
    }

    #[test]
    fn a_box_paints_each_corner_its_own_in_its_shape() {
        use viso_render::{CornerShape, Corners, Primitive};
        let (mut store, id) = rounded(CornerTerms {
            top_start: LengthTerms::dp(12.0),
            bottom_end: LengthTerms::pct(50.0),
            ..CornerTerms::default()
        });
        store.set_corner_shape(id, CornerShape::SMOOTH);
        store.layout(id, SURFACE, &mut Vec::new());
        let mut out = Vec::new();
        crate::paint::paint_tree(&store, id, &mut out);
        // Half the shorter side is as far round as a corner goes.
        let corners = Corners::of([12.0, 0.0, 30.0, 0.0]).shaped(CornerShape::SMOOTH);
        assert!(
            matches!(&out[..], [Primitive::AnalyticRRect(r)] if r.radius == corners),
            "{out:?}"
        );
        assert_eq!(
            crate::paint::clip_corners(&store, id, SURFACE),
            Some(corners)
        );
    }

    #[test]
    fn each_corner_moves_to_its_own() {
        use crate::animation::{Easing, Timing};
        let (mut store, id) = rounded(CornerTerms::all(LengthTerms::dp(8.0)));
        let timing = Timing::eased(std::time::Duration::from_millis(100), Easing::Linear);
        store.transition_corner_radius(
            id,
            CornerTerms {
                top_start: LengthTerms::dp(24.0),
                top_end: LengthTerms::dp(24.0),
                ..CornerTerms::default()
            },
            timing,
        );
        store.tick_transitions(std::time::Duration::from_millis(50));
        assert_eq!(store.radii_on(id, 60.0), [16.0, 16.0, 4.0, 4.0]);
        store.tick_transitions(std::time::Duration::from_millis(50));
        assert_eq!(store.radii_on(id, 60.0), [24.0, 24.0, 0.0, 0.0]);
    }
}
