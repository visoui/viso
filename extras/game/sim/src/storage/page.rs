//! Pages: the unit a revision shares, a write copies and a hash caches.
//!
//! A page is one allocation: a header (reference count, its pool, cached
//! hash and position bounds, write stamp, size, length) and its 16-byte
//! blocks. Pages come from
//! the world's pool, by size class, and a page whose last reference drops
//! goes back to it, so a warm tick that copies pages allocates nothing.

use alloc::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use alloc::sync::Arc;
use core::cell::UnsafeCell;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering, fence};
use std::sync::Mutex;

use super::Stamp;

const BLOCK: usize = 16;

#[repr(C, align(16))]
struct Header {
    refs: AtomicUsize,
    /// The pool it returns to; a live page holds a count on it.
    pool: *const PoolInner,
    /// The hash of its content; 0 until computed after the last write.
    hash: AtomicU64,
    /// When it was last written.
    stamp: UnsafeCell<u64>,
    blocks: u32,
    /// What its owner counts in it (an event page's events).
    len: UnsafeCell<u32>,
    /// While it is free, the next free page: a pointer, not an integer, so
    /// it keeps its provenance. In the header's padding.
    next: UnsafeCell<*mut Header>,
    /// What [`bounds`](Self::bounds) are of: 0 until computed after the
    /// last write, else the field's offset and the rows (see `bounds_key`).
    bounds_of: AtomicU64,
    /// The least and greatest x, y, z of a `Vec3` field over its first rows,
    /// as `f32` bits.
    bounds: [AtomicU32; 6],
}

const _: () = assert!(core::mem::size_of::<Header>() == 80);

/// A page's bounds key while a reader writes the bounds.
const LOCKED: u64 = u64::MAX;

/// What a page's cached bounds are of: a field at `offset`, over `rows`
/// rows. Never 0 or [`LOCKED`].
fn bounds_key(offset: u32, rows: u32) -> u64 {
    (u64::from(offset) + 1) << 32 | u64::from(rows)
}

const HEADER: usize = core::mem::size_of::<Header>();

fn layout(blocks: u32) -> Layout {
    Layout::from_size_align(HEADER + blocks as usize * BLOCK, BLOCK).expect("a page layout")
}

/// A shared page. Its bytes past what its owner wrote, and a record's
/// padding, may be uninitialized.
pub(crate) struct PageRef(NonNull<Header>);

// SAFETY: a page's bytes are written only through `&mut PageRef` while its
// count is 1; shared, it is read-only, and the count and hash are atomic.
unsafe impl Send for PageRef {}
// SAFETY: as above.
unsafe impl Sync for PageRef {}

impl PageRef {
    /// A page of `pool` with at least `bytes` uninitialized bytes, written
    /// at `stamp`.
    pub(crate) fn new(pool: &Pool, bytes: usize, stamp: Stamp) -> PageRef {
        let page = pool.0.take(bytes.div_ceil(BLOCK));
        // SAFETY: a live page holds a count on its pool.
        unsafe { Arc::increment_strong_count(Arc::as_ptr(&pool.0)) };
        // SAFETY: a page from the pool is ours alone.
        unsafe {
            let h = page.as_ptr();
            (*h).pool = Arc::as_ptr(&pool.0);
            (*h).refs.store(1, Ordering::Relaxed);
            (*h).hash.store(0, Ordering::Relaxed);
            (*h).bounds_of.store(0, Ordering::Relaxed);
            *(*h).stamp.get() = stamp.0;
            *(*h).len.get() = 0;
        }
        PageRef(page)
    }

    fn header(&self) -> &Header {
        // SAFETY: the page is live while referenced.
        unsafe { self.0.as_ref() }
    }

    pub(crate) fn stamp(&self) -> Stamp {
        // SAFETY: the stamp changes only through `&mut self` while unique.
        Stamp(unsafe { *self.header().stamp.get() })
    }

    pub(crate) fn len(&self) -> u32 {
        // SAFETY: as for the stamp.
        unsafe { *self.header().len.get() }
    }

    pub(crate) fn bytes(&self) -> usize {
        self.header().blocks as usize * BLOCK
    }

    pub(crate) fn ptr(&self) -> *const u8 {
        // SAFETY: the blocks follow the header in the allocation.
        unsafe { self.0.as_ptr().cast::<u8>().add(HEADER) }
    }

    /// The pool it came from, borrowed.
    fn pool_ref(&self) -> &PoolInner {
        // SAFETY: the page holds a count on its pool, so it is live as long
        // as the page.
        unsafe { &*self.header().pool }
    }

    /// The pool it came from.
    fn pool(&self) -> Pool {
        let pool = self.header().pool;
        // SAFETY: the page holds a count on its pool, so it is live.
        unsafe {
            Arc::increment_strong_count(pool);
            Pool(Arc::from_raw(pool))
        }
    }

    /// Whether another page table or revision holds it too, so a write
    /// would copy it.
    pub(crate) fn is_shared(&self) -> bool {
        self.header().refs.load(Ordering::Acquire) != 1
    }

    /// Puts back the stamp and cached hash it had before a write that
    /// changed nothing, so it reads as never written.
    ///
    /// # Safety
    ///
    /// The page is unique and its bytes are what they were at `stamp`.
    pub(crate) unsafe fn unwrite(&mut self, stamp: Stamp, hash: u64) {
        // SAFETY: unique, so the header's cells are ours.
        unsafe { *self.header().stamp.get() = stamp.0 };
        self.header().hash.store(hash, Ordering::Relaxed);
        self.header().bounds_of.store(0, Ordering::Relaxed);
        self.pool_ref().written.fetch_sub(1, Ordering::Relaxed);
    }

    /// The least and greatest x, y, z of the `Vec3` (three `F32`) at
    /// `offset` in each of its first `rows` records of `stride` bytes,
    /// cached until its next write: revisions sharing the page share it.
    /// `None` for no rows.
    ///
    /// # Safety
    ///
    /// Its first `rows` records of `stride` bytes are initialized, each with
    /// three `F32` at `offset`.
    pub(crate) unsafe fn bounds(&self, offset: u32, stride: usize, rows: u32) -> Option<[f32; 6]> {
        if rows == 0 {
            return None;
        }
        let h = self.header();
        let key = bounds_key(offset, rows);
        // A seqlock: the key, then the values, then the key again; a writer
        // locks the key first, so a reader never takes half of two writes.
        if h.bounds_of.load(Ordering::Acquire) == key {
            let b: [f32; 6] =
                core::array::from_fn(|i| f32::from_bits(h.bounds[i].load(Ordering::Relaxed)));
            fence(Ordering::Acquire);
            if h.bounds_of.load(Ordering::Relaxed) == key {
                return Some(b);
            }
        }
        let mut b = [
            f32::INFINITY,
            f32::INFINITY,
            f32::INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
            f32::NEG_INFINITY,
        ];
        for r in 0..rows as usize {
            // SAFETY: the caller's: three `F32` at `offset` in record `r`.
            let at = unsafe { self.ptr().add(r * stride + offset as usize).cast::<f32>() };
            for k in 0..3 {
                // SAFETY: as above.
                let v = unsafe { at.add(k).read_unaligned() };
                // A NaN widens nothing: no point is within anything of it.
                b[k] = b[k].min(v);
                b[k + 3] = b[k + 3].max(v);
            }
        }
        let held = h.bounds_of.load(Ordering::Relaxed);
        if held != LOCKED
            && h.bounds_of
                .compare_exchange(held, LOCKED, Ordering::Relaxed, Ordering::Relaxed)
                .is_ok()
        {
            fence(Ordering::Release);
            for (i, v) in b.iter().enumerate() {
                h.bounds[i].store(v.to_bits(), Ordering::Relaxed);
            }
            h.bounds_of.store(key, Ordering::Release);
        }
        Some(b)
    }

    /// Its cached hash, or 0.
    pub(crate) fn raw_hash(&self) -> u64 {
        self.header().hash.load(Ordering::Relaxed)
    }

    pub(crate) fn ptr_eq(&self, other: &PageRef) -> bool {
        self.0 == other.0
    }

    /// Its hash, if computed since its last write.
    pub(crate) fn cached_hash(&self) -> Option<u64> {
        match self.header().hash.load(Ordering::Relaxed) {
            0 => None,
            h => Some(h),
        }
    }

    /// Caches `hash` (a hash of 0 is stored as 1). Revisions sharing the
    /// page share the cache.
    pub(crate) fn cache_hash(&self, hash: u64) -> u64 {
        let hash = hash.max(1);
        self.header().hash.store(hash, Ordering::Relaxed);
        self.pool_ref().hashed.fetch_add(1, Ordering::Relaxed);
        hash
    }

    /// The page for a write at `stamp`: this one if nothing else references
    /// it, else a copy from the pool. Its cached hash is gone.
    pub(crate) fn write(&mut self, stamp: Stamp) -> PageMut<'_> {
        let shared = self.header().refs.load(Ordering::Acquire) != 1;
        if shared {
            let copy = PageRef::new(&self.pool(), self.bytes(), stamp);
            // SAFETY: the copy is unique and as large; the source is live.
            unsafe {
                core::ptr::copy_nonoverlapping(self.ptr(), copy.ptr().cast_mut(), self.bytes());
                *copy.header().len.get() = self.len();
            }
            *self = copy;
        }
        // SAFETY: unique, so the header's cells are ours.
        unsafe {
            let at = self.header().stamp.get();
            if shared || *at != stamp.0 {
                self.pool_ref().written.fetch_add(1, Ordering::Relaxed);
            }
            *at = stamp.0;
        }
        self.header().hash.store(0, Ordering::Relaxed);
        self.header().bounds_of.store(0, Ordering::Relaxed);
        PageMut(self)
    }
}

/// A page being written: unique, stamped.
pub(crate) struct PageMut<'a>(&'a mut PageRef);

impl PageMut<'_> {
    pub(crate) fn len(&self) -> u32 {
        self.0.len()
    }

    pub(crate) fn ptr_mut(&mut self) -> *mut u8 {
        self.0.ptr().cast_mut()
    }

    pub(crate) fn set_len(&mut self, len: u32) {
        // SAFETY: unique.
        unsafe { *self.0.header().len.get() = len };
    }

    /// Grows it to at least `bytes`, keeping its content.
    pub(crate) fn grow(&mut self, bytes: usize) {
        if bytes <= self.0.bytes() {
            return;
        }
        let bigger = PageRef::new(&self.0.pool(), bytes, self.0.stamp());
        // SAFETY: the new page is unique and larger.
        unsafe {
            core::ptr::copy_nonoverlapping(self.0.ptr(), bigger.ptr().cast_mut(), self.0.bytes());
            *bigger.header().len.get() = self.0.len();
        }
        *self.0 = bigger;
    }
}

impl Clone for PageRef {
    fn clone(&self) -> PageRef {
        self.header().refs.fetch_add(1, Ordering::Relaxed);
        PageRef(self.0)
    }
}

impl PageRef {
    fn is_unique(&self) -> bool {
        self.header().refs.load(Ordering::Acquire) == 1
    }

    /// Drops this reference; if it was the last, `last` sees the page's
    /// bytes and length before the page goes back to its pool.
    fn release(self, last: impl FnOnce(*mut u8, u32)) {
        let page = core::mem::ManuallyDrop::new(self).0;
        // SAFETY: the reference is given up here, once.
        unsafe { release_raw(page, last) }
    }
}

/// Gives up one reference to `page`.
///
/// # Safety
///
/// The caller held that reference and does not use it again.
unsafe fn release_raw(page: NonNull<Header>, last: impl FnOnce(*mut u8, u32)) {
    // SAFETY: the page is live while the caller's reference is.
    let h = unsafe { page.as_ref() };
    if h.refs.fetch_sub(1, Ordering::Release) == 1 {
        fence(Ordering::Acquire);
        // SAFETY: the last reference: the page is ours until it is given.
        unsafe {
            last(page.as_ptr().cast::<u8>().add(HEADER), *h.len.get());
            let pool = h.pool;
            // The page's count on its pool keeps it live until the page is
            // back, then the count is released.
            (*pool).give(page);
            drop(Arc::from_raw(pool));
        }
    }
}

impl Drop for PageRef {
    fn drop(&mut self) {
        // SAFETY: this reference ends here.
        unsafe { release_raw(self.0, |_, _| {}) }
    }
}

/// A vector of pages kept in a page of its own, so a revision shares a whole
/// column's page table by one reference, and the first write after it copies
/// that table once (one more reference on each page). The table page caches
/// the column's hash: any write through the vector forgets it.
pub(crate) struct PageVec(Option<PageRef>);

const SLOT: usize = core::mem::size_of::<PageRef>();

impl PageVec {
    pub(crate) const fn new() -> PageVec {
        PageVec(None)
    }

    pub(crate) fn len(&self) -> usize {
        self.0.as_ref().map_or(0, |t| t.len() as usize)
    }

    /// Whether `other` shares its very table: the same pages.
    pub(crate) fn same(&self, other: &PageVec) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => a.ptr_eq(b),
            (None, None) => true,
            _ => false,
        }
    }

    pub(crate) fn as_slice(&self) -> &[PageRef] {
        match &self.0 {
            // SAFETY: the table's first `len` slots are live references.
            Some(t) => unsafe { core::slice::from_raw_parts(t.ptr().cast(), t.len() as usize) },
            None => &[],
        }
    }

    pub(crate) fn iter(&self) -> core::slice::Iter<'_, PageRef> {
        self.as_slice().iter()
    }

    /// The bytes of its pages, and of its table, that `newer` does not
    /// share, compared slot by slot.
    pub(crate) fn unshared_bytes(&self, newer: &PageVec) -> usize {
        let Some(table) = &self.0 else { return 0 };
        if newer.0.as_ref().is_some_and(|t| t.ptr_eq(table)) {
            return 0;
        }
        let theirs = newer.as_slice();
        table.bytes()
            + self
                .iter()
                .enumerate()
                .filter(|(i, p)| theirs.get(*i).is_none_or(|q| !q.ptr_eq(p)))
                .map(|(_, p)| p.bytes())
                .sum::<usize>()
    }

    /// The bytes of its pages and its table.
    pub(crate) fn bytes(&self) -> usize {
        self.0.as_ref().map_or(0, |t| {
            t.bytes() + self.iter().map(PageRef::bytes).sum::<usize>()
        })
    }

    /// The table, this revision's own; its cached hash is gone.
    fn own(&mut self) -> Option<&mut PageRef> {
        let t = self.0.as_mut()?;
        if !t.is_unique() {
            let copy = PageRef::new(&t.pool(), t.bytes(), Stamp(0));
            let len = t.len();
            // SAFETY: the copy has the same room; each slot cloned is one
            // more reference on its page.
            unsafe {
                let src = t.ptr().cast::<PageRef>();
                let dst = copy.ptr().cast_mut().cast::<PageRef>();
                for i in 0..len as usize {
                    dst.add(i).write((*src.add(i)).clone());
                }
                *copy.header().len.get() = len;
            }
            release_table(core::mem::replace(t, copy));
        }
        t.header().hash.store(0, Ordering::Relaxed);
        Some(t)
    }

    pub(crate) fn as_mut_slice(&mut self) -> &mut [PageRef] {
        match self.own() {
            // SAFETY: unique; the first `len` slots are live references.
            Some(t) => unsafe {
                core::slice::from_raw_parts_mut(t.ptr().cast_mut().cast(), t.len() as usize)
            },
            None => &mut [],
        }
    }

    pub(crate) fn get_mut(&mut self, i: usize) -> &mut PageRef {
        &mut self.as_mut_slice()[i]
    }

    pub(crate) fn push(&mut self, pool: &Pool, page: PageRef) {
        if self.0.is_none() {
            self.0 = Some(PageRef::new(pool, 8 * SLOT, Stamp(0)));
        }
        let t = self.own().expect("a table");
        let len = t.len() as usize;
        if len == t.bytes() / SLOT {
            let bigger = PageRef::new(pool, 2 * t.bytes(), Stamp(0));
            // SAFETY: the table is unique, so its references move as they
            // are; the old table is left empty.
            unsafe {
                core::ptr::copy_nonoverlapping(t.ptr(), bigger.ptr().cast_mut(), len * SLOT);
                *bigger.header().len.get() = len as u32;
                *t.header().len.get() = 0;
            }
            drop(core::mem::replace(t, bigger));
        }
        // SAFETY: unique, with room for one more slot.
        unsafe {
            t.ptr().cast_mut().cast::<PageRef>().add(len).write(page);
            *t.header().len.get() = len as u32 + 1;
        }
    }

    pub(crate) fn pop(&mut self) -> Option<PageRef> {
        let t = self.own()?;
        let len = t.len().checked_sub(1)?;
        // SAFETY: unique; slot `len` is a live reference, moved out.
        unsafe {
            *t.header().len.get() = len;
            Some(t.ptr().cast::<PageRef>().add(len as usize).read())
        }
    }

    /// The column's hash, if computed since its last write.
    pub(crate) fn cached_hash(&self) -> Option<u64> {
        self.0.as_ref()?.cached_hash()
    }

    pub(crate) fn cache_hash(&self, hash: u64) -> u64 {
        match &self.0 {
            Some(t) => t.cache_hash(hash),
            None => hash,
        }
    }
}

/// Drops a table reference, and with the last one the references it holds.
fn release_table(t: PageRef) {
    t.release(|ptr, len| {
        // SAFETY: the last reference to the table: its slots are ours.
        unsafe {
            core::ptr::drop_in_place(core::ptr::slice_from_raw_parts_mut(
                ptr.cast::<PageRef>(),
                len as usize,
            ))
        }
    });
}

impl Clone for PageVec {
    fn clone(&self) -> PageVec {
        PageVec(self.0.clone())
    }

    /// Takes `other`'s pages; already sharing them, it touches no count, so
    /// a copy of an unchanged store costs no atomic operation.
    fn clone_from(&mut self, other: &PageVec) {
        if !self.same(other) {
            *self = other.clone();
        }
    }
}

impl Drop for PageVec {
    fn drop(&mut self) {
        if let Some(t) = self.0.take() {
            release_table(t);
        }
    }
}

impl core::ops::Index<usize> for PageVec {
    type Output = PageRef;
    fn index(&self, i: usize) -> &PageRef {
        &self.as_slice()[i]
    }
}

impl<'a> IntoIterator for &'a PageVec {
    type Item = &'a PageRef;
    type IntoIter = core::slice::Iter<'a, PageRef>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// The size classes, in blocks: powers of two and 1.5 times each, so a
/// page loses at most a quarter to rounding.
const fn class_blocks(class: usize) -> usize {
    match class {
        0 => 1,
        c if c % 2 == 1 => 1 << c.div_ceil(2),
        c => 3 << (c / 2 - 1),
    }
}

const CLASSES: usize = 48;

/// The class of a page of `blocks`: the smallest at least as large, the
/// classes being the powers of two and three times each.
fn class_of(blocks: usize) -> usize {
    if blocks <= 1 {
        return 0;
    }
    // The smallest power of two at least `blocks` is `1 << k`.
    let k = (usize::BITS - (blocks - 1).leading_zeros()) as usize;
    let class = if k >= 2 && 3 << (k - 2) >= blocks {
        2 * k - 2
    } else {
        2 * k - 1
    };
    assert!(class < CLASSES, "a page under the largest class");
    class
}

/// What a world's pages did, counted since the world started
/// (`game.pages_written`, `_hashed`, `_allocated`, `_pooled`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PageCounts {
    /// A stamp's first write of a page, copied or in place.
    pub written: u64,
    /// Pages whose hash was computed rather than read from their cache.
    pub hashed: u64,
    /// Pages taken from the allocator.
    pub allocated: u64,
    /// Pages taken from the pool's free lists.
    pub pooled: u64,
}

impl PageCounts {
    /// What happened between `before` and these.
    pub fn since(self, before: PageCounts) -> PageCounts {
        PageCounts {
            written: self.written.saturating_sub(before.written),
            hashed: self.hashed.saturating_sub(before.hashed),
            allocated: self.allocated.saturating_sub(before.allocated),
            pooled: self.pooled.saturating_sub(before.pooled),
        }
    }
}

/// The most free page bytes a pool keeps unless told otherwise
/// (`[world] pool_bytes`); past it, pages go back to the allocator.
pub(crate) const RETAIN: usize = 64 << 20;

/// A world's pages: a free list per size class, each behind an OS mutex,
/// shared by the world's revisions.
#[derive(Clone)]
pub(crate) struct Pool(Arc<PoolInner>);

struct FreeList(*mut Header);

// SAFETY: the pages a free list chains are owned by no one but it.
unsafe impl Send for FreeList {}

pub(crate) struct PoolInner {
    /// Each class's free pages, chained through their headers.
    free: [Mutex<FreeList>; CLASSES],
    retained: AtomicUsize,
    /// The most free page bytes it keeps.
    retain: AtomicUsize,
    allocated: AtomicU64,
    pooled: AtomicU64,
    written: AtomicU64,
    hashed: AtomicU64,
}

impl Default for Pool {
    fn default() -> Pool {
        Pool(Arc::new(PoolInner {
            free: core::array::from_fn(|_| Mutex::new(FreeList(core::ptr::null_mut()))),
            retained: AtomicUsize::new(0),
            retain: AtomicUsize::new(RETAIN),
            allocated: AtomicU64::new(0),
            pooled: AtomicU64::new(0),
            written: AtomicU64::new(0),
            hashed: AtomicU64::new(0),
        }))
    }
}

impl Pool {
    /// How many pages came from the allocator, and how many from the pool.
    /// Keeps at most `bytes` of free pages from now on; what it holds
    /// past that goes back to the allocator as it is next taken.
    pub(crate) fn set_retain(&self, bytes: usize) {
        self.0.retain.store(bytes, Ordering::Relaxed);
    }

    pub(crate) fn counters(&self) -> (u64, u64) {
        (
            self.0.allocated.load(Ordering::Relaxed),
            self.0.pooled.load(Ordering::Relaxed),
        )
    }

    /// The pages counted so far: written (a stamp's first write of a page,
    /// a copy or in place), hashed, from the allocator, from the pool.
    pub(crate) fn page_counts(&self) -> PageCounts {
        PageCounts {
            written: self.0.written.load(Ordering::Relaxed),
            hashed: self.0.hashed.load(Ordering::Relaxed),
            allocated: self.0.allocated.load(Ordering::Relaxed),
            pooled: self.0.pooled.load(Ordering::Relaxed),
        }
    }
}

impl PoolInner {
    fn take(&self, blocks: usize) -> NonNull<Header> {
        let class = class_of(blocks);
        let pooled = {
            let mut head = self.free[class].lock().unwrap_or_else(|e| e.into_inner());
            NonNull::new(head.0).inspect(|page| {
                // SAFETY: a free page holds the next free page.
                head.0 = unsafe { *page.as_ref().next.get() };
            })
        };
        if let Some(page) = pooled {
            self.retained
                .fetch_sub(layout(class_blocks(class) as u32).size(), Ordering::Relaxed);
            self.pooled.fetch_add(1, Ordering::Relaxed);
            return page;
        }
        self.allocated.fetch_add(1, Ordering::Relaxed);
        let blocks = class_blocks(class) as u32;
        let l = layout(blocks);
        // SAFETY: the layout is non-zero (the header).
        let raw = unsafe { alloc(l) }.cast::<Header>();
        let Some(page) = NonNull::new(raw) else {
            handle_alloc_error(l)
        };
        // SAFETY: fresh, aligned for a header.
        unsafe {
            page.as_ptr().write(Header {
                refs: AtomicUsize::new(0),
                pool: core::ptr::null(),
                hash: AtomicU64::new(0),
                stamp: UnsafeCell::new(0),
                next: UnsafeCell::new(core::ptr::null_mut()),
                blocks,
                len: UnsafeCell::new(0),
                bounds_of: AtomicU64::new(0),
                bounds: Default::default(),
            })
        };
        page
    }

    fn give(&self, page: NonNull<Header>) {
        // SAFETY: the last reference is gone; the page is ours.
        let blocks = unsafe { page.as_ref().blocks };
        let size = layout(blocks).size();
        if self.retained.fetch_add(size, Ordering::Relaxed) + size
            > self.retain.load(Ordering::Relaxed)
        {
            self.retained.fetch_sub(size, Ordering::Relaxed);
            // SAFETY: allocated with this layout.
            unsafe { dealloc(page.as_ptr().cast(), layout(blocks)) };
            return;
        }
        let mut head = self.free[class_of(blocks as usize)]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // SAFETY: as above.
        unsafe { *page.as_ref().next.get() = head.0 };
        head.0 = page.as_ptr();
    }
}

impl Drop for PoolInner {
    fn drop(&mut self) {
        for list in &mut self.free {
            let mut at = list.get_mut().unwrap_or_else(|e| e.into_inner()).0;
            while let Some(page) = NonNull::new(at) {
                // SAFETY: a free page, owned by the pool, chained by `next`.
                unsafe {
                    at = *page.as_ref().next.get();
                    dealloc(page.as_ptr().cast(), layout(page.as_ref().blocks));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classes_are_powers_of_two_and_halfway() {
        let c: alloc::vec::Vec<_> = (0..10).map(class_blocks).collect();
        assert_eq!(c, [1, 2, 3, 4, 6, 8, 12, 16, 24, 32]);
        assert_eq!(class_blocks(class_of(17)), 24);
        assert_eq!(class_blocks(class_of(1024)), 1024);
        // The closed form is the smallest class that fits.
        for blocks in 0..5000 {
            let scan = (0..CLASSES).find(|&c| class_blocks(c) >= blocks).unwrap();
            assert_eq!(class_of(blocks), scan, "{blocks}");
        }
    }

    #[test]
    fn a_pages_bounds_are_cached_until_its_next_write_and_shared_with_its_copies() {
        let pool = Pool::default();
        // Two records of 16 bytes, a `Vec3` at 4.
        let mut a = PageRef::new(&pool, 32, Stamp(1));
        let put = |page: &mut PageRef, stamp: u64, xs: [[f32; 3]; 2]| {
            let mut w = page.write(Stamp(stamp));
            for (r, x) in xs.iter().enumerate() {
                for (k, v) in x.iter().enumerate() {
                    // SAFETY: within the page's 32 bytes.
                    unsafe {
                        w.ptr_mut()
                            .add(r * 16 + 4 + k * 4)
                            .cast::<f32>()
                            .write_unaligned(*v)
                    };
                }
            }
        };
        put(&mut a, 1, [[1.0, 2.0, 3.0], [-1.0, 5.0, f32::NAN]]);
        // SAFETY: two records of 16 bytes, three `F32` at 4.
        let bounds = |p: &PageRef, rows| unsafe { p.bounds(4, 16, rows) };
        assert_eq!(bounds(&a, 0), None);
        assert_eq!(
            bounds(&a, 2),
            Some([-1.0, 2.0, 3.0, 1.0, 5.0, 3.0]),
            "NaN widens nothing"
        );
        assert_eq!(
            bounds(&a, 1),
            Some([1.0, 2.0, 3.0, 1.0, 2.0, 3.0]),
            "keyed by rows"
        );
        // Cached: bytes changed behind the page's back are not read again.
        // SAFETY: unique; within the page.
        unsafe {
            a.ptr()
                .cast_mut()
                .add(4)
                .cast::<f32>()
                .write_unaligned(-9.0)
        };
        assert_eq!(bounds(&a, 1), Some([1.0, 2.0, 3.0, 1.0, 2.0, 3.0]));
        // A copy sharing the page shares them; a write drops them.
        let b = a.clone();
        assert_eq!(bounds(&b, 1), Some([1.0, 2.0, 3.0, 1.0, 2.0, 3.0]));
        put(&mut a, 2, [[7.0, 7.0, 7.0], [8.0, 8.0, 8.0]]);
        assert_eq!(bounds(&a, 2), Some([7.0, 7.0, 7.0, 8.0, 8.0, 8.0]));
        assert_eq!(bounds(&b, 1), Some([1.0, 2.0, 3.0, 1.0, 2.0, 3.0]));
    }

    #[test]
    fn a_pool_keeps_free_pages_within_its_budget() {
        let pool = Pool::default();
        pool.set_retain(0);
        drop(PageRef::new(&pool, 48, Stamp(1)));
        let _ = PageRef::new(&pool, 48, Stamp(2));
        assert_eq!(pool.counters(), (2, 0), "none kept: both allocated");
        pool.set_retain(1 << 20);
        drop(PageRef::new(&pool, 48, Stamp(3)));
        let _ = PageRef::new(&pool, 48, Stamp(4));
        assert_eq!(pool.counters(), (3, 1), "kept and taken again");
    }

    #[test]
    fn a_write_copies_a_shared_page_and_the_last_drop_pools_it() {
        let pool = Pool::default();
        let mut a = PageRef::new(&pool, 40, Stamp(1));
        assert_eq!(a.bytes(), 48);
        // SAFETY: unique.
        unsafe { a.write(Stamp(1)).ptr_mut().write(7) };
        let b = a.clone();
        assert!(a.ptr_eq(&b));
        // SAFETY: the copy has room for a byte.
        unsafe { a.write(Stamp(2)).ptr_mut().write(9) };
        assert!(!a.ptr_eq(&b));
        // SAFETY: both pages have their first byte written.
        unsafe {
            assert_eq!(*b.ptr(), 7);
            assert_eq!(*a.ptr(), 9);
        }
        assert_eq!((a.stamp(), b.stamp()), (Stamp(2), Stamp(1)));
        assert_eq!(pool.counters(), (2, 0));
        drop(b);
        let _c = PageRef::new(&pool, 48, Stamp(3));
        assert_eq!(pool.counters(), (2, 1));
        // Pages outlive the pool handle they came from.
        drop(pool);
        drop(a);
    }
}
