//! The world's origin: where its coordinates are measured from, in whole
//! cells of the module's cell size. A game far from the origin rebases it
//! near where play is, so positions stay small and exact.
//!
//! A rebase is asked for in a Simulation hook (or between ticks) and done at
//! the start of the next tick, before anything reads the world: every peer
//! of a session asks for it in the same tick, so every peer does it at the
//! same one. It moves by whole cells along `x` and `z`, so a cell keeps its
//! contents and only its number changes. What the engine holds moves with
//! it: the roots' transforms and every global one, placed joints' anchors,
//! nav goals and paths, what each part of the game registered a shift for
//! (the kit's steering homes, goals and routes), the
//! resident static cells (each its data moved and hashed anew), the physics
//! engine's bodies and the stage's camera, particles and lights. A level
//! streaming in stays in its own coordinates: a cell spliced is moved by the
//! origin, a cell taken out moved back. What a game holds of its own (its
//! state's points) it moves itself, by [`shifted`](GameWorld::shifted) in a
//! Simulation hook, or by [`origin`](GameWorld::origin) in a Presentation
//! one, which a rollback does not run again.

use alloc::collections::BTreeSet;
use alloc::sync::Arc;
use alloc::vec::Vec;

use viso_behavior::native::NativeError;
use viso_ende::{Decoder, Encoder};

use super::{EntityId, GameWorld, GlobalTransform, Joint, Parent, Transform, Vec3};
use crate::storage::{RegionGrid, Resource, Store};

/// Where a revision's coordinates are measured from, in cells, the move
/// asked for, and the move the tick started with.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Origin {
    /// The cell the world's `(0, 0)` stands at, in the coordinates the
    /// world started in.
    pub cells: (i32, i32),
    /// The cells the next tick moves the origin by.
    pub pending: (i32, i32),
    /// The cells this tick's start moved it by.
    pub shifted: (i32, i32),
}

impl Resource for Origin {
    const NAME: &'static str = "viso::game::Origin";

    fn save(&self, out: &mut Vec<u8>) -> bool {
        // At the start and never moved: as no origin at all.
        if *self == Origin::default() {
            return false;
        }
        let mut enc = Encoder::appending(core::mem::take(out));
        for (x, z) in [self.cells, self.pending, self.shifted] {
            enc.write_varint_signed(i64::from(x));
            enc.write_varint_signed(i64::from(z));
        }
        *out = enc.into_bytes();
        true
    }

    fn load(bytes: &[u8]) -> Option<Origin> {
        let mut dec = Decoder::new(bytes);
        let mut pair = || -> Option<(i32, i32)> {
            let x = i32::try_from(dec.read_varint_signed().ok()?).ok()?;
            let z = i32::try_from(dec.read_varint_signed().ok()?).ok()?;
            Some((x, z))
        };
        let origin = Origin {
            cells: pair()?,
            pending: pair()?,
            shifted: pair()?,
        };
        dec.finish().ok()?;
        Some(origin)
    }
}

/// The metres `cells` cells of `size` span, along `x` and `z`.
pub(crate) fn metres(size: f32, cells: (i32, i32)) -> Vec3 {
    Vec3::new(cells.0 as f32 * size, 0.0, cells.1 as f32 * size)
}

/// What moves the positions a part of the game holds, beside the engine's
/// own, as the origin moves: those in a store's rows, and those in its
/// resources.
#[derive(Clone, Copy)]
pub(crate) struct Shift {
    pub rows: fn(&mut Store, Vec3),
    pub resources: fn(&mut Store, Vec3),
}

/// Moves every position the engine's rows in `store` hold by `by`: a
/// root's transform (a child's is its parent's), every global transform, a
/// placed joint's anchor and a nav goal. Every page of them is written.
fn shift_engine_rows(store: &mut Store, by: Vec3) {
    let mut children = BTreeSet::new();
    store.each::<Parent>(|id, _| {
        children.insert(id);
    });
    store.each_mut::<Transform>(|id: EntityId, t| {
        if !children.contains(&id) {
            t.at += by;
        }
    });
    store.each_mut::<GlobalTransform>(|_, g| g.at += by);
    store.each_mut::<Joint>(|_, j| {
        if j.placed {
            j.anchor += by;
        }
    });
    store.each_mut::<super::nav::NavAgent>(|_, n| n.goal += by);
}

/// `p` moved by `by`.
pub(crate) fn moved(p: [f32; 3], by: [f32; 3]) -> [f32; 3] {
    [p[0] + by[0], p[1] + by[1], p[2] + by[2]]
}

/// The region `region` is after the origin moved by `cells`: a cell's
/// renumbered, any other as it was.
pub(crate) fn region_after(region: u32, cells: (i32, i32)) -> u32 {
    match RegionGrid::cell(region) {
        Some((x, z)) => RegionGrid::region(x - cells.0, z - cells.1),
        None => region,
    }
}

impl GameWorld {
    /// Moves every position `store`'s rows hold by `by`: the engine's and
    /// those of each part of the game that shifts its own.
    pub(crate) fn shift_rows(&self, store: &mut Store, by: Vec3) {
        shift_engine_rows(store, by);
        for shift in &self.shifts {
            (shift.rows)(store, by);
        }
    }

    /// The origin as the revision holds it.
    pub(crate) fn origin_state(&self) -> Origin {
        self.store
            .borrow()
            .resource::<Origin>()
            .copied()
            .unwrap_or_default()
    }

    /// How wide a region's cell is, in metres; `None` for a world of no
    /// regions, whose origin never moves.
    pub fn cell_size(&self) -> Option<f32> {
        self.cell_size.get()
    }

    /// The cell the world's `(0, 0)` stands at, in the coordinates it
    /// started in.
    pub fn origin_cells(&self) -> (i32, i32) {
        self.origin_state().cells
    }

    /// Where the world's `(0, 0)` stands, in metres of the coordinates it
    /// started in: a point the world holds plus this is where it is in
    /// those.
    pub fn origin(&self) -> Vec3 {
        let size = self.cell_size.get().unwrap_or(0.0);
        metres(size, self.origin_cells())
    }

    /// How far this tick's start moved every position: zero but in the
    /// tick a rebase was done in. A Simulation hook adds it to the points
    /// its state holds.
    pub fn shifted(&self) -> Vec3 {
        let size = self.cell_size.get().unwrap_or(0.0);
        let (x, z) = self.origin_state().shifted;
        -metres(size, (x, z))
    }

    /// Asks for the origin to move by `cells` cells at the start of the next
    /// tick, on top of a move already asked for: everything the world holds
    /// moves the other way. In a Simulation hook, which a fault undoes, or
    /// between ticks.
    ///
    /// # Errors
    ///
    /// Without a cell size, or past the grid's reach.
    pub fn rebase(&self, cells: (i32, i32)) -> Result<(), NativeError> {
        if self.cell_size.get().is_none() {
            return Err(NativeError::new(
                "a rebase moves by cells: the module has no `[world] cell_size`",
            ));
        }
        let reach = i64::from(crate::storage::region::REACH);
        let o = self.origin_state();
        let after = |a: i32, p: i32, c: i32| i64::from(a) + i64::from(p) + i64::from(c);
        let (x, z) = (
            after(o.cells.0, o.pending.0, cells.0),
            after(o.cells.1, o.pending.1, cells.1),
        );
        if x.abs() > reach || z.abs() > reach {
            return Err(NativeError::new(alloc::format!(
                "an origin at cell ({x}, {z}) is past the grid's reach of {reach} cells"
            )));
        }
        let pending = (o.pending.0 + cells.0, o.pending.1 + cells.1);
        self.write_origin(|origin| origin.pending = pending);
        Ok(())
    }

    /// Asks for a rebase that brings `at`'s cell to the origin when it is
    /// more than `within` cells from it along `x` or `z`: what a game calls
    /// each tick with its player's place. Whether it asked.
    ///
    /// # Errors
    ///
    /// As [`rebase`](Self::rebase).
    pub fn recentre(&self, at: Vec3, within: u32) -> Result<bool, NativeError> {
        let Some(size) = self.cell_size.get() else {
            return Err(NativeError::new(
                "a rebase moves by cells: the module has no `[world] cell_size`",
            ));
        };
        let pending = self.origin_state().pending;
        let (x, z) = RegionGrid::cell_at(size, at.x, at.z);
        // Where `at` stands once the move already asked for is done.
        let (x, z) = (x - pending.0, z - pending.1);
        let far = |c: i32| c.unsigned_abs() > within;
        if !far(x) && !far(z) {
            return Ok(false);
        }
        self.rebase((x, z))?;
        Ok(true)
    }

    /// Writes the origin: in the running hook's transaction, if any.
    fn write_origin(&self, f: impl FnOnce(&mut Origin)) {
        {
            let mut store = self.store.borrow_mut();
            if store.resource::<Origin>().is_none() {
                store.insert_resource(Origin::default());
            }
        }
        if self.writer().is_ok() {
            let id = self.ids.origin;
            self.with_txn(|txn| {
                if let Some(origin) = txn.resource_mut::<Origin>(id) {
                    f(origin);
                }
            });
        } else if let Some(origin) = self.store.borrow_mut().resource_mut::<Origin>() {
            f(origin);
        }
    }

    /// At a tick's start: does the rebase asked for, if any, and forgets the
    /// last tick's.
    pub(super) fn rebase_tick(&self) {
        let o = self.origin_state();
        if o.pending == (0, 0) {
            if o.shifted != (0, 0) {
                self.write_origin(|origin| origin.shifted = (0, 0));
            }
            return;
        }
        let Some(size) = self.cell_size.get() else {
            self.write_origin(|origin| origin.pending = (0, 0));
            return;
        };
        let cells = o.pending;
        let by = -metres(size, cells);
        {
            let mut store = self.store.borrow_mut();
            let at = crate::storage::Stamp::commit(self.tick.get(), 0).max(store.stamp());
            store.set_stamp(at);
            self.shift_rows(&mut store, by);
            if let Some(paths) = store.resource_mut::<super::nav::Paths>() {
                paths.shift(by.to_array());
            }
            for shift in &self.shifts {
                (shift.resources)(&mut store, by);
            }
            // The cells keep their rows, renumbered: no row moves between
            // regions, so each stays in its place and order.
            let renumber = |r: u32| region_after(r, cells);
            store.renumber_regions(&renumber);
            self.prev.borrow_mut().renumber_regions(&renumber);
            if let Some(origin) = store.resource_mut::<Origin>() {
                origin.cells = (o.cells.0 + cells.0, o.cells.1 + cells.1);
                origin.pending = (0, 0);
                origin.shifted = cells;
            }
        }
        let renamed = self.rebase_statics(cells, by.to_array());
        {
            let mut nav = self.nav.borrow_mut();
            nav.rebased();
            nav.shift_links(by.to_array());
        }
        self.physics.borrow_mut().rebase(by.to_array(), &renamed);
        // Every page moved: the render slots read them all again.
        self.restores.set(self.restores.get() + 1);
    }

    /// Moves the resident static cells' data by `by` and renumbers their
    /// cells by `cells`: each cell's old and new content hash.
    fn rebase_statics(&self, cells: (i32, i32), by: [f32; 3]) -> Vec<(u64, u64)> {
        let resident: Vec<super::ResidentCell> = self
            .store
            .borrow()
            .resource::<super::StaticCells>()
            .map(|c| c.cells().to_vec())
            .unwrap_or_default();
        if resident.is_empty() {
            return Vec::new();
        }
        let mut renamed = Vec::with_capacity(resident.len());
        let mut moved_cells = Vec::with_capacity(resident.len());
        for mut c in resident {
            let data = self.static_data(c.hash);
            if let Some(data) = data {
                let shifted = Arc::new(data.shifted(by));
                let hash = self.hash_static(&shifted);
                self.hold_static_hashed(hash, shifted);
                renamed.push((c.hash, hash));
                c.hash = hash;
            }
            c.cell = c.cell.map(|(x, z)| (x - cells.0, z - cells.1));
            moved_cells.push(c);
        }
        moved_cells.sort_by_key(|c| c.cell);
        self.write_static_cells(|s| s.0 = moved_cells);
        renamed
    }
}
