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

use super::GameWorld;
use crate::level::StaticCell;
use crate::storage::Resource;

/// A static cell's place: its `(x, z)` cell, `None` for the world's one cell
/// when it has no cell size.
pub type StaticCellKey = Option<(i32, i32)>;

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
    /// every revision naming it.
    pub fn load_static(&self, cell: StaticCellKey, data: Arc<StaticCell>) {
        let hash = data.hash();
        self.statics.borrow_mut().cells.insert(hash, data);
        let mut store = self.store.borrow_mut();
        if store.resource::<StaticCells>().is_none() {
            store.insert_resource(StaticCells::default());
        }
        let cells = &mut store.resource_mut::<StaticCells>().expect("registered").0;
        match cells.binary_search_by_key(&cell, |&(c, _)| c) {
            Ok(i) => cells[i].1 = hash,
            Err(i) => cells.insert(i, (cell, hash)),
        }
    }

    /// Makes the static cell at `cell` no longer resident; false if none
    /// was.
    pub fn unload_static(&self, cell: StaticCellKey) -> bool {
        let mut store = self.store.borrow_mut();
        let Some(cells) = store.resource::<StaticCells>() else {
            return false;
        };
        let Ok(i) = cells.0.binary_search_by_key(&cell, |&(c, _)| c) else {
            return false;
        };
        store
            .resource_mut::<StaticCells>()
            .expect("registered")
            .0
            .remove(i);
        true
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

    /// Brings the step's resident static cells up to the revision's.
    pub(super) fn resolve_statics(&self) {
        let store = self.store.borrow();
        let cells = store.resource::<StaticCells>().map_or(&[][..], |c| &c.0);
        self.statics.borrow_mut().resolve(cells);
    }
}
