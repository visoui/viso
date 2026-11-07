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

/// How a region is simulated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(u8)]
pub enum Activity {
    /// Every tick.
    #[default]
    Active = 0,
    /// On each system's reduced ticks: one in `reduced_every`.
    Reduced = 1,
    /// Resident, not simulated.
    Dormant = 2,
}

/// Each region's [`Activity`], a resource: the regions it lists at theirs,
/// the rest at `rest`; region 0 is always active. Without it every region
/// is active.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activities {
    /// By region, ascending.
    regions: alloc::vec::Vec<(u32, Activity)>,
    rest: Activity,
    /// A reduced region's rows are queried on one tick in this many.
    reduced_every: u32,
}

impl Activities {
    /// Every region at `rest` but region 0; reduced regions queried one tick
    /// in `reduced_every` (at least 1).
    pub fn new(rest: Activity, reduced_every: u32) -> Activities {
        Activities {
            regions: alloc::vec::Vec::new(),
            rest,
            reduced_every: reduced_every.max(1),
        }
    }

    /// Region `region`'s activity.
    pub fn of(&self, region: u32) -> Activity {
        if region == NO_REGION {
            return Activity::Active;
        }
        match self.regions.binary_search_by_key(&region, |&(r, _)| r) {
            Ok(i) => self.regions[i].1,
            Err(_) => self.rest,
        }
    }

    /// Sets the regions `regions` (by region, ascending, each once) gives,
    /// the rest at `rest`.
    pub fn set_all(&mut self, regions: impl IntoIterator<Item = (u32, Activity)>, rest: Activity) {
        self.regions.clear();
        self.regions.extend(
            regions
                .into_iter()
                .filter(|&(r, a)| r != NO_REGION && a != rest),
        );
        self.regions.sort_unstable_by_key(|&(r, _)| r);
        self.regions.dedup_by_key(|&mut (r, _)| r);
        self.rest = rest;
    }

    /// The regions it lists, by region.
    pub fn listed(&self) -> &[(u32, Activity)] {
        &self.regions
    }

    pub fn rest(&self) -> Activity {
        self.rest
    }

    pub fn reduced_every(&self) -> u32 {
        self.reduced_every
    }

    /// Whether a system whose offset is `offset` runs over reduced regions at
    /// `tick`: on one tick in `reduced_every`, the systems spread.
    pub fn reduced_tick(&self, tick: u64, offset: u32) -> bool {
        (tick + u64::from(offset)).is_multiple_of(u64::from(self.reduced_every))
    }

    /// Whether a query of a system yields `region`'s rows: active, or
    /// reduced on a reduced tick.
    pub fn yields(&self, region: u32, reduced_tick: bool) -> bool {
        match self.of(region) {
            Activity::Active => true,
            Activity::Reduced => reduced_tick,
            Activity::Dormant => false,
        }
    }
}

impl super::Resource for Activities {
    const NAME: &'static str = "viso::game::Activities";

    fn save(&self, out: &mut alloc::vec::Vec<u8>) -> bool {
        let mut enc = viso_ende::Encoder::appending(core::mem::take(out));
        enc.write_u8(self.rest as u8);
        enc.write_varint(u64::from(self.reduced_every));
        enc.write_varint(self.regions.len() as u64);
        let mut last = 0;
        for &(r, a) in &self.regions {
            enc.write_varint(u64::from(r - last));
            enc.write_u8(a as u8);
            last = r;
        }
        *out = enc.into_bytes();
        true
    }

    fn load(bytes: &[u8]) -> Option<Activities> {
        let level = |b: u8| match b {
            0 => Some(Activity::Active),
            1 => Some(Activity::Reduced),
            2 => Some(Activity::Dormant),
            _ => None,
        };
        let mut dec = viso_ende::Decoder::new(bytes);
        let rest = level(dec.read_u8().ok()?)?;
        let reduced_every = u32::try_from(dec.read_varint().ok()?).ok()?.max(1);
        let n = dec.read_count(1 << 24).ok()?;
        let mut regions = alloc::vec::Vec::with_capacity(n);
        let mut at = 0u32;
        for i in 0..n {
            let step = u32::try_from(dec.read_varint().ok()?).ok()?;
            if i > 0 && step == 0 {
                return None;
            }
            at = at.checked_add(step)?;
            regions.push((at, level(dec.read_u8().ok()?)?));
        }
        dec.finish().ok()?;
        Some(Activities {
            regions,
            rest,
            reduced_every,
        })
    }
}
