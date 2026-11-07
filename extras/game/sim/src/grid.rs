//! A uniform grid over boxes, the broadphase of the world's physics step.
//!
//! A box covering at most [`WIDE`] cells is entered once per cell into a
//! list sorted by cell key, so a query looks up the run of each cell its region
//! covers; a box covering more (a floor) goes to a short list every query
//! returns. A query returns every box whose cells meet the region's: a
//! superset of the boxes overlapping it, which the caller tests exactly.
//! Boxes and regions come from [`bounds`], padded past any rounding of the
//! exact tests, so a box the query misses cannot overlap the region.
//!
//! Two boxes that overlap share a cell: the one holding the lowest corner of
//! their overlap, which a pair search ([`Grid::cells`]) counts each pair in
//! once.
//!
//! Building sorts the entries and indexes each cell's run by hash; the buffers are kept, so a warmed-up grid
//! rebuilds without allocating.

use alloc::vec::Vec;

#[cfg(not(feature = "std"))]
use viso_behavior::FloatMath as _;

/// The most cells a box is entered in before it counts as wide.
const WIDE: i64 = 64;

/// The most cells a query visits before it gives up and the caller tests
/// every box.
const MAX_QUERY: i64 = 512;

/// The cell coordinate range, ±2^20, which the 21-bit fields of a key hold.
const LIMIT: i32 = (1 << 20) - 1;

/// A box's lowest and highest corners.
pub(super) type Bounds = ([f32; 3], [f32; 3]);

/// The bounds of a box at `center` with half extents `half`, padded by a
/// millimetre and a relative 2^-17 of its magnitude, well past the rounding
/// of an `f32` comparison of centres and extents.
pub(super) fn bounds(center: [f32; 3], half: [f32; 3]) -> Bounds {
    let mut lo = [0.0; 3];
    let mut hi = [0.0; 3];
    for i in 0..3 {
        let pad = 1e-3 + (center[i].abs() + half[i]) * (1.0 / 131_072.0);
        lo[i] = center[i] - half[i] - pad;
        hi[i] = center[i] + half[i] + pad;
    }
    (lo, hi)
}

/// The cell of `p` in a grid of `inv` cells per metre.
pub(super) fn cell_at(inv: f32, p: [f32; 3]) -> [i32; 3] {
    // `as` saturates and maps NaN to 0; a NaN box overlaps nothing.
    p.map(|v| ((v * inv).floor() as i32).clamp(-LIMIT, LIMIT))
}

/// A grid of slots by the cells their boxes cover.
#[derive(Debug, Default)]
pub(super) struct Grid {
    /// Cells per metre.
    inv: f32,
    /// `(cell key, slot)`, sorted once built.
    entries: Vec<(u64, u32)>,
    wide: Vec<u32>,
    /// Each cell that has entries: its key and its run of `entries`, by
    /// open addressing (at most half full), built with the grid.
    index: Vec<(u64, u32, u32)>,
}

/// No cell: no key reaches it (keys have 63 bits).
const EMPTY: u64 = u64::MAX;

impl Grid {
    /// Empties it for cells `cell` metres wide.
    pub(super) fn clear(&mut self, cell: f32) {
        self.inv = 1.0 / cell;
        self.entries.clear();
        self.wide.clear();
        self.index.clear();
    }

    /// Enters `slot` with box `bounds`.
    pub(super) fn insert(&mut self, slot: u32, (lo, hi): Bounds) {
        let (lo, hi) = (self.cell(lo), self.cell(hi));
        if span(lo, hi) > WIDE {
            self.wide.push(slot);
            return;
        }
        for x in lo[0]..=hi[0] {
            for y in lo[1]..=hi[1] {
                for z in lo[2]..=hi[2] {
                    self.entries.push((key([x, y, z]), slot));
                }
            }
        }
    }

    /// Sorts the entries by cell; call it after the last insert, before a
    /// query.
    pub(super) fn finish(&mut self) {
        self.entries.sort_unstable_by_key(|e| e.0);
        let cells = self.entries.chunk_by(|a, b| a.0 == b.0).count();
        let size = (cells * 2).next_power_of_two().max(16);
        self.index.clear();
        self.index.resize(size, (EMPTY, 0, 0));
        let mask = size - 1;
        let mut start = 0;
        for run in self.entries.chunk_by(|a, b| a.0 == b.0) {
            let mut i = spread(run[0].0) & mask;
            while self.index[i].0 != EMPTY {
                i = (i + 1) & mask;
            }
            self.index[i] = (run[0].0, start as u32, run.len() as u32);
            start += run.len();
        }
    }

    /// The entries of the cell `key`.
    fn run(&self, key: u64) -> &[(u64, u32)] {
        if self.index.is_empty() {
            return &[];
        }
        let mask = self.index.len() - 1;
        let mut i = spread(key) & mask;
        loop {
            match self.index[i] {
                (k, start, len) if k == key => {
                    return &self.entries[start as usize..(start + len) as usize];
                }
                (EMPTY, ..) => return &[],
                _ => i = (i + 1) & mask,
            }
        }
    }

    /// Appends to `out` every slot whose box may overlap `bounds`, a slot
    /// covering several of its cells once per cell. False, appending
    /// nothing, when the region covers too many cells to be worth it.
    pub(super) fn query(&self, (lo, hi): Bounds, out: &mut Vec<u32>) -> bool {
        let (lo, hi) = (self.cell(lo), self.cell(hi));
        if span(lo, hi) > MAX_QUERY {
            return false;
        }
        for x in lo[0]..=hi[0] {
            for y in lo[1]..=hi[1] {
                for z in lo[2]..=hi[2] {
                    out.extend(self.run(key([x, y, z])).iter().map(|e| e.1));
                }
            }
        }
        out.extend_from_slice(&self.wide);
        true
    }

    /// The slots of each cell that has any, cell by cell, with the cell;
    /// built.
    pub(super) fn cells(&self) -> impl Iterator<Item = ([i32; 3], &[(u64, u32)])> {
        self.entries
            .chunk_by(|a, b| a.0 == b.0)
            .map(|run| (cell_of(run[0].0), run))
    }

    /// The wide slots.
    pub(super) fn wide(&self) -> &[u32] {
        &self.wide
    }

    /// The cell of point `p`, each coordinate clamped to the key range;
    /// monotone, so overlapping boxes keep overlapping cell ranges, and the
    /// cell of a componentwise maximum is the maximum of the cells.
    pub(super) fn cell(&self, p: [f32; 3]) -> [i32; 3] {
        cell_at(self.inv, p)
    }
}

/// The number of cells from `lo` to `hi`.
fn span(lo: [i32; 3], hi: [i32; 3]) -> i64 {
    (0..3)
        .map(|i| i64::from(hi[i]) - i64::from(lo[i]) + 1)
        .product()
}

/// A key's place in the index, before probing.
fn spread(key: u64) -> usize {
    (key.wrapping_mul(0x9e37_79b9_7f4a_7c15) >> 32) as usize
}

/// A cell's key: its three coordinates offset into 21 bits each.
fn key(cell: [i32; 3]) -> u64 {
    cell.iter()
        .fold(0, |key, &c| key << 21 | (c + LIMIT) as u64)
}

/// The cell a key names.
fn cell_of(key: u64) -> [i32; 3] {
    let field = |shift: u32| ((key >> shift) & 0x1f_ffff) as i32 - LIMIT;
    [field(42), field(21), field(0)]
}

/// A grid of slots by the cells their boxes cover, kept box by box: a box
/// enters and leaves in time of its cells, so a few changed blocks cost
/// what they cover, not a rebuild. Each cell's slots are a list through a
/// shared slab, so entering allocates nothing once warm. A query's slots
/// come in no order.
#[derive(Debug, Default)]
pub(super) struct LiveGrid {
    /// Cells per metre.
    inv: f32,
    /// By slot: the box it was entered with.
    at: Vec<Option<Bounds>>,
    /// `(slot, next)`: the entries of the cells' lists, [`NIL`] ending one.
    nodes: Vec<(u32, u32)>,
    /// The first free node.
    free: u32,
    /// Each cell key's list head, by open addressing (at most half full);
    /// a cell whose list emptied keeps its key, [`NIL`] at its head, until
    /// the index is compacted.
    index: Vec<(u64, u32)>,
    keys: usize,
    empty: usize,
    wide: Vec<u32>,
    len: usize,
    /// Scratch: `(cell key, slot)` for a rebuild.
    sorted: Vec<(u64, u32)>,
}

/// No node.
const NIL: u32 = u32::MAX;

impl LiveGrid {
    /// Empties it for cells `cell` metres wide.
    pub(super) fn clear(&mut self, cell: f32) {
        self.inv = 1.0 / cell;
        self.at.clear();
        self.nodes.clear();
        self.free = NIL;
        self.index.clear();
        self.keys = 0;
        self.empty = 0;
        self.wide.clear();
        self.len = 0;
    }

    /// How many slots it holds.
    pub(super) fn len(&self) -> usize {
        self.len
    }

    /// Empties it for cells `cell` metres wide and enters each of `boxes`,
    /// each cell's list in consecutive nodes, as a query reads them best.
    pub(super) fn rebuild(&mut self, cell: f32, boxes: impl Iterator<Item = (u32, Bounds)>) {
        self.clear(cell);
        let mut sorted = core::mem::take(&mut self.sorted);
        sorted.clear();
        for (slot, bounds) in boxes {
            let s = slot as usize;
            if self.at.len() <= s {
                self.at.resize(s + 1, None);
            }
            self.at[s] = Some(bounds);
            self.len += 1;
            let (lo, hi) = (cell_at(self.inv, bounds.0), cell_at(self.inv, bounds.1));
            if span(lo, hi) > WIDE {
                self.wide.push(slot);
                continue;
            }
            for x in lo[0]..=hi[0] {
                for y in lo[1]..=hi[1] {
                    for z in lo[2]..=hi[2] {
                        sorted.push((key([x, y, z]), slot));
                    }
                }
            }
        }
        sorted.sort_unstable_by_key(|e| e.0);
        let cells = sorted.chunk_by(|a, b| a.0 == b.0).count();
        let size = (cells * 2).next_power_of_two().max(16);
        self.index.resize(size, (EMPTY, NIL));
        self.keys = cells;
        let mut start = 0;
        for run in sorted.chunk_by(|a, b| a.0 == b.0) {
            let n = run.len();
            for (i, &(_, slot)) in run.iter().enumerate() {
                let next = if i + 1 < n {
                    (start + i + 1) as u32
                } else {
                    NIL
                };
                self.nodes.push((slot, next));
            }
            self.place(run[0].0, start as u32);
            start += n;
        }
        self.sorted = sorted;
    }

    /// Enters `slot` with box `bounds`; it holds none.
    pub(super) fn insert(&mut self, slot: u32, bounds: Bounds) {
        let s = slot as usize;
        if self.at.len() <= s {
            self.at.resize(s + 1, None);
        }
        debug_assert!(self.at[s].is_none(), "slot {slot} entered twice");
        self.at[s] = Some(bounds);
        self.len += 1;
        let (lo, hi) = (cell_at(self.inv, bounds.0), cell_at(self.inv, bounds.1));
        if span(lo, hi) > WIDE {
            self.wide.push(slot);
            return;
        }
        for x in lo[0]..=hi[0] {
            for y in lo[1]..=hi[1] {
                for z in lo[2]..=hi[2] {
                    let i = self.entry(key([x, y, z]));
                    let head = self.index[i].1;
                    if head == NIL {
                        self.empty -= 1;
                    }
                    let node = match self.free {
                        NIL => {
                            self.nodes.push((slot, head));
                            (self.nodes.len() - 1) as u32
                        }
                        n => {
                            self.free = self.nodes[n as usize].1;
                            self.nodes[n as usize] = (slot, head);
                            n
                        }
                    };
                    self.index[i].1 = node;
                }
            }
        }
    }

    /// Takes `slot` out, with the box it was entered with.
    pub(super) fn remove(&mut self, slot: u32) -> Option<Bounds> {
        let bounds = self.at.get_mut(slot as usize)?.take()?;
        self.len -= 1;
        let (lo, hi) = (cell_at(self.inv, bounds.0), cell_at(self.inv, bounds.1));
        if span(lo, hi) > WIDE {
            let i = self.wide.iter().position(|&w| w == slot).expect("entered");
            self.wide.swap_remove(i);
            return Some(bounds);
        }
        for x in lo[0]..=hi[0] {
            for y in lo[1]..=hi[1] {
                for z in lo[2]..=hi[2] {
                    let i = self.find(key([x, y, z])).expect("entered");
                    let (mut prev, mut n) = (NIL, self.index[i].1);
                    while self.nodes[n as usize].0 != slot {
                        prev = n;
                        n = self.nodes[n as usize].1;
                    }
                    let next = self.nodes[n as usize].1;
                    match prev {
                        NIL => self.index[i].1 = next,
                        p => self.nodes[p as usize].1 = next,
                    }
                    self.nodes[n as usize].1 = self.free;
                    self.free = n;
                    if self.index[i].1 == NIL {
                        self.empty += 1;
                    }
                }
            }
        }
        // Emptied cells past the live ones: index the live ones again.
        if self.empty > 64 && self.empty * 2 > self.keys {
            self.reindex(self.keys - self.empty);
        }
        Some(bounds)
    }

    /// Appends to `out` every slot whose box may overlap `bounds`, a slot
    /// covering several of its cells once per cell. False, appending
    /// nothing, when the region covers too many cells to be worth it.
    pub(super) fn query(&self, (lo, hi): Bounds, out: &mut Vec<u32>) -> bool {
        let (lo, hi) = (cell_at(self.inv, lo), cell_at(self.inv, hi));
        if span(lo, hi) > MAX_QUERY {
            return false;
        }
        for x in lo[0]..=hi[0] {
            for y in lo[1]..=hi[1] {
                for z in lo[2]..=hi[2] {
                    if let Some(i) = self.find(key([x, y, z])) {
                        let mut n = self.index[i].1;
                        while n != NIL {
                            let (slot, next) = self.nodes[n as usize];
                            out.push(slot);
                            n = next;
                        }
                    }
                }
            }
        }
        out.extend_from_slice(&self.wide);
        true
    }

    /// The index entry of cell `key`, if the index holds it.
    #[inline]
    fn find(&self, key: u64) -> Option<usize> {
        if self.index.is_empty() {
            return None;
        }
        let mask = self.index.len() - 1;
        let mut i = spread(key) & mask;
        loop {
            match self.index[i].0 {
                k if k == key => return Some(i),
                EMPTY => return None,
                _ => i = (i + 1) & mask,
            }
        }
    }

    /// The index entry of cell `key`, made with an empty list if the index
    /// holds none.
    fn entry(&mut self, key: u64) -> usize {
        if let Some(i) = self.find(key) {
            return i;
        }
        if (self.keys + 1) * 2 > self.index.len() {
            self.reindex(self.keys + 1);
        }
        self.keys += 1;
        self.empty += 1;
        self.place(key, NIL)
    }

    fn place(&mut self, key: u64, head: u32) -> usize {
        let mask = self.index.len() - 1;
        let mut i = spread(key) & mask;
        while self.index[i].0 != EMPTY {
            i = (i + 1) & mask;
        }
        self.index[i] = (key, head);
        i
    }

    /// Indexes the cells whose lists hold any again, in a table for twice
    /// `cells`, dropping the emptied ones.
    fn reindex(&mut self, cells: usize) {
        let size = (cells * 2).next_power_of_two().max(16);
        let old = core::mem::replace(&mut self.index, alloc::vec![(EMPTY, NIL); size]);
        self.keys = 0;
        self.empty = 0;
        for (k, head) in old {
            if k != EMPTY && head != NIL {
                self.place(k, head);
                self.keys += 1;
            }
        }
    }
}
