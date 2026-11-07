//! Regions: a world with a cell size groups each table's rows by the cell
//! of the ground plane their position falls in, a table per component set
//! and region, so a region's rows sit on pages of their own — only its last
//! page partial, from the small-table size classes up — and swap-remove
//! stays within it. Region 0 holds the entities with no position, and every
//! entity of a world without a cell size.
//!
//! An entity that leaves its region's cell by more than the margin moves its
//! row to the region it is in ([`Store::regroup`](super::Store::regroup)), at
//! the end of a tick, in id order.

use super::ComponentId;
use super::Stamp;

/// The region of the entities with no position.
pub const NO_REGION: u32 = 0;

/// The cells one axis reaches each way from the origin.
const REACH: i32 = 32767;

/// How a store groups rows by position.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RegionGrid {
    /// The side of a cell, in metres.
    pub cell: f32,
    /// How far past its cell's edge an entity goes before it moves, in
    /// metres.
    pub margin: f32,
    /// The component whose record holds the position, and the byte offset of
    /// its `Vec3` (x, y, z as `F32`) in the record.
    pub component: ComponentId,
    pub offset: u32,
    /// A marker and a component: a table holding both takes the position
    /// from the second, at the same offset (a child's world pose).
    pub nested: Option<(ComponentId, ComponentId)>,
    /// The stamp the last regroup ran at: pages written before it hold rows
    /// in their right regions. `None` before the first.
    pub(crate) seen: Option<Stamp>,
}

impl RegionGrid {
    /// A grid of `cell`-metre cells over the position at `offset` in
    /// `component`'s record, an eighth of a cell of margin.
    ///
    /// # Panics
    ///
    /// If `cell` is not a positive finite length.
    pub fn new(cell: f32, component: ComponentId, offset: u32) -> RegionGrid {
        assert!(cell.is_finite() && cell > 0.0, "a cell size is positive");
        RegionGrid {
            cell,
            margin: cell / 8.0,
            component,
            offset,
            nested: None,
            seen: None,
        }
    }

    /// The grid whose rows holding `marker` and `component` take their
    /// position from `component`.
    pub fn nested(self, marker: ComponentId, component: ComponentId) -> RegionGrid {
        RegionGrid {
            nested: Some((marker, component)),
            ..self
        }
    }

    /// The component a table of `has` takes its rows' positions from, if
    /// any.
    pub(crate) fn source(&self, has: impl Fn(ComponentId) -> bool) -> Option<ComponentId> {
        match self.nested {
            Some((marker, nested)) if has(marker) && has(nested) => Some(nested),
            _ => has(self.component).then_some(self.component),
        }
    }

    /// The cell of the ground-plane point `(x, z)`, clamped to the grid's
    /// reach.
    pub fn cell_of(&self, x: f32, z: f32) -> (i32, i32) {
        RegionGrid::cell_at(self.cell, x, z)
    }

    /// The cell of the ground-plane point `(x, z)` on a grid of `cell`-metre
    /// cells, clamped to the reach.
    pub fn cell_at(cell: f32, x: f32, z: f32) -> (i32, i32) {
        let axis = |v: f32| ((v / cell).floor() as i32).clamp(-REACH, REACH);
        (axis(x), axis(z))
    }

    /// The region of cell `(cx, cz)`.
    pub fn region(cx: i32, cz: i32) -> u32 {
        let (x, z) = (
            (cx.clamp(-REACH, REACH) + REACH) as u32,
            (cz.clamp(-REACH, REACH) + REACH) as u32,
        );
        1 + (x << 16 | z)
    }

    /// The cell of `region`, `None` for [`NO_REGION`].
    pub fn cell(region: u32) -> Option<(i32, i32)> {
        let packed = region.checked_sub(1)?;
        Some((
            (packed >> 16) as i32 - REACH,
            (packed & 0xffff) as i32 - REACH,
        ))
    }

    /// The region of the point `(x, z)`.
    pub fn region_of(&self, x: f32, z: f32) -> u32 {
        let (cx, cz) = self.cell_of(x, z);
        RegionGrid::region(cx, cz)
    }

    /// Whether an entity of `region` at `(x, z)` stays there: within its
    /// cell grown by the margin. One of region 0 never stays.
    pub fn stays(&self, region: u32, x: f32, z: f32) -> bool {
        let Some((cx, cz)) = RegionGrid::cell(region) else {
            return false;
        };
        let within = |v: f32, c: i32| {
            let low = c as f32 * self.cell - self.margin;
            v >= low && v < low + self.cell + 2.0 * self.margin
        };
        // A point beyond the reach stays in the edge cell it clamps to.
        let (px, pz) = self.cell_of(x, z);
        (within(x, cx) || (px == cx && cx.abs() == REACH))
            && (within(z, cz) || (pz == cz && cz.abs() == REACH))
    }
}
