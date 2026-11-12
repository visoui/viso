//! The static world: baked [`StaticCell`]s, outside the store. A revision
//! holds which are resident, by cell and content hash (the [`StaticCells`]
//! resource: O(cells) to hash, save and copy); the world keeps the cells'
//! data behind an `Arc` each, by hash, for every revision to share. The
//! physics step reads the resident cells' boxes as blocks before every block
//! body.
//!
//! A static box a game destroys or picks up is promoted: its bit is set in
//! its cell's removal mask, a part of the revision, and it is spawned as a
//! block entity from its baked box and model. It is never demoted.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

use viso_ende::{Decoder, Encoder};

use viso_behavior::native::NativeError;

use super::{BodyKind, Bundle, EntityId, Extracted, FORWARD, GameWorld, NOBODY, Vec3};
use crate::kit::Model;
use crate::level::{HeightTile, ScatterItem, StaticBox, StaticCell, StaticMesh, TileLayer};
use crate::scene::Scatter;
use crate::storage::{RegionGrid, Resource};

/// A static cell's place: its `(x, z)` cell of the world's cell size, or
/// `None` for one placed outside the grid.
pub type StaticCellKey = Option<(i32, i32)>;

/// The cell a static item at `at` stands in: by `cell_size`, the cell
/// `(0, 0)` without one.
pub(crate) fn static_key(cell_size: Option<f32>, at: [f32; 3]) -> (i32, i32) {
    cell_size.map_or((0, 0), |size| RegionGrid::cell_at(size, at[0], at[2]))
}

/// The boxes promoted out of a resident static cell, a bit each by box:
/// shared between revisions until one writes it.
#[derive(Debug, Clone, Default)]
pub struct Removed(Arc<Vec<u64>>);

impl Removed {
    /// Whether box `i` was removed.
    #[inline]
    pub fn contains(&self, i: usize) -> bool {
        self.0.get(i / 64).is_some_and(|w| w >> (i % 64) & 1 == 1)
    }

    /// How many boxes were removed.
    pub fn len(&self) -> usize {
        self.0.iter().map(|w| w.count_ones() as usize).sum()
    }

    /// Whether none was.
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|&w| w == 0)
    }

    /// The removed boxes, ascending.
    pub fn iter(&self) -> impl Iterator<Item = usize> + '_ {
        self.0.iter().enumerate().flat_map(|(i, &w)| {
            (0..64)
                .filter(move |b| w >> b & 1 == 1)
                .map(move |b| i * 64 + b)
        })
    }

    /// Whether `other` is this one, not a copy: what a reader checks before
    /// it compares the bits.
    pub fn same(&self, other: &Removed) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Writes the removed boxes, each as its distance from the last.
    pub(crate) fn write(&self, enc: &mut Encoder) {
        enc.write_varint(self.len() as u64);
        let mut last = 0;
        for i in self.iter() {
            enc.write_varint((i - last) as u64);
            last = i;
        }
    }

    /// What [`write`](Self::write) wrote; `None` if malformed.
    pub(crate) fn read(dec: &mut Decoder<'_>) -> Option<Removed> {
        let k = dec.read_count(1 << 28).ok()?;
        let mut removed = Removed::default();
        let mut at = 0usize;
        for j in 0..k {
            let step = usize::try_from(dec.read_varint().ok()?).ok()?;
            // Ascending and once each.
            if j > 0 && step == 0 {
                return None;
            }
            at = at.checked_add(step).filter(|&a| a < 1 << 28)?;
            removed.insert(at);
        }
        Some(removed)
    }

    fn insert(&mut self, i: usize) {
        let words = Arc::make_mut(&mut self.0);
        if words.len() <= i / 64 {
            words.resize(i / 64 + 1, 0);
        }
        words[i / 64] |= 1 << (i % 64);
    }
}

impl PartialEq for Removed {
    fn eq(&self, other: &Removed) -> bool {
        // Trailing zero words remove nothing.
        let trim = |w: &[u64]| w.len() - w.iter().rev().take_while(|&&x| x == 0).count();
        self.same(other) || self.0[..trim(&self.0)] == other.0[..trim(&other.0)]
    }
}

impl Eq for Removed {}

/// A static cell resident in a revision: where, its content hash, and the
/// boxes promoted out of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResidentCell {
    pub cell: StaticCellKey,
    pub hash: u64,
    pub removed: Removed,
}

/// A resident static cell as the physics step reads it: its data and the
/// boxes removed from it, which stop nothing.
#[derive(Debug, Clone)]
pub struct ResidentStatic {
    pub data: Arc<StaticCell>,
    pub removed: Removed,
    /// Its data's content hash.
    pub hash: u64,
}

/// The static cells resident in a revision, by cell, each by its content
/// hash with its removal mask.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StaticCells(pub(crate) Vec<ResidentCell>);

impl StaticCells {
    /// The resident cells, by cell.
    pub fn cells(&self) -> &[ResidentCell] {
        &self.0
    }

    pub(super) fn at(&self, cell: StaticCellKey) -> Result<usize, usize> {
        self.0.binary_search_by_key(&cell, |c| c.cell)
    }
}

impl Resource for StaticCells {
    const NAME: &'static str = "viso::game::StaticCells";

    fn save(&self, out: &mut Vec<u8>) -> bool {
        // None resident is as no static world at all.
        if self.0.is_empty() {
            return false;
        }
        let mut enc = Encoder::appending(core::mem::take(out));
        enc.write_varint(self.0.len() as u64);
        for c in &self.0 {
            match c.cell {
                Some((x, z)) => {
                    enc.write_bool(true);
                    enc.write_varint_signed(i64::from(x));
                    enc.write_varint_signed(i64::from(z));
                }
                None => enc.write_bool(false),
            }
            enc.write_u64(c.hash);
            c.removed.write(&mut enc);
        }
        *out = enc.into_bytes();
        true
    }

    fn load(bytes: &[u8]) -> Option<StaticCells> {
        let mut dec = Decoder::new(bytes);
        let n = dec.read_count(1 << 24).ok()?;
        let mut cells = Vec::with_capacity(n);
        for _ in 0..n {
            let cell = match dec.read_bool().ok()? {
                true => {
                    let x = i32::try_from(dec.read_varint_signed().ok()?).ok()?;
                    let z = i32::try_from(dec.read_varint_signed().ok()?).ok()?;
                    Some((x, z))
                }
                false => None,
            };
            let hash = dec.read_u64().ok()?;
            let removed = Removed::read(&mut dec)?;
            cells.push(ResidentCell {
                cell,
                hash,
                removed,
            });
        }
        dec.finish().ok()?;
        cells
            .windows(2)
            .all(|w| w[0].cell < w[1].cell)
            .then_some(StaticCells(cells))
    }
}

/// The static cells' data a world has been given, by content hash, and the
/// resident ones as the step last read them.
#[derive(Debug, Default)]
pub(crate) struct StaticLibrary {
    cells: BTreeMap<u64, Arc<StaticCell>>,
    /// The resident set the step last resolved, and its data in that order.
    resolved: Vec<ResidentCell>,
    pub(crate) resident: Vec<ResidentStatic>,
    /// The resident hashes the library does not hold.
    pub(crate) missing: Vec<u64>,
    /// Bumped whenever `resident` changes.
    pub(crate) epoch: u64,
    /// The data that may have become unheld: cells that left the resident
    /// set or came without being resident, each once. A resolve checks a
    /// few.
    candidates: alloc::collections::VecDeque<u64>,
    /// The cells' data hashed so far.
    hashed: u64,
}

/// The candidates a resolve checks at most: what bounds its cost whatever
/// the library holds.
const CHECKED: usize = 8;

impl StaticLibrary {
    /// Brings `resident` up to `cells`, the resident set of the revision:
    /// whether it changed. The data nothing else holds and the revision
    /// does not name goes: a snapshot holds what it names, a streaming
    /// level its own, a host what it loaded.
    pub(crate) fn resolve(&mut self, cells: &[ResidentCell]) -> bool {
        // Data missing last time may have come since.
        if self.resolved == cells && self.missing.is_empty() {
            return false;
        }
        self.resident.clear();
        for c in &self.resolved {
            if !cells.iter().any(|n| n.hash == c.hash) && !self.candidates.contains(&c.hash) {
                self.candidates.push_back(c.hash);
            }
        }
        for _ in 0..CHECKED.min(self.candidates.len()) {
            let Some(hash) = self.candidates.pop_front() else {
                break;
            };
            let Some(data) = self.cells.get(&hash) else {
                continue;
            };
            if cells.iter().any(|c| c.hash == hash) {
                continue;
            }
            match Arc::strong_count(data) {
                1 => {
                    self.cells.remove(&hash);
                }
                // Held elsewhere: checked again later.
                _ => self.candidates.push_back(hash),
            }
        }
        self.resolved.clear();
        self.resolved.extend_from_slice(cells);
        self.missing.clear();
        for c in cells {
            match self.cells.get(&c.hash) {
                Some(data) => self.resident.push(ResidentStatic {
                    data: data.clone(),
                    removed: c.removed.clone(),
                    hash: c.hash,
                }),
                None => self.missing.push(c.hash),
            }
        }
        self.epoch += 1;
        true
    }
}

impl GameWorld {
    /// Makes `data` the static cell resident at `cell`, in place of the one
    /// there: from the next step, its boxes stop characters as blocks do.
    /// Its hash goes into the revision; the data stays with the world while
    /// a revision names it resident or a snapshot of one holds it. Between ticks, as a host loads content, or
    /// in a Simulation hook, which a fault undoes.
    pub fn load_static(&self, cell: StaticCellKey, data: Arc<StaticCell>) {
        let hash = self.hash_static(&data);
        self.statics.borrow_mut().cells.insert(hash, data);
        let resident = ResidentCell {
            cell,
            hash,
            removed: Removed::default(),
        };
        self.write_static_cells(|cells| match cells.at(cell) {
            Ok(i) => cells.0[i] = resident,
            Err(i) => cells.0.insert(i, resident),
        });
    }

    /// A rollback session confirmed every tick up to `tick`: no rollback
    /// runs them again, so the images streaming kept to splice them again
    /// go.
    pub fn confirm_tick(&self, tick: u64) {
        self.confirmed.set(Some(tick));
    }

    /// The dev history can go back to `tick`, or none (`None`).
    pub(crate) fn keep_history_from(&self, tick: Option<u64>) {
        self.history_from.set(tick);
    }

    /// The last tick at `tick` no rollback or history restore runs again.
    pub(crate) fn settled(&self, tick: u64) -> u64 {
        let confirmed = self.confirmed.get().unwrap_or(tick);
        match self.history_from.get() {
            Some(from) => confirmed.min(from),
            None => confirmed,
        }
    }

    /// Keeps `data` while the revision names it or something else holds it,
    /// without making it resident: what a revision restored from elsewhere
    /// finds.
    pub(crate) fn hold_static(&self, data: Arc<StaticCell>) {
        let hash = self.hash_static(&data);
        self.hold_static_hashed(hash, data);
    }

    /// The data of the cell whose content hash is `hash`, if held.
    pub(super) fn static_data(&self, hash: u64) -> Option<Arc<StaticCell>> {
        self.statics.borrow().cells.get(&hash).cloned()
    }

    /// `data`'s hash, counted.
    pub(super) fn hash_static(&self, data: &StaticCell) -> u64 {
        self.statics.borrow_mut().hashed += 1;
        data.hash()
    }

    /// How many times the world has hashed static cell data: once for each
    /// cell loaded or streamed in. A restore takes its snapshot's hashes and
    /// hashes nothing.
    pub fn static_hashes(&self) -> u64 {
        self.statics.borrow().hashed
    }

    /// [`hold_static`](Self::hold_static) of data whose hash is known: a
    /// restore holds its snapshot's cells without hashing them again.
    pub(crate) fn hold_static_hashed(&self, hash: u64, data: Arc<StaticCell>) {
        let mut library = self.statics.borrow_mut();
        if library.cells.contains_key(&hash) {
            return;
        }
        library.cells.insert(hash, data);
        // Each held cell queued once: the queue is never longer than the
        // library.
        if !library.candidates.contains(&hash) {
            library.candidates.push_back(hash);
        }
    }

    /// Makes the static cell at `cell` no longer resident; false if none
    /// was.
    pub fn unload_static(&self, cell: StaticCellKey) -> bool {
        let resident = self
            .store
            .borrow()
            .resource::<StaticCells>()
            .is_some_and(|c| c.at(cell).is_ok());
        if resident {
            self.write_static_cells(|cells| {
                if let Ok(i) = cells.at(cell) {
                    cells.0.remove(i);
                }
            });
        }
        resident
    }

    /// Promotes the first static box, by cell and then box, that holds
    /// `point`: the box is removed from its cell and spawned as a block
    /// entity of its place, size and model, which a game then moves,
    /// changes or despawns. None if no box holds it. Only in a Simulation
    /// hook, which a fault undoes.
    ///
    /// # Errors
    ///
    /// Outside a hook.
    pub fn promote_static_at(&self, point: [f32; 3]) -> Result<Option<EntityId>, NativeError> {
        self.writer()?;
        // Decor is drawn only: there is nothing there to pick up.
        let holds =
            |b: &StaticBox| !b.decor && (0..3).all(|k| (point[k] - b.at[k]).abs() <= b.half[k]);
        let found = self.static_cells().into_iter().find_map(|(cell, _, data)| {
            let data = data?;
            let removed = self.removed_of(cell);
            let i =
                (0..data.boxes.len()).find(|&i| !removed.contains(i) && holds(&data.boxes[i]))?;
            Some((cell, data, i))
        });
        let Some((cell, data, i)) = found else {
            return Ok(None);
        };
        let b = data.boxes[i];
        let size = Vec3::from_array(b.half) * 2.0;
        let mut bundle = Bundle::new(BodyKind::Block, size).at(Vec3::from_array(b.at));
        let mesh = data
            .batches
            .iter()
            .find(|batch| batch.boxes.binary_search(&(i as u32)).is_ok())
            .map(|batch| batch.mesh);
        bundle = match mesh {
            Some(StaticMesh::Kit(model)) => bundle.model(model),
            Some(StaticMesh::Asset(asset)) => bundle.asset(asset),
            None => bundle,
        };
        let id = self.spawn(bundle)?;
        self.write_static_cells(|cells| {
            if let Ok(c) = cells.at(cell) {
                cells.0[c].removed.insert(i);
            }
        });
        Ok(Some(id))
    }

    /// The boxes removed from the resident cell at `cell`.
    pub(crate) fn removed_of(&self, cell: StaticCellKey) -> Removed {
        let store = self.store.borrow();
        let cells = store.resource::<StaticCells>();
        cells
            .and_then(|c| c.at(cell).ok().map(|i| c.0[i].removed.clone()))
            .unwrap_or_default()
    }

    /// Writes the resident set: in the running hook's transaction, if any.
    pub(super) fn write_static_cells(&self, f: impl FnOnce(&mut StaticCells)) {
        {
            // An empty set saves nothing, so putting one in changes nothing a
            // revision holds.
            let mut store = self.store.borrow_mut();
            if store.resource::<StaticCells>().is_none() {
                store.insert_resource(StaticCells::default());
            }
        }
        if self.writer().is_ok() {
            let id = self.ids.static_cells;
            self.with_txn(|txn| {
                if let Some(cells) = txn.resource_mut::<StaticCells>(id) {
                    f(cells);
                }
            });
        } else if let Some(cells) = self.store.borrow_mut().resource_mut::<StaticCells>() {
            f(cells);
        }
    }

    /// Adds the static items `items`, the copies `scatter` strews, the
    /// height tiles `heights` (each with the cell it stands in, by
    /// [`static_cell_size`](Self::static_cell_size)) and the tilemap tiles
    /// `tiles` to the cells they stand in, after what a cell already holds:
    /// by the module's cell size, everything in one cell without it, as a
    /// bake places them. Only in a Simulation hook. The static items placed.
    ///
    /// # Errors
    ///
    /// Outside a hook.
    pub(crate) fn place_statics<'a>(
        &self,
        items: impl IntoIterator<Item = &'a Bundle>,
        scatter: impl IntoIterator<Item = &'a Scatter>,
        heights: impl IntoIterator<Item = ((i32, i32), HeightTile)>,
        tiles: impl IntoIterator<Item = &'a TileLayer>,
    ) -> Result<usize, NativeError> {
        self.writer()?;
        let size = self.cell_size.get();
        type Strewn = (Model, [f32; 3], f32, ScatterItem);
        type Placed<'b> = (
            Vec<&'b Bundle>,
            Vec<Strewn>,
            Vec<HeightTile>,
            Vec<TileLayer>,
        );
        let mut by_cell: BTreeMap<(i32, i32), Placed<'_>> = BTreeMap::new();
        let mut n = 0;
        for item in items {
            let at = item.placed().unwrap_or_default();
            by_cell
                .entry(static_key(size, at))
                .or_default()
                .0
                .push(item);
            n += 1;
        }
        for s in scatter {
            for item in s.items() {
                let cell = by_cell.entry(static_key(size, item.at)).or_default();
                cell.1.push((s.model, s.half, s.reach, item));
            }
        }
        for (cell, tile) in heights {
            by_cell.entry(cell).or_default().2.push(tile);
        }
        for layer in tiles {
            for (cell, part) in layer.split(size) {
                by_cell.entry(cell).or_default().3.push(part);
            }
        }
        for (cell, (items, strewn, tiles, layers)) in by_cell {
            let key = Some(cell);
            let held = self.static_cells().into_iter().find(|c| c.0 == key);
            let data = match held.and_then(|c| c.2) {
                Some(data) => data.with(items),
                None => StaticCell::of(items),
            }
            .with_terrain(tiles)
            .with_scatter(strewn)
            .with_tiles(layers);
            // The boxes it held keep their places, so what was removed of
            // them stays removed.
            let removed = self.removed_of(key);
            self.load_static(key, Arc::new(data));
            if !removed.is_empty() {
                self.write_static_cells(|cells| {
                    if let Ok(c) = cells.at(key) {
                        cells.0[c].removed = removed;
                    }
                });
            }
        }
        Ok(n)
    }

    /// The side of a static cell, in metres, by the module's setting;
    /// `None` puts everything in one cell.
    pub fn static_cell_size(&self) -> Option<f32> {
        self.cell_size.get()
    }

    /// The static cells' data the world holds: resident, or held elsewhere
    /// too (by a snapshot, a streaming level or the host).
    pub fn held_static_cells(&self) -> usize {
        self.statics.borrow().cells.len()
    }

    /// The data of the resident static cells the world holds.
    /// Whether the resident static cells' hashes, in order, are other than
    /// `last`.
    pub(crate) fn resident_hashes_differ(&self, last: &[u64]) -> bool {
        let store = self.store.borrow();
        let cells = store.resource::<StaticCells>().map_or(&[][..], |c| &c.0);
        cells.len() != last.len() || cells.iter().zip(last).any(|(c, h)| c.hash != *h)
    }

    /// The data held of each resident static cell into `out`, and the
    /// hashes of those into `hashes`: what a presentation side is shown. A
    /// cell whose data has not come keeps `hashes` apart from the resident
    /// set, so it is sent again until it comes.
    pub(crate) fn resident_data_into(
        &self,
        hashes: &mut Vec<u64>,
        out: &mut Vec<(u64, Arc<StaticCell>)>,
    ) {
        let store = self.store.borrow();
        let library = self.statics.borrow();
        let cells = store.resource::<StaticCells>().map_or(&[][..], |c| &c.0);
        out.extend(
            cells
                .iter()
                .filter_map(|c| library.cells.get(&c.hash).map(|d| (c.hash, d.clone()))),
        );
        hashes.clear();
        hashes.extend(out.iter().map(|(hash, _)| *hash));
    }

    /// Holds exactly `data` from now on: a presentation side, which steps
    /// nothing, holds what it is shown is resident and nothing more.
    pub(crate) fn hold_statics_only(&self, data: &[(u64, Arc<StaticCell>)]) {
        let mut library = self.statics.borrow_mut();
        library.cells.clear();
        library
            .cells
            .extend(data.iter().map(|(hash, d)| (*hash, d.clone())));
    }

    pub(crate) fn resident_static_into(&self, out: &mut Vec<(u64, Arc<StaticCell>)>) {
        out.clear();
        out.extend(
            self.statics
                .borrow()
                .resident
                .iter()
                .map(|r| (r.hash, r.data.clone())),
        );
    }

    /// The resident static cells, by cell, each with its content hash and
    /// its data if the world holds it.
    pub fn static_cells(&self) -> Vec<(StaticCellKey, u64, Option<Arc<StaticCell>>)> {
        let store = self.store.borrow();
        let library = self.statics.borrow();
        store
            .resource::<StaticCells>()
            .map_or_else(Vec::new, |cells| {
                cells
                    .0
                    .iter()
                    .map(|c| (c.cell, c.hash, library.cells.get(&c.hash).cloned()))
                    .collect()
            })
    }

    /// Whether the resident set differs from `seen`, which then becomes
    /// it: what a view checks each frame before it draws the cells anew.
    pub fn sync_static_set(&self, seen: &mut Vec<ResidentCell>) -> bool {
        let store = self.store.borrow();
        let cells = store.resource::<StaticCells>().map_or(&[][..], |c| &c.0);
        if seen.as_slice() == cells {
            return false;
        }
        seen.clear();
        seen.extend_from_slice(cells);
        true
    }

    /// Appends each box of the resident static cells to `out` as a body to
    /// draw: a block of no entity, by cell, then batch, then box.
    pub fn extract_statics(&self, out: &mut Vec<Extracted>) {
        for (cell, _, data) in self.static_cells() {
            let Some(data) = data else { continue };
            let removed = self.removed_of(cell);
            for batch in &data.batches {
                let (model, asset) = match batch.mesh {
                    StaticMesh::Kit(model) => (model, 0),
                    StaticMesh::Asset(asset) => (Model::Auto, asset.0),
                };
                let kept = batch
                    .boxes
                    .iter()
                    .filter(|&&i| !removed.contains(i as usize));
                out.extend(kept.map(|&i| {
                    let b = data.boxes[i as usize];
                    Extracted {
                        id: NOBODY,
                        kind: BodyKind::Block,
                        tags: 0,
                        position: Vec3::from_array(b.at),
                        half_extents: Vec3::from_array(b.half),
                        model,
                        asset,
                        facing: FORWARD,
                    }
                }));
            }
        }
    }

    /// Brings the step's resident static cells up to the revision's.
    pub(super) fn resolve_statics(&self) {
        let store = self.store.borrow();
        let cells = store.resource::<StaticCells>().map_or(&[][..], |c| &c.0);
        self.statics.borrow_mut().resolve(cells);
    }
}
