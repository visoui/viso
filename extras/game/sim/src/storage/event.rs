//! Event queues: the records of one event type in the order they were sent,
//! in pages a revision shares, each event stamped with when it was sent.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::Stamp;
use super::hash::{Hasher, page_hash};
use super::layout::Layout;
use super::page::Page;
use super::table::PAGE_BYTES;

#[derive(Clone)]
pub(crate) struct EventPage {
    pub(crate) stamps: Vec<Stamp>,
    pub(crate) records: Page,
}

/// One event type's queue. Stamps never decrease along it.
#[derive(Clone)]
pub(crate) struct EventQueue {
    size: u32,
    per_page: u32,
    pub(crate) pages: VecDeque<Arc<EventPage>>,
}

impl EventQueue {
    pub(crate) fn new(size: u32) -> EventQueue {
        EventQueue {
            size,
            per_page: (PAGE_BYTES / size.max(1)).clamp(16, 1024),
            pages: VecDeque::new(),
        }
    }

    /// Where the next event's record goes, stamped `stamp`.
    pub(crate) fn push(&mut self, stamp: Stamp) -> *mut u8 {
        if self
            .pages
            .back()
            .is_none_or(|p| p.stamps.len() as u32 == self.per_page)
        {
            self.pages.push_back(Arc::new(EventPage {
                stamps: Vec::with_capacity(self.per_page as usize),
                records: Page::new((self.per_page * self.size) as usize, stamp),
            }));
        }
        let page = Arc::make_mut(self.pages.back_mut().expect("a page"));
        debug_assert!(page.stamps.last().is_none_or(|&s| s <= stamp));
        let at = page.stamps.len() * self.size as usize;
        page.stamps.push(stamp);
        page.records.touch(stamp);
        // SAFETY: the page has room for `per_page` records.
        unsafe { page.records.ptr_mut().add(at) }
    }

    /// The events stamped after `after`, oldest first: each one's stamp and
    /// record.
    pub(crate) fn since(&self, after: Stamp) -> impl Iterator<Item = (Stamp, *const u8)> + '_ {
        let size = self.size as usize;
        self.pages
            .iter()
            .filter(move |p| p.stamps.last().is_some_and(|&s| s > after))
            .flat_map(move |p| {
                let from = p.stamps.partition_point(|&s| s <= after);
                let base = p.records.ptr();
                // SAFETY: record `i` of the page was written.
                (from..p.stamps.len()).map(move |i| (p.stamps[i], unsafe { base.add(i * size) }))
            })
    }

    /// Drops the pages every event of which is stamped before `before`.
    pub(crate) fn drop_before(&mut self, before: Stamp) {
        while self
            .pages
            .front()
            .is_some_and(|p| p.stamps.last().is_none_or(|&s| s < before))
        {
            self.pages.pop_front();
        }
    }

    /// Hashes every kept event, its stamp and record, into `h`.
    pub(crate) fn hash(&self, layout: &Layout, h: &mut Hasher, scratch: &mut Vec<u8>) {
        h.word(self.pages.len() as u64);
        for p in &self.pages {
            h.word(page_hash(&p.records, layout, p.stamps.len(), scratch));
            for s in &p.stamps {
                h.word(s.0);
            }
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.pages.iter().map(|p| p.stamps.len()).sum()
    }
}
