//! Pages: the unit a revision shares, a write copies and a hash caches.
//!
//! A page is one allocation: a header (reference count, its pool, cached
//! hash, write stamp, size, length) and its 16-byte blocks. Pages come from
//! the world's pool, by size class, and a page whose last reference drops
//! goes back to it, so a warm tick that copies pages allocates nothing.

use alloc::alloc::{Layout, alloc, dealloc, handle_alloc_error};
use alloc::sync::Arc;
use core::cell::UnsafeCell;
use core::ptr::NonNull;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering, fence};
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
    /// When it was last written; while it is free, the next free page.
    stamp: UnsafeCell<u64>,
    blocks: u32,
    /// What its owner counts in it (an event page's events).
    len: UnsafeCell<u32>,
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

    /// The pool it came from.
    fn pool(&self) -> Pool {
        let pool = self.header().pool;
        // SAFETY: the page holds a count on its pool, so it is live.
        unsafe {
            Arc::increment_strong_count(pool);
            Pool(Arc::from_raw(pool))
        }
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
        hash
    }

    /// The page for a write at `stamp`: this one if nothing else references
    /// it, else a copy from the pool. Its cached hash is gone.
    pub(crate) fn write(&mut self, stamp: Stamp) -> PageMut<'_> {
        if self.header().refs.load(Ordering::Acquire) != 1 {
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
            *self.header().stamp.get() = stamp.0;
        }
        self.header().hash.store(0, Ordering::Relaxed);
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

impl Drop for PageRef {
    fn drop(&mut self) {
        if self.header().refs.fetch_sub(1, Ordering::Release) == 1 {
            fence(Ordering::Acquire);
            let pool = self.header().pool;
            // SAFETY: the page's count on its pool keeps it live until the
            // page is back, then the count is released.
            unsafe {
                (*pool).give(self.0);
                drop(Arc::from_raw(pool));
            }
        }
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

/// The class of a page of `blocks`.
fn class_of(blocks: usize) -> usize {
    (0..CLASSES)
        .find(|&c| class_blocks(c) >= blocks)
        .expect("a page under the largest class")
}

/// The most free page bytes a pool keeps; past it, pages go back to the
/// allocator.
const RETAIN: usize = 64 << 20;

/// A world's pages: a free list per size class, each behind an OS mutex,
/// shared by the world's revisions.
#[derive(Clone)]
pub(crate) struct Pool(Arc<PoolInner>);

struct FreeList(*mut Header);

// SAFETY: the pages a free list chains are owned by no one but it.
unsafe impl Send for FreeList {}

pub(crate) struct PoolInner {
    /// Each class's free pages, chained through their stamp.
    free: [Mutex<FreeList>; CLASSES],
    retained: AtomicUsize,
    allocated: AtomicU64,
    pooled: AtomicU64,
}

impl Default for Pool {
    fn default() -> Pool {
        Pool(Arc::new(PoolInner {
            free: core::array::from_fn(|_| Mutex::new(FreeList(core::ptr::null_mut()))),
            retained: AtomicUsize::new(0),
            allocated: AtomicU64::new(0),
            pooled: AtomicU64::new(0),
        }))
    }
}

impl Pool {
    /// How many pages came from the allocator, and how many from the pool.
    pub(crate) fn counters(&self) -> (u64, u64) {
        (
            self.0.allocated.load(Ordering::Relaxed),
            self.0.pooled.load(Ordering::Relaxed),
        )
    }
}

impl PoolInner {
    fn take(&self, blocks: usize) -> NonNull<Header> {
        let class = class_of(blocks);
        let pooled = {
            let mut head = self.free[class].lock().unwrap_or_else(|e| e.into_inner());
            NonNull::new(head.0).inspect(|page| {
                // SAFETY: a free page's stamp holds the next free page.
                head.0 = unsafe { *page.as_ref().stamp.get() } as *mut Header;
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
                blocks,
                len: UnsafeCell::new(0),
            })
        };
        page
    }

    fn give(&self, page: NonNull<Header>) {
        // SAFETY: the last reference is gone; the page is ours.
        let blocks = unsafe { page.as_ref().blocks };
        let size = layout(blocks).size();
        if self.retained.fetch_add(size, Ordering::Relaxed) + size > RETAIN {
            self.retained.fetch_sub(size, Ordering::Relaxed);
            // SAFETY: allocated with this layout.
            unsafe { dealloc(page.as_ptr().cast(), layout(blocks)) };
            return;
        }
        let mut head = self.free[class_of(blocks as usize)]
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // SAFETY: as above.
        unsafe { *page.as_ref().stamp.get() = head.0 as u64 };
        head.0 = page.as_ptr();
    }
}

impl Drop for PoolInner {
    fn drop(&mut self) {
        for list in &mut self.free {
            let mut at = list.get_mut().unwrap_or_else(|e| e.into_inner()).0;
            while let Some(page) = NonNull::new(at) {
                // SAFETY: a free page, owned by the pool, chained by its stamp.
                unsafe {
                    at = *page.as_ref().stamp.get() as *mut Header;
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
