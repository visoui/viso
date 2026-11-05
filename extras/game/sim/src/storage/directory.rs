//! The entity directory: for each slot its generation and where its row is,
//! in chunks a revision shares and a write copies.

use alloc::vec::Vec;

use super::Stamp;
use super::command::PENDING_FLOOR;
use super::hash::Hasher;
use super::page::{PageRef, Pool};
use crate::EntityId;

const CHUNK: usize = 1024;
/// The `table` of a free slot; its `row` is the next free slot.
const FREE: u32 = u32::MAX;
/// No free slot.
const NONE: u32 = u32::MAX;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Slot {
    pub(crate) generation: u32,
    pub(crate) table: u32,
    pub(crate) row: u32,
}

/// The slots in chunks of [`CHUNK`]. Free slots chain through their `row`,
/// the last freed first, so the next spawn's id is a function of the
/// history.
/// Each chunk is a page of [`CHUNK`] slots, its hash cached in it; slots
/// from `len` on are unwritten.
pub(crate) struct Directory {
    chunks: Vec<PageRef>,
    len: u32,
    free: u32,
    live: u32,
}

impl Clone for Directory {
    fn clone(&self) -> Directory {
        Directory {
            chunks: self.chunks.clone(),
            len: self.len,
            free: self.free,
            live: self.live,
        }
    }

    fn clone_from(&mut self, other: &Directory) {
        self.chunks.clone_from(&other.chunks);
        self.len = other.len;
        self.free = other.free;
        self.live = other.live;
    }
}

impl Default for Directory {
    fn default() -> Directory {
        Directory {
            chunks: Vec::new(),
            len: 0,
            free: NONE,
            live: 0,
        }
    }
}

impl Directory {
    /// Slot `index`, below `len`.
    fn slot(&self, index: u32) -> &Slot {
        let chunk = &self.chunks[index as usize / CHUNK];
        // SAFETY: slots below `len` are written, and a chunk holds `CHUNK`.
        unsafe { &*chunk.ptr().cast::<Slot>().add(index as usize % CHUNK) }
    }

    /// Where slot `index` is, for a write.
    fn slot_ptr(&mut self, index: u32) -> *mut Slot {
        let mut chunk = self.chunks[index as usize / CHUNK].write(Stamp(0));
        // SAFETY: the chunk holds `CHUNK` slots.
        unsafe { chunk.ptr_mut().cast::<Slot>().add(index as usize % CHUNK) }
    }

    /// Written slot `index`, below `len`, for a write.
    fn slot_mut(&mut self, index: u32) -> &mut Slot {
        // SAFETY: the slot is written and its chunk unique to this revision.
        unsafe { &mut *self.slot_ptr(index) }
    }

    /// Where live `id`'s row is.
    pub(crate) fn get(&self, id: EntityId) -> Option<(u32, u32)> {
        if id.index() >= self.len {
            return None;
        }
        let slot = self.slot(id.index());
        (slot.table != FREE && slot.generation == id.generation()).then_some((slot.table, slot.row))
    }

    /// The live entities.
    pub(crate) fn live(&self) -> u32 {
        self.live
    }

    /// A new entity in `table` at `row`: the last freed slot, else a new one.
    pub(crate) fn alloc(&mut self, pool: &Pool, table: u32, row: u32) -> EntityId {
        self.live += 1;
        if self.free != NONE {
            let index = self.free;
            let slot = self.slot_mut(index);
            let next = slot.row;
            slot.table = table;
            slot.row = row;
            let generation = slot.generation;
            self.free = next;
            return EntityId::new(index, generation);
        }
        let index = self.len;
        assert!(index < u32::MAX, "entity slots exhausted");
        if index as usize == self.chunks.len() * CHUNK {
            self.chunks.push(PageRef::new(
                pool,
                CHUNK * core::mem::size_of::<Slot>(),
                Stamp(0),
            ));
        }
        self.len += 1;
        let slot = Slot {
            generation: 0,
            table,
            row,
        };
        // SAFETY: room for the new slot, written whole.
        unsafe { self.slot_ptr(index).write(slot) };
        EntityId::new(index, 0)
    }

    /// Moves live `index` to `table` at `row`.
    pub(crate) fn place(&mut self, index: u32, table: u32, row: u32) {
        let slot = self.slot_mut(index);
        slot.table = table;
        slot.row = row;
    }

    /// Frees live `id`'s slot; its next occupant has the next generation,
    /// wrapping below the generations pending ids take.
    pub(crate) fn free(&mut self, id: EntityId) {
        let next = self.free;
        let slot = self.slot_mut(id.index());
        slot.generation = match slot.generation + 1 {
            g if g >= PENDING_FLOOR => 0,
            g => g,
        };
        slot.table = FREE;
        slot.row = next;
        self.free = id.index();
        self.live -= 1;
    }

    /// Hashes the slots in use and the free chain's head into `h`, each
    /// chunk's hash cached in it.
    pub(crate) fn hash(&self, h: &mut Hasher) {
        h.word(u64::from(self.len));
        h.word(u64::from(self.free));
        for (i, chunk) in self.chunks.iter().enumerate() {
            let hash = chunk.cached_hash().unwrap_or_else(|| {
                let used = (self.len as usize - i * CHUNK).min(CHUNK);
                let mut c = Hasher::new(used as u64);
                for k in 0..used {
                    let s = self.slot((i * CHUNK + k) as u32);
                    c.word(u64::from(s.generation) | (u64::from(s.table) << 32));
                    c.word(u64::from(s.row));
                }
                chunk.cache_hash(c.finish())
            });
            h.word(hash);
        }
    }
}
