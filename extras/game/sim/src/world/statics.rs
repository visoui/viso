//! The static world: baked [`StaticCell`]s, outside the store. A revision
//! holds which are resident, by cell and content hash (the [`StaticCells`]
//! resource: O(cells) to hash, save and copy); the world keeps the cells'
//! data behind an `Arc` each, by hash, for every revision to share. The
//! physics step reads the resident cells' boxes as blocks before every block
//! body.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

use viso_ende::{Decoder, Encoder};

use viso_behavior::native::NativeError;

use super::{BodyKind, Bundle, Extracted, FORWARD, GameWorld, NOBODY, Vec3};
use crate::kit::Model;
use crate::level::{StaticCell, StaticMesh};
use crate::storage::{RegionGrid, Resource};

/// A static cell's place: its `(x, z)` cell of the world's cell size, or
/// `None` for one placed outside the grid.
pub type StaticCellKey = Option<(i32, i32)>;

/// The cell a static item at `at` stands in: by `cell_size`, the cell
/// `(0, 0)` without one.
pub(crate) fn static_key(cell_size: Option<f32>, at: [f32; 3]) -> (i32, i32) {
    cell_size.map_or((0, 0), |size| RegionGrid::cell_at(size, at[0], at[2]))
}

/// The static cells resident in a revision, by cell, each by its content
/// hash.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StaticCells(pub(crate) Vec<(StaticCellKey, u64)>);

impl StaticCells {
    /// Each resident cell and its content hash, by cell.
    pub fn cells(&self) -> &[(StaticCellKey, u64)] {
        &self.0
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
        for &(cell, hash) in &self.0 {
            match cell {
                Some((x, z)) => {
                    enc.write_bool(true);
                    enc.write_varint_signed(i64::from(x));
                    enc.write_varint_signed(i64::from(z));
                }
                None => enc.write_bool(false),
            }
            enc.write_u64(hash);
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
            cells.push((cell, dec.read_u64().ok()?));
        }
        dec.finish().ok()?;
        cells
            .windows(2)
            .all(|w| w[0].0 < w[1].0)
            .then_some(StaticCells(cells))
    }
}

/// The static cells' data a world has been given, by content hash, and the
/// resident ones as the step last read them.
#[derive(Debug, Default)]
pub(crate) struct StaticLibrary {
    cells: BTreeMap<u64, Arc<StaticCell>>,
    /// The resident set the step last resolved, and its data in that order.
    resolved: Vec<(StaticCellKey, u64)>,
    pub(crate) resident: Vec<Arc<StaticCell>>,
    /// The resident hashes the library does not hold.
    pub(crate) missing: Vec<u64>,
    /// Bumped whenever `resident` changes.
    pub(crate) epoch: u64,
}

impl StaticLibrary {
    /// Brings `resident` up to `cells`, the resident set of the revision:
    /// whether it changed.
    pub(crate) fn resolve(&mut self, cells: &[(StaticCellKey, u64)]) -> bool {
        if self.resolved == cells {
            return false;
        }
        self.resolved.clear();
        self.resolved.extend_from_slice(cells);
        self.resident.clear();
        self.missing.clear();
        for &(_, hash) in cells {
            match self.cells.get(&hash) {
                Some(data) => self.resident.push(data.clone()),
                None => self.missing.push(hash),
            }
        }
        self.epoch += 1;
        true
    }
}

impl GameWorld {
    /// Makes `data` the static cell resident at `cell`, in place of the one
    /// there: from the next step, its boxes stop characters as blocks do.
    /// Its hash goes into the revision; the data stays with the world for
    /// every revision naming it. Between ticks, as a host loads content, or
    /// in a Simulation hook, which a fault undoes.
    pub fn load_static(&self, cell: StaticCellKey, data: Arc<StaticCell>) {
        let hash = data.hash();
        self.statics.borrow_mut().cells.insert(hash, data);
        self.write_static_cells(
            |cells| match cells.binary_search_by_key(&cell, |&(c, _)| c) {
                Ok(i) => cells[i].1 = hash,
                Err(i) => cells.insert(i, (cell, hash)),
            },
        );
    }

    /// Makes the static cell at `cell` no longer resident; false if none
    /// was.
    pub fn unload_static(&self, cell: StaticCellKey) -> bool {
        let resident = self
            .store
            .borrow()
            .resource::<StaticCells>()
            .is_some_and(|c| c.0.binary_search_by_key(&cell, |&(c, _)| c).is_ok());
        if resident {
            self.write_static_cells(|cells| {
                if let Ok(i) = cells.binary_search_by_key(&cell, |&(c, _)| c) {
                    cells.remove(i);
                }
            });
        }
        resident
    }

    /// Writes the resident set: in the running hook's transaction, if any.
    fn write_static_cells(&self, f: impl FnOnce(&mut Vec<(StaticCellKey, u64)>)) {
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
                    f(&mut cells.0);
                }
            });
        } else if let Some(cells) = self.store.borrow_mut().resource_mut::<StaticCells>() {
            f(&mut cells.0);
        }
    }

    /// Adds the static items `items` to the cells they stand in, after the
    /// boxes a cell already holds: by the module's cell size, every item in
    /// one cell without it, as a bake places them. Only in a Simulation
    /// hook.
    ///
    /// # Errors
    ///
    /// Outside a hook.
    pub(crate) fn place_statics<'a>(
        &self,
        items: impl IntoIterator<Item = &'a Bundle>,
    ) -> Result<usize, NativeError> {
        self.writer()?;
        let size = self.cell_size.get();
        let mut by_cell: BTreeMap<(i32, i32), Vec<&Bundle>> = BTreeMap::new();
        let mut n = 0;
        for item in items {
            let at = item.placed().unwrap_or_default();
            by_cell.entry(static_key(size, at)).or_default().push(item);
            n += 1;
        }
        for (cell, items) in by_cell {
            let key = Some(cell);
            let held = self.static_cells().into_iter().find(|c| c.0 == key);
            let data = match held.and_then(|c| c.2) {
                Some(data) => data.with(items),
                None => StaticCell::of(items),
            };
            self.load_static(key, Arc::new(data));
        }
        Ok(n)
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
                    .map(|&(cell, hash)| (cell, hash, library.cells.get(&hash).cloned()))
                    .collect()
            })
    }

    /// Whether the resident set differs from `seen`, which then becomes
    /// it: what a view checks each frame before it draws the cells anew.
    pub fn sync_static_set(&self, seen: &mut Vec<(StaticCellKey, u64)>) -> bool {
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
        for (_, _, data) in self.static_cells() {
            let Some(data) = data else { continue };
            for batch in &data.batches {
                let (model, asset) = match batch.mesh {
                    StaticMesh::Kit(model) => (model, 0),
                    StaticMesh::Asset(asset) => (Model::Auto, asset.0),
                };
                out.extend(batch.boxes.iter().map(|&i| {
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
