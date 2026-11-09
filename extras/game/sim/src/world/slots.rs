//! Render extraction by stable slots: each drawn entity keeps one instance
//! slot from its spawn to its despawn, whatever table or row it moves to,
//! holding its pose at the start of the latest tick and at its end and the
//! tick it last moved in. A sync reads only the pages whose stamps changed
//! since the last one, writes only the slots whose values changed (the rows
//! a renderer uploads), and on a frame where nothing ran writes none; a
//! frame then interpolates only the slots that moved in the latest tick.
//! Culling is by a uniform grid of cells over the ground plane, each listing
//! its slots, the visible list rebuilt only when the box or a cell's
//! membership changed. Every list a slot is on knows its place in it, so
//! a slot joins and leaves each in constant time, and a sync looks for
//! freed entities only among the rows of the pages that changed.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use viso_math::Vec3;

use super::{
    Appearance, AssetModel, Body, BodyKind, Collider, Extracted, FORWARD, Facing, GameWorld,
    GlobalTransform, Model, Tags, Transform,
};
use crate::EntityId;
use crate::storage::{Stamp, TableId};

/// No slot.
const NONE: u32 = u32::MAX;

/// The side of a culling cell, in metres.
pub(crate) const CELL: f32 = 16.0;

/// One drawn entity's instance.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RenderSlot {
    /// The entity; a free slot's is [`EntityId::NONE`]-like and `live` false.
    pub id: EntityId,
    pub live: bool,
    pub kind: BodyKind,
    pub tags: u64,
    /// Its pose at the start of the tick it last moved in.
    pub prev: Vec3,
    /// Its pose at the end of that tick.
    pub at: Vec3,
    /// The tick it last moved in: only a slot of the latest tick
    /// interpolates.
    pub tick: u64,
    pub half_extents: Vec3,
    pub model: Model,
    /// The glTF model it is drawn as instead, by resource id; 0 for none.
    pub asset: u64,
    pub facing: [f32; 2],
    /// Its culling cell.
    cell: (i32, i32),
}

impl RenderSlot {
    /// Its culling cell, by `x` and `z`.
    pub fn cell(&self) -> (i32, i32) {
        self.cell
    }
}

/// The stamps a page was synced at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Synced {
    table: TableId,
    rows: Stamp,
    /// The pose, body, collider, tags, appearance, facing and model asset
    /// columns.
    columns: [Stamp; 7],
    len: usize,
}

/// The render slots of a world's drawn entities.
#[derive(Debug, Default)]
pub struct RenderSlots {
    slots: Vec<RenderSlot>,
    free: Vec<u32>,
    /// By entity slot: its render slot, or [`NONE`].
    of_entity: Vec<u32>,
    /// By matching table and page, in walk order.
    pages: Vec<Synced>,
    /// Beside `pages`: the slots of each page's rows when it was synced.
    page_slots: Vec<Vec<u32>>,
    /// The slots of the rows of the pages a sync rewrites: those not seen
    /// again in it are freed.
    gone: Vec<u32>,
    /// The slots the last sync wrote.
    written: Vec<u32>,
    /// The slots that moved in the latest tick.
    moving: Vec<u32>,
    /// By slot: its place in `moving`, or [`NONE`].
    moving_at: Vec<u32>,
    /// The slots that moved in the tick before, at a sync that starts a
    /// tick: they now draw where they ended.
    settled: Vec<u32>,
    /// The latest tick synced.
    tick: u64,
    /// By slot: the last sync that saw its entity.
    seen: Vec<u32>,
    epoch: u32,
    /// The non-empty cells.
    cells: BTreeMap<(i32, i32), Vec<u32>>,
    /// By slot: its place in its cell's list.
    cell_at: Vec<u32>,
    /// The box last culled against, and whether a cell's membership changed
    /// since.
    culled: Option<[i32; 4]>,
    regrid: bool,
    visible: Vec<u32>,
    /// The world's restore count at the last sync.
    restores: u64,
}

impl RenderSlots {
    /// Brings the slots up to `world`: returns how many it wrote.
    pub fn sync(&mut self, world: &GameWorld) -> usize {
        self.written.clear();
        self.epoch = self.epoch.wrapping_add(1).max(1);
        if self.restores != world.restores.get() {
            // A restored world's stamps say nothing of what was synced: every
            // page is read again, and only the slots that differ are written.
            for rows in &mut self.page_slots {
                self.gone.append(rows);
            }
            self.pages.clear();
            self.restores = world.restores.get();
        }
        let tick = world.tick.get();
        let store = world.store.borrow();
        let prev = world.prev.borrow();
        let ids = world.ids;
        let any_breaks = !world.breaks.borrow().is_empty();
        let mut k = 0;
        self.settled.clear();
        if tick != self.tick {
            // A new tick: who moved in it is found again.
            for &s in &self.moving {
                self.moving_at[s as usize] = NONE;
            }
            core::mem::swap(&mut self.moving, &mut self.settled);
        }
        for t in store.matching(&[ids.transform, ids.body, ids.collider], &[]) {
            let table = store.table(t);
            let child = table.has(ids.parent) && table.has(ids.global);
            let pose = if child { ids.global } else { ids.transform };
            let before = ((t.0 as usize) < prev.tables()).then(|| prev.table(t));
            for p in 0..table.pages() {
                let stamp = |c| table.stamp(c, p).unwrap_or(Stamp(0));
                let synced = Synced {
                    table: t,
                    rows: table.rows_stamp(p),
                    columns: [
                        stamp(pose),
                        stamp(ids.body),
                        stamp(ids.collider),
                        stamp(ids.tags),
                        stamp(ids.appearance),
                        stamp(ids.facing),
                        stamp(ids.asset_model),
                    ],
                    len: table.page_len(p),
                };
                if self.pages.get(k) == Some(&synced) {
                    k += 1;
                    continue;
                }
                if k < self.pages.len() {
                    self.pages[k] = synced;
                    self.gone.append(&mut self.page_slots[k]);
                } else {
                    self.pages.push(synced);
                    self.page_slots.push(Vec::new());
                }
                let transform = table.column::<Transform>(p).unwrap_or_default();
                let global = table.column::<GlobalTransform>(p).filter(|_| child);
                let body = table.column::<Body>(p).unwrap_or_default();
                let collider = table.column::<Collider>(p).unwrap_or_default();
                let tags = table.column::<Tags>(p);
                let appearance = table.column::<Appearance>(p);
                let facing = table.column::<Facing>(p);
                let asset = table.column::<AssetModel>(p);
                let same_rows = before.as_ref().is_some_and(|b| table.same_rows(b, p));
                let from_local = before
                    .as_ref()
                    .filter(|_| same_rows && !child)
                    .and_then(|b| b.column::<Transform>(p));
                let from_global = before
                    .as_ref()
                    .filter(|_| same_rows && child)
                    .and_then(|b| b.column::<GlobalTransform>(p));
                for (r, &id) in table.entities(p).iter().enumerate() {
                    let at = global.map_or(transform[r].at, |g| g[r].at);
                    let start = if any_breaks && world.is_broken(id) {
                        at
                    } else if let Some(f) = from_local {
                        f[r].at
                    } else if let Some(f) = from_global {
                        f[r].at
                    } else if child {
                        prev.get::<GlobalTransform>(id).map_or(at, |g| g.at)
                    } else {
                        prev.get::<Transform>(id).map_or(at, |g| g.at)
                    };
                    let slot = RenderSlot {
                        id,
                        live: true,
                        kind: BodyKind::from_index(i64::from(body[r].kind))
                            .unwrap_or(BodyKind::Block),
                        tags: tags.map_or(0, |t| t[r].bits),
                        prev: start,
                        at,
                        tick,
                        half_extents: collider[r].half,
                        model: appearance
                            .and_then(|a| Model::from_index(i64::from(a[r].model)))
                            .unwrap_or(Model::Auto),
                        asset: asset.map_or(0, |a| a[r].resource),
                        facing: facing.map_or(FORWARD, |f| [f[r].dir.x, f[r].dir.y]),
                        cell: cell_of(at),
                    };
                    let s = self.put(slot);
                    self.seen[s as usize] = self.epoch;
                    self.page_slots[k].push(s);
                }
                k += 1;
            }
        }
        for rows in self.page_slots.iter_mut().skip(k) {
            self.gone.append(rows);
        }
        self.pages.truncate(k);
        self.page_slots.truncate(k);
        // The rows of the pages rewritten that no page holds now.
        let mut gone = core::mem::take(&mut self.gone);
        for s in gone.drain(..) {
            if self.slots[s as usize].live && self.seen[s as usize] != self.epoch {
                self.release(s);
            }
        }
        self.gone = gone;
        self.tick = tick;
        self.written.len()
    }

    /// Writes `slot` into its entity's slot if anything changed, a new
    /// entity taking a free slot with its interpolation broken; returns
    /// the slot.
    fn put(&mut self, mut slot: RenderSlot) -> u32 {
        let e = slot.id.index() as usize;
        if e >= self.of_entity.len() {
            self.of_entity.resize(e + 1, NONE);
        }
        let mut s = self.of_entity[e];
        if s != NONE && self.slots[s as usize].id != slot.id {
            // The entity slot was reused by a new generation.
            self.release(s);
            s = NONE;
        }
        let moved = slot.prev != slot.at;
        if s == NONE {
            // A spawn this tick has no pose at the tick's start, so `prev`
            // is already its pose: no interpolation from elsewhere.
            if !moved {
                slot.prev = slot.at;
            }
            s = match self.free.pop() {
                Some(f) => {
                    self.slots[f as usize] = slot;
                    f
                }
                None => {
                    self.slots.push(slot);
                    self.seen.push(0);
                    self.moving_at.push(NONE);
                    self.cell_at.push(NONE);
                    (self.slots.len() - 1) as u32
                }
            };
            self.of_entity[e] = s;
            if moved {
                self.start_moving(s);
            }
            self.join_cell(s, slot.cell);
            self.written.push(s);
            return s;
        }
        let old = self.slots[s as usize];
        if !moved {
            // Still in its latest tick: it keeps the tick it last moved in.
            slot.tick = old.tick;
            slot.prev = slot.at;
        }
        if moved && self.moving_at[s as usize] == NONE {
            self.start_moving(s);
        }
        if slot == old {
            return s;
        }
        if slot.cell != old.cell {
            self.leave_cell(s, old.cell);
            self.join_cell(s, slot.cell);
        }
        self.slots[s as usize] = slot;
        self.written.push(s);
        s
    }

    fn start_moving(&mut self, s: u32) {
        self.moving_at[s as usize] = self.moving.len() as u32;
        self.moving.push(s);
    }

    fn join_cell(&mut self, s: u32, cell: (i32, i32)) {
        let list = self.cells.entry(cell).or_default();
        self.cell_at[s as usize] = list.len() as u32;
        list.push(s);
        self.regrid = true;
    }

    /// Takes `s` out of `cell`'s list by moving the last in its place, and
    /// drops the cell if that leaves it empty.
    fn leave_cell(&mut self, s: u32, cell: (i32, i32)) {
        let Some(list) = self.cells.get_mut(&cell) else {
            return;
        };
        let at = self.cell_at[s as usize] as usize;
        list.swap_remove(at);
        if let Some(&moved) = list.get(at) {
            self.cell_at[moved as usize] = at as u32;
        }
        if list.is_empty() {
            self.cells.remove(&cell);
        }
        self.cell_at[s as usize] = NONE;
        self.regrid = true;
    }

    fn release(&mut self, s: u32) {
        let slot = &mut self.slots[s as usize];
        slot.live = false;
        let (id, cell) = (slot.id, slot.cell);
        if self.of_entity.get(id.index() as usize) == Some(&s) {
            self.of_entity[id.index() as usize] = NONE;
        }
        self.leave_cell(s, cell);
        let at = core::mem::replace(&mut self.moving_at[s as usize], NONE);
        if at != NONE {
            self.moving.swap_remove(at as usize);
            if let Some(&moved) = self.moving.get(at as usize) {
                self.moving_at[moved as usize] = at;
            }
        }
        self.free.push(s);
        self.written.push(s);
    }

    /// The slots, by index; a free one is not `live`.
    pub fn slots(&self) -> &[RenderSlot] {
        &self.slots
    }

    /// The slot of `id`, if drawn.
    pub fn slot_of(&self, id: EntityId) -> Option<u32> {
        let s = *self.of_entity.get(id.index() as usize)?;
        (s != NONE && self.slots[s as usize].id == id).then_some(s)
    }

    /// The slots the last sync wrote (`game.rows_uploaded`): a still frame
    /// writes none.
    pub fn written(&self) -> &[u32] {
        &self.written
    }

    /// The slots that moved in the latest tick: the only ones a frame
    /// interpolates.
    pub fn moving(&self) -> &[u32] {
        &self.moving
    }

    /// The slots that moved in the tick before the latest, when the last
    /// sync started a tick: each now draws at its end pose, so a frame
    /// redraws them once. A slot may also be in [`written`](Self::written)
    /// or [`moving`](Self::moving), or freed since.
    pub fn settled(&self) -> &[u32] {
        &self.settled
    }

    /// The live slots whose culling cells overlap the ground box from
    /// `min` to `max` (x and z), by slot; rebuilt only when the box covers
    /// other cells or a cell's membership changed.
    pub fn visible(&mut self, min: [f32; 2], max: [f32; 2]) -> &[u32] {
        let (x0, z0) = cell_of(Vec3::new(min[0], 0.0, min[1]));
        let (x1, z1) = cell_of(Vec3::new(max[0], 0.0, max[1]));
        let key = [x0, z0, x1, z1];
        if self.culled != Some(key) || self.regrid {
            self.visible.clear();
            // A column of cells at a time, so the cells beyond the box's z
            // are never visited; a wide box walks the cells there are.
            let columns = i64::from(x1) - i64::from(x0) + 1;
            if columns <= self.cells.len() as i64 {
                for x in x0..=x1 {
                    for (_, cell) in self.cells.range((x, z0)..=(x, z1)) {
                        self.visible.extend_from_slice(cell);
                    }
                }
            } else {
                for (_, cell) in self
                    .cells
                    .range((x0, z0)..=(x1, z1))
                    .filter(|((_, z), _)| (z0..=z1).contains(z))
                {
                    self.visible.extend_from_slice(cell);
                }
            }
            self.visible.sort_unstable();
            self.culled = Some(key);
            self.regrid = false;
        }
        &self.visible
    }

    /// Every live slot as drawn `alpha` of the way through the latest tick,
    /// by slot, into `out`, which it clears.
    pub fn draw(&self, alpha: f32, out: &mut Vec<Extracted>) {
        out.clear();
        for slot in self.slots.iter().filter(|s| s.live) {
            out.push(self.extracted(slot, alpha));
        }
    }

    /// How far `slot` moved in the latest tick: zero unless it moved in
    /// it.
    pub fn motion(&self, slot: &RenderSlot) -> Vec3 {
        if slot.tick == self.tick && slot.prev != slot.at {
            slot.at - slot.prev
        } else {
            Vec3::ZERO
        }
    }

    /// `slot` drawn `alpha` of the way through the latest tick.
    pub fn extracted(&self, slot: &RenderSlot, alpha: f32) -> Extracted {
        let position = if slot.tick == self.tick && slot.prev != slot.at {
            slot.prev.lerp(slot.at, alpha)
        } else {
            slot.at
        };
        Extracted {
            id: slot.id,
            kind: slot.kind,
            tags: slot.tags,
            position,
            half_extents: slot.half_extents,
            model: slot.model,
            asset: slot.asset,
            facing: slot.facing,
        }
    }

    /// Forgets every slot, as for a restored world.
    pub fn clear(&mut self) {
        *self = RenderSlots::default();
    }
}

fn cell_of(at: Vec3) -> (i32, i32) {
    ((at.x / CELL).floor() as i32, (at.z / CELL).floor() as i32)
}
