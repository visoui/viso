//! The entity directory: for each slot its generation and where its row is,
//! in chunks a revision shares and a write copies.

use super::Stamp;
use super::command::PENDING_FLOOR;
use super::hash::Hasher;
use super::page::{PageRef, PageVec, Pool};
use crate::EntityId;

const CHUNK: usize = 1024;
/// The `table` of a free slot; its `row` is the next free slot.
const FREE: u32 = u32::MAX;
/// No free slot.
const NONE: u32 = u32::MAX;
/// The `table` of a restored live slot until its row is placed.
const UNPLACED: u32 = u32::MAX - 1;
/// The `table` of a slot reserved for a spawn not yet committed.
const RESERVED: u32 = u32::MAX - 2;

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
    chunks: PageVec,
    len: u32,
    free: u32,
    live: u32,
}

impl Directory {
    /// The bytes of its chunks that `newer` does not share.
    pub(crate) fn unshared_bytes(&self, newer: &Directory) -> usize {
        self.chunks.unshared_bytes(&newer.chunks)
    }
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
            chunks: PageVec::new(),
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
        let mut chunk = self.chunks.get_mut(index as usize / CHUNK).write(Stamp(0));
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
        (slot.table < RESERVED && slot.generation == id.generation())
            .then_some((slot.table, slot.row))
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
            self.chunks.push(
                pool,
                PageRef::new(pool, CHUNK * core::mem::size_of::<Slot>(), Stamp(0)),
            );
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

    /// Takes the slot the next spawn would, for a spawn whose id is known
    /// before its commit: not live until [`place_reserved`]. Reservations
    /// given back newest first leave the directory as it was.
    ///
    /// [`place_reserved`]: Self::place_reserved
    pub(crate) fn reserve(&mut self, pool: &Pool) -> EntityId {
        let id = self.alloc(pool, RESERVED, 0);
        self.live -= 1;
        id
    }

    /// Gives back the reservation `id`, the newest one held: a slot taken
    /// new is dropped again, one taken from the free chain heads it again.
    pub(crate) fn unreserve(&mut self, id: EntityId) {
        let index = id.index();
        debug_assert_eq!(self.slot(index).table, RESERVED);
        // A new slot has generation 0 and is the last; a freed one has a
        // later generation.
        if index + 1 == self.len && id.generation() == 0 && self.slot(index).generation == 0 {
            self.len -= 1;
            if self.len as usize == (self.chunks.len() - 1) * CHUNK {
                self.chunks.pop();
            }
            return;
        }
        let next = self.free;
        let slot = self.slot_mut(index);
        slot.table = FREE;
        slot.row = next;
        self.free = index;
    }

    /// Makes the reservation `id` live, in `table` at `row`.
    pub(crate) fn place_reserved(&mut self, id: EntityId, table: u32, row: u32) {
        let slot = self.slot_mut(id.index());
        debug_assert!(slot.table == RESERVED && slot.generation == id.generation());
        slot.table = table;
        slot.row = row;
        self.live += 1;
    }

    /// Whether `id` is a reservation not yet placed.
    pub(crate) fn is_reserved(&self, id: EntityId) -> bool {
        id.index() < self.len && {
            let slot = self.slot(id.index());
            slot.table == RESERVED && slot.generation == id.generation()
        }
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

    /// The free chain's head, `u32::MAX` if none.
    pub(crate) fn free_head(&self) -> u32 {
        self.free
    }

    pub(crate) fn slot_count(&self) -> u32 {
        self.len
    }

    /// Slot `index` below `len`: its generation, and if it is free the next
    /// free slot (`u32::MAX` for none).
    pub(crate) fn raw_slot(&self, index: u32) -> (u32, Option<u32>) {
        let s = self.slot(index);
        (s.generation, (s.table == FREE).then_some(s.row))
    }

    /// A directory of `len` slots, each as `slot` gives it from its index
    /// (as [`raw_slot`](Self::raw_slot) did), with its free chain's head
    /// and live count. Each live slot is [`UNPLACED`] until
    /// [`place_rows`](Self::place_rows) places it.
    pub(crate) fn restore<E>(
        pool: &Pool,
        len: u32,
        free: u32,
        live: u32,
        mut slot: impl FnMut() -> Result<(u32, Option<u32>), E>,
    ) -> Result<Directory, E> {
        let mut d = Directory::default();
        let size = CHUNK * core::mem::size_of::<Slot>();
        let mut i = 0;
        while i < len {
            let mut chunk = PageRef::new(pool, size, Stamp(0));
            let n = (len - i).min(CHUNK as u32);
            let ptr = chunk.write(Stamp(0)).ptr_mut().cast::<Slot>();
            for k in 0..n {
                let (generation, next) = slot()?;
                let (table, row) = match next {
                    Some(next) => (FREE, next),
                    None => (UNPLACED, 0),
                };
                // SAFETY: the chunk has room for `CHUNK` slots.
                unsafe {
                    ptr.add(k as usize).write(Slot {
                        generation,
                        table,
                        row,
                    })
                };
            }
            d.chunks.push(pool, chunk);
            d.len += n;
            i += n;
        }
        d.free = free;
        d.live = live;
        Ok(d)
    }

    /// Places `ids`, each restored and not yet placed, in `table` from row
    /// `first` on; false if one is not such a slot.
    pub(crate) fn place_rows(&mut self, ids: &[EntityId], table: u32, first: u32) -> bool {
        let mut at: Option<(usize, *mut Slot)> = None;
        for (k, id) in ids.iter().enumerate() {
            if id.index() >= self.len {
                return false;
            }
            let c = id.index() as usize / CHUNK;
            let base = match at {
                Some((ac, p)) if ac == c => p,
                _ => {
                    let p = self
                        .chunks
                        .get_mut(c)
                        .write(Stamp(0))
                        .ptr_mut()
                        .cast::<Slot>();
                    at = Some((c, p));
                    p
                }
            };
            // SAFETY: the chunk is this revision's own and holds the slot.
            let slot = unsafe { &mut *base.add(id.index() as usize % CHUNK) };
            if slot.table != UNPLACED || slot.generation != id.generation() {
                return false;
            }
            slot.table = table;
            slot.row = first + k as u32;
        }
        true
    }

    /// Whether a restored directory holds together: every live slot placed
    /// and of a generation below the pending ones, as many as it counts,
    /// and its free chain every free slot once.
    pub(crate) fn is_consistent(&self) -> bool {
        let mut live = 0;
        for i in 0..self.len {
            let s = self.slot(i);
            if s.generation >= PENDING_FLOOR || s.table == UNPLACED || s.table == RESERVED {
                return false;
            }
            live += u32::from(s.table != FREE);
        }
        if live != self.live {
            return false;
        }
        let (mut at, mut free) = (self.free, 0);
        while at != NONE {
            if at >= self.len || free == self.len - live || self.slot(at).table != FREE {
                return false;
            }
            at = self.slot(at).row;
            free += 1;
        }
        free == self.len - live
    }

    /// Hashes the slots in use and the free chain's head into `h`, each
    /// chunk's hash cached in it: each slot's generation, and a free slot's
    /// link. Where a live entity's row is, the tables' entity pages tell, so
    /// table ids — which depend on when tables were made — are no part of it.
    pub(crate) fn hash(&self, h: &mut Hasher) {
        h.word(u64::from(self.len));
        h.word(u64::from(self.free));
        for (i, chunk) in self.chunks.iter().enumerate() {
            let hash = chunk.cached_hash().unwrap_or_else(|| {
                let used = (self.len as usize - i * CHUNK).min(CHUNK);
                let mut c = Hasher::new(used as u64);
                for k in 0..used {
                    let s = self.slot((i * CHUNK + k) as u32);
                    let free = s.table == FREE;
                    c.word(u64::from(s.generation) | (u64::from(free) << 32));
                    if free {
                        c.word(u64::from(s.row));
                    }
                }
                chunk.cache_hash(c.finish())
            });
            h.word(hash);
        }
    }
}
