//! Event queues: the records of one event type in the order they were sent,
//! in pages a revision shares, each event stamped with when it was sent.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use super::Stamp;
use super::hash::{Hasher, records_hash};
use super::layout::Layout;
use super::page::{PageRef, Pool};
use super::table::PAGE_BYTES;

/// One event type's queue. A page holds `per_page` stamps, then as many
/// records; its length is the events in it. Stamps never decrease along the
/// queue.
pub(crate) struct EventQueue {
    size: u32,
    per_page: u32,
    pub(crate) pages: VecDeque<PageRef>,
}

/// The pages a queue has room for from the start: a queue usually holds one
/// or two, and a ring of revisions then never grows one.
const PAGES: usize = 4;

impl Clone for EventQueue {
    fn clone(&self) -> EventQueue {
        let mut pages = VecDeque::with_capacity(self.pages.len().max(PAGES));
        pages.extend(self.pages.iter().cloned());
        EventQueue {
            size: self.size,
            per_page: self.per_page,
            pages,
        }
    }

    fn clone_from(&mut self, other: &EventQueue) {
        self.size = other.size;
        self.per_page = other.per_page;
        self.pages.clone_from(&other.pages);
    }
}

impl EventQueue {
    pub(crate) fn new(size: u32) -> EventQueue {
        EventQueue {
            size,
            per_page: (PAGE_BYTES / size.max(1)).clamp(16, 1024),
            pages: VecDeque::with_capacity(PAGES),
        }
    }

    /// Where a page's records start: after its stamps, 16-aligned.
    fn records(&self) -> usize {
        (self.per_page as usize * 8).next_multiple_of(16)
    }

    fn stamps(page: &PageRef) -> &[Stamp] {
        // SAFETY: the first `len` stamps are written, aligned.
        unsafe { core::slice::from_raw_parts(page.ptr().cast::<Stamp>(), page.len() as usize) }
    }

    /// Where the next event's record goes, stamped `stamp`.
    pub(crate) fn push(&mut self, pool: &Pool, stamp: Stamp) -> *mut u8 {
        let (records, size, per_page) = (self.records(), self.size as usize, self.per_page);
        if self.pages.back().is_none_or(|p| p.len() == per_page) {
            let bytes = records + per_page as usize * size;
            self.pages.push_back(PageRef::new(pool, bytes, stamp));
        }
        let mut page = self.pages.back_mut().expect("a page").write(stamp);
        let n = page.len() as usize;
        // SAFETY: the page has room for `per_page` stamps and records.
        unsafe {
            let base = page.ptr_mut();
            debug_assert!(n == 0 || *base.cast::<Stamp>().add(n - 1) <= stamp);
            base.cast::<Stamp>().add(n).write(stamp);
            page.set_len(n as u32 + 1);
            base.add(records + n * size)
        }
    }

    /// The events stamped after `after`, oldest first: each one's stamp and
    /// record.
    pub(crate) fn since(&self, after: Stamp) -> impl Iterator<Item = (Stamp, *const u8)> + '_ {
        let (records, size) = (self.records(), self.size as usize);
        self.pages
            .iter()
            .filter(move |p| Self::stamps(p).last().is_some_and(|&s| s > after))
            .flat_map(move |p| {
                let stamps = Self::stamps(p);
                let from = stamps.partition_point(|&s| s <= after);
                // SAFETY: the records follow the stamps in the page.
                let base = unsafe { p.ptr().add(records) };
                // SAFETY: record `i` of the page was written.
                (from..stamps.len()).map(move |i| (stamps[i], unsafe { base.add(i * size) }))
            })
    }

    /// Rewrites each kept event's record `moves` says to by `apply`, each
    /// page's stamp kept; only the pages holding one are copied. How many
    /// it rewrote.
    pub(crate) fn rewrite(
        &mut self,
        moves: impl Fn(*const u8) -> bool,
        apply: impl Fn(*mut u8),
    ) -> usize {
        let (records, size) = (self.records(), self.size as usize);
        let mut rewritten = 0;
        for page in &mut self.pages {
            let n = page.len() as usize;
            // SAFETY: the records follow the stamps; the first `n` written.
            let base = unsafe { page.ptr().add(records) };
            let moving: Vec<usize> = (0..n)
                // SAFETY: record `i` of the page was written.
                .filter(|&i| moves(unsafe { base.add(i * size) }))
                .collect();
            if moving.is_empty() {
                continue;
            }
            let stamp = page.stamp();
            let mut page = page.write(stamp);
            // SAFETY: as above, and the page is ours to write.
            let base = unsafe { page.ptr_mut().add(records) };
            for &i in &moving {
                // SAFETY: as above.
                apply(unsafe { base.add(i * size) });
            }
            rewritten += moving.len();
        }
        rewritten
    }

    /// Drops the pages every event of which is stamped before `before`.
    pub(crate) fn drop_before(&mut self, before: Stamp) {
        while self
            .pages
            .front()
            .is_some_and(|p| Self::stamps(p).last().is_none_or(|&s| s < before))
        {
            self.pages.pop_front();
        }
    }

    /// Drops the events from the `len`th kept one on: what a faulted hook
    /// sent.
    pub(crate) fn truncate(&mut self, len: usize) {
        let mut total = self.len();
        while let Some(back) = self.pages.back_mut() {
            let n = back.len() as usize;
            if total - n >= len {
                total -= n;
                self.pages.pop_back();
                continue;
            }
            if total > len {
                let stamp = back.stamp();
                back.write(stamp).set_len((n - (total - len)) as u32);
            }
            break;
        }
    }

    /// Hashes every kept event's record into `h`, in order.
    pub(crate) fn hash(&self, layout: &Layout, h: &mut Hasher, scratch: &mut Vec<u8>) {
        h.word(self.pages.len() as u64);
        for p in &self.pages {
            let hash = p.cached_hash().unwrap_or_else(|| {
                let mut ph = Hasher::new(u64::from(p.len()));
                // SAFETY: the records follow the stamps in the page.
                let records = unsafe { p.ptr().add(self.records()) };
                // SAFETY: the page's first `len` records are written.
                ph.word(unsafe { records_hash(records, layout, p.len() as usize, scratch) });
                p.cache_hash(ph.finish())
            });
            h.word(hash);
        }
    }

    /// Hashes every kept event's stamp into `h`, in order.
    pub(crate) fn hash_stamps(&self, h: &mut Hasher) {
        h.word(self.pages.len() as u64);
        for p in &self.pages {
            for s in Self::stamps(p) {
                h.word(s.0);
            }
        }
    }

    /// Every kept event, oldest first: its stamp and record.
    pub(crate) fn all(&self) -> impl Iterator<Item = (Stamp, *const u8)> + '_ {
        let (records, size) = (self.records(), self.size as usize);
        self.pages.iter().flat_map(move |p| {
            let stamps = Self::stamps(p);
            // SAFETY: the records follow the stamps in the page.
            let base = unsafe { p.ptr().add(records) };
            // SAFETY: record `i` of the page was written.
            (0..stamps.len()).map(move |i| (stamps[i], unsafe { base.add(i * size) }))
        })
    }

    pub(crate) fn len(&self) -> usize {
        self.pages.iter().map(|p| p.len() as usize).sum()
    }
}
