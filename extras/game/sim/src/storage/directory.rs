//! The entity directory: for each slot its generation and where its row is,
//! in chunks a revision shares and a write copies.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use super::command::PENDING_FLOOR;
use super::hash::Hasher;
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

/// [`CHUNK`] slots and their hash once computed (0 until then).
#[derive(Debug)]
struct Chunk {
    hash: AtomicU64,
    slots: Vec<Slot>,
}

impl Clone for Chunk {
    fn clone(&self) -> Chunk {
        Chunk {
            hash: AtomicU64::new(self.hash.load(Ordering::Relaxed)),
            slots: self.slots.clone(),
        }
    }
}

/// The slots in chunks of [`CHUNK`]. Free slots chain through their `row`,
/// the last freed first, so the next spawn's id is a function of the
/// history.
#[derive(Debug, Clone)]
pub(crate) struct Directory {
    chunks: Vec<Arc<Chunk>>,
    len: u32,
    free: u32,
    live: u32,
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
    fn slot(&self, index: u32) -> &Slot {
        &self.chunks[index as usize / CHUNK].slots[index as usize % CHUNK]
    }

    fn slot_mut(&mut self, index: u32) -> &mut Slot {
        let chunk = Arc::make_mut(&mut self.chunks[index as usize / CHUNK]);
        *chunk.hash.get_mut() = 0;
        &mut chunk.slots[index as usize % CHUNK]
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
    pub(crate) fn alloc(&mut self, table: u32, row: u32) -> EntityId {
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
            let empty = Slot {
                generation: 0,
                table: FREE,
                row: NONE,
            };
            self.chunks.push(Arc::new(Chunk {
                hash: AtomicU64::new(0),
                slots: alloc::vec![empty; CHUNK],
            }));
        }
        self.len += 1;
        *self.slot_mut(index) = Slot {
            generation: 0,
            table,
            row,
        };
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
            let cached = chunk.hash.load(Ordering::Relaxed);
            let hash = if cached != 0 {
                cached
            } else {
                let used = (self.len as usize - i * CHUNK).min(CHUNK);
                let mut c = Hasher::new(used as u64);
                for s in &chunk.slots[..used] {
                    c.word(u64::from(s.generation) | u64::from(s.table) << 32);
                    c.word(u64::from(s.row));
                }
                let hash = c.finish().max(1);
                chunk.hash.store(hash, Ordering::Relaxed);
                hash
            };
            h.word(hash);
        }
    }
}
