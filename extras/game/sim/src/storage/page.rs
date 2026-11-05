//! Pages: the unit a revision shares, a write copies and a hash caches.

use alloc::vec;
use alloc::vec::Vec;
use core::mem::MaybeUninit;
use core::sync::atomic::{AtomicU64, Ordering};

use alloc::sync::Arc;

use super::Stamp;

/// Sixteen bytes at a 16-byte boundary, so every record of a page is aligned
/// for any field kind. Bytes beyond a page's rows and a record's padding may
/// be uninitialized.
#[derive(Clone, Copy)]
#[repr(C, align(16))]
pub(crate) struct Block(MaybeUninit<[u8; 16]>);

const BLOCK: usize = core::mem::size_of::<Block>();

/// One column of one page of a table, or one page of an event queue: its
/// records, when it was last written and the hash of its content once
/// computed.
pub(crate) struct Page {
    stamp: Stamp,
    /// The hash of its rows; 0 until computed after the last write.
    hash: AtomicU64,
    data: Vec<Block>,
}

impl Clone for Page {
    fn clone(&self) -> Page {
        Page {
            stamp: self.stamp,
            hash: AtomicU64::new(self.hash.load(Ordering::Relaxed)),
            data: self.data.clone(),
        }
    }
}

impl Page {
    /// A page of `bytes` uninitialized bytes, written at `stamp`.
    pub(crate) fn new(bytes: usize, stamp: Stamp) -> Page {
        Page {
            stamp,
            hash: AtomicU64::new(0),
            data: vec![Block(MaybeUninit::uninit()); bytes.div_ceil(BLOCK)],
        }
    }

    pub(crate) fn stamp(&self) -> Stamp {
        self.stamp
    }

    pub(crate) fn ptr(&self) -> *const u8 {
        self.data.as_ptr().cast()
    }

    /// Its start for a write; the caller has [`touch`](Self::touch)ed it.
    pub(crate) fn ptr_mut(&mut self) -> *mut u8 {
        self.data.as_mut_ptr().cast()
    }

    /// Grows it to at least `bytes`, keeping what it holds.
    pub(crate) fn grow(&mut self, bytes: usize) {
        let blocks = bytes.div_ceil(BLOCK);
        if blocks > self.data.len() {
            self.data.resize(blocks, Block(MaybeUninit::uninit()));
        }
    }

    /// Marks it written at `stamp`: its cached hash is gone.
    pub(crate) fn touch(&mut self, stamp: Stamp) {
        self.stamp = stamp;
        *self.hash.get_mut() = 0;
    }

    /// Its hash, if computed since its last write.
    pub(crate) fn cached_hash(&self) -> Option<u64> {
        match self.hash.load(Ordering::Relaxed) {
            0 => None,
            h => Some(h),
        }
    }

    /// Caches `hash` (never 0: a hash of 0 is stored as 1). Revisions sharing
    /// the page share the cache.
    pub(crate) fn cache_hash(&self, hash: u64) -> u64 {
        let hash = hash.max(1);
        self.hash.store(hash, Ordering::Relaxed);
        hash
    }
}

/// The page behind `page` for a write at `stamp`: its own if no other
/// revision shares it, else a copy.
pub(crate) fn write(page: &mut Arc<Page>, stamp: Stamp) -> &mut Page {
    let page = Arc::make_mut(page);
    page.touch(stamp);
    page
}
