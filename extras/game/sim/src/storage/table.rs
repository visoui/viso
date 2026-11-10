//! Archetype tables: the entities holding one set of components, a column
//! per component that has fields, in pages of `R` rows.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::cell::WriteCell;
use super::page::{PageMut, PageRef, PageVec, Pool};
use super::{ComponentId, Stamp};
use crate::EntityId;

/// About how many bytes one page of all a table's columns holds.
pub(crate) const PAGE_BYTES: u32 = 16 * 1024;
/// The rows a table's first page starts with; it doubles up to `R`.
pub(crate) const FIRST_ROWS: u32 = 8;
/// The fewest rows a page holds, for very wide rows.
const MIN_SHIFT: u32 = 4;

const ID: u32 = core::mem::size_of::<EntityId>() as u32;
const NO_COLUMN: u32 = u32::MAX;

/// What a table holds, shared by its revisions.
#[derive(Debug)]
pub(crate) struct TableMeta {
    /// Its components, sorted.
    pub(crate) components: Box<[ComponentId]>,
    /// Each component's column, or [`NO_COLUMN`] for a marker.
    column: Box<[u32]>,
    /// Each column's component and record size.
    pub(crate) columns: Box<[(ComponentId, u32)]>,
    /// `R = 1 << shift` rows per page.
    pub(crate) shift: u32,
    /// The region its rows are in.
    pub(crate) region: u32,
}

impl TableMeta {
    /// The table of `components` (sorted, distinct) in `region`, `size`
    /// giving each one's record size.
    pub(crate) fn new(
        components: Box<[ComponentId]>,
        region: u32,
        size: impl Fn(ComponentId) -> u32,
    ) -> TableMeta {
        let mut columns = Vec::new();
        let column = components
            .iter()
            .map(|&c| match size(c) {
                0 => NO_COLUMN,
                s => {
                    columns.push((c, s));
                    columns.len() as u32 - 1
                }
            })
            .collect();
        let row: u32 = ID + columns.iter().map(|&(_, s)| s).sum::<u32>();
        let shift = (PAGE_BYTES / row).max(1).ilog2().max(MIN_SHIFT);
        TableMeta {
            components,
            column,
            columns: columns.into(),
            shift,
            region,
        }
    }

    /// The column of `component`, if the table has it with fields.
    pub(crate) fn column(&self, component: ComponentId) -> Option<usize> {
        let at = self.components.binary_search(&component).ok()?;
        match self.column[at] {
            NO_COLUMN => None,
            c => Some(c as usize),
        }
    }

    pub(crate) fn has(&self, component: ComponentId) -> bool {
        self.components.binary_search(&component).is_ok()
    }

    /// The table of its components in `region`.
    pub(crate) fn in_region(&self, region: u32) -> TableMeta {
        TableMeta {
            components: self.components.clone(),
            column: self.column.clone(),
            columns: self.columns.clone(),
            shift: self.shift,
            region,
        }
    }
}

/// One column of a table: its pages and, if tracked, its row stamps.
pub(crate) struct Column {
    pub(crate) pages: PageVec,
    /// Whether its rows carry stamps: the stamp of each row's last change of
    /// value, in pages beside the records.
    pub(crate) tracked: bool,
    pub(crate) stamps: PageVec,
    /// The pages a query took for a write since the last settle, with what
    /// they were, so one whose rows all came out the same goes back.
    pending: Vec<Pending>,
}

/// A page a query took for a write: what it was before.
struct Pending {
    p: u32,
    /// The write's stamp.
    at: Stamp,
    /// The page itself, when the write copied it.
    page: Option<PageRef>,
    stamp: Stamp,
    hash: u64,
    /// The row stamps' page, likewise.
    rows: Option<PageRef>,
    rows_stamp: Stamp,
    rows_hash: u64,
}

impl Clone for Column {
    fn clone(&self) -> Column {
        Column {
            pages: self.pages.clone(),
            tracked: self.tracked,
            stamps: self.stamps.clone(),
            pending: Vec::new(),
        }
    }

    fn clone_from(&mut self, other: &Column) {
        self.pages.clone_from(&other.pages);
        self.tracked = other.tracked;
        self.stamps.clone_from(&other.stamps);
    }
}

impl Column {
    /// Page `p` and its row stamps for a query's write at `stamp`. For a
    /// tracked column, what the page was is kept until
    /// [`settle`](Self::settle), which puts it back if no row was stamped.
    /// An untracked page keeps the write's stamp: whether it changed is not
    /// known without comparing every row, and deciding by whether it was
    /// shared would make the stamp, which the hash covers, depend on what
    /// other revisions held.
    pub(crate) fn page_for_query(&mut self, p: usize, stamp: Stamp) -> (*mut u8, *mut u8) {
        let page = &self.pages[p];
        if self.tracked && page.stamp() != stamp {
            let rows = &self.stamps[p];
            self.pending.push(Pending {
                p: p as u32,
                at: stamp,
                page: page.is_shared().then(|| page.clone()),
                stamp: page.stamp(),
                hash: page.raw_hash(),
                rows: rows.is_shared().then(|| rows.clone()),
                rows_stamp: rows.stamp(),
                rows_hash: rows.raw_hash(),
            });
        }
        let values = self.pages.get_mut(p).write(stamp).ptr_mut();
        let rows = match self.tracked {
            true => self.stamps.get_mut(p).write(stamp).ptr_mut(),
            false => core::ptr::null_mut(),
        };
        (values, rows)
    }

    /// Settles the pages queries took since the last call, given each
    /// page's rows: a tracked page none of whose rows the write stamped gets
    /// back the page it was (when the write copied it) or its stamp and
    /// hash (when written in place). The row stamps alone decide, so the
    /// outcome is the same whether or not another revision shared the page.
    pub(crate) fn settle(&mut self, len: impl Fn(usize) -> usize) {
        // The buffer goes back after, keeping its room.
        let mut taken = core::mem::take(&mut self.pending);
        for pending in taken.drain(..).rev() {
            let p = pending.p as usize;
            let rows = len(p);
            // SAFETY: the page holds a stamp per written row.
            let stamps =
                unsafe { core::slice::from_raw_parts(self.stamps[p].ptr().cast::<Stamp>(), rows) };
            if stamps.contains(&pending.at) {
                continue;
            }
            match pending.page {
                Some(old) => *self.pages.get_mut(p) = old,
                // SAFETY: unique (not shared when taken), its rows unchanged.
                None => unsafe { self.pages.get_mut(p).unwrite(pending.stamp, pending.hash) },
            }
            match pending.rows {
                Some(old) => *self.stamps.get_mut(p) = old,
                // SAFETY: as above: no row was stamped.
                None => unsafe {
                    self.stamps
                        .get_mut(p)
                        .unwrite(pending.rows_stamp, pending.rows_hash)
                },
            }
        }
        self.pending = taken;
    }

    /// Whether queries took pages since the last settle.
    pub(crate) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Page `p` for a write at `stamp`.
    pub(crate) fn page_mut(&mut self, p: usize, stamp: Stamp) -> PageMut<'_> {
        self.pages.get_mut(p).write(stamp)
    }

    /// Page `p`'s row stamps for a write at `stamp`, if tracked.
    pub(crate) fn stamps_mut(&mut self, p: usize, stamp: Stamp) -> Option<PageMut<'_>> {
        match self.tracked {
            true => Some(self.stamps.get_mut(p).write(stamp)),
            false => None,
        }
    }

    /// Records that row `at` of page `p` changed at `stamp`.
    pub(crate) fn mark(&mut self, p: usize, at: usize, stamp: Stamp) {
        let mut page = self.stamps.get_mut(p).write(stamp);
        // SAFETY: room for `R` stamps.
        unsafe { page.ptr_mut().cast::<Stamp>().add(at).write(stamp) };
    }
}

/// A table's rows: its entities and columns, page by page. Rows `0..len`
/// are written; page `p` holds rows `p·R..(p+1)·R`. Each column is a cell:
/// the systems of a batch share the table, each writing the columns its
/// access grants.
pub(crate) struct Table {
    pub(crate) meta: Arc<TableMeta>,
    /// Unique to the table among every store's, kept by its clones: a cache
    /// of table indices holds while the index's table has the same.
    pub(crate) uid: u64,
    /// When rows last arrived whose stamps are older (spliced in from an
    /// image): a filter by change looks at every row of a table its run
    /// before saw without them.
    pub(crate) arrived: Stamp,
    len: u32,
    /// The rows the first page has room for.
    first: u32,
    entities: PageVec,
    columns: Vec<WriteCell<Column>>,
    /// Whether a query took a page of a column for a write since the last
    /// settle, so a settle visits only such tables.
    pending: core::sync::atomic::AtomicBool,
}

const STAMP: u32 = core::mem::size_of::<Stamp>() as u32;

/// A table identity no table had.
fn next_uid() -> u64 {
    static NEXT: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed)
}

impl Clone for Table {
    fn clone(&self) -> Table {
        Table {
            meta: self.meta.clone(),
            uid: self.uid,
            arrived: self.arrived,
            len: self.len,
            first: self.first,
            entities: self.entities.clone(),
            columns: self.columns.clone(),
            pending: core::sync::atomic::AtomicBool::new(false),
        }
    }

    /// Reuses `self`'s page tables, so a revision ring allocates nothing.
    fn clone_from(&mut self, other: &Table) {
        if !Arc::ptr_eq(&self.meta, &other.meta) {
            self.meta = other.meta.clone();
        }
        self.uid = other.uid;
        self.arrived = other.arrived;
        self.len = other.len;
        self.first = other.first;
        self.entities.clone_from(&other.entities);
        self.columns.clone_from(&other.columns);
    }
}

impl Table {
    /// Takes `other`'s rows and only the columns `keep` names, the others
    /// left without pages: a revision of those columns alone.
    pub(crate) fn clone_columns_from(&mut self, other: &Table, keep: &[ComponentId]) {
        if !Arc::ptr_eq(&self.meta, &other.meta) {
            self.meta = other.meta.clone();
        }
        self.uid = other.uid;
        self.arrived = other.arrived;
        self.len = other.len;
        self.first = other.first;
        self.entities.clone_from(&other.entities);
        self.columns.truncate(other.columns.len());
        for (i, cell) in other.columns.iter().enumerate() {
            let from = cell.get();
            let kept = keep.contains(&other.meta.columns[i].0);
            match self.columns.get_mut(i) {
                Some(to) if kept => to.get_mut().clone_from(from),
                Some(to) => {
                    let to = to.get_mut();
                    to.pages = PageVec::new();
                    to.stamps = PageVec::new();
                    to.tracked = from.tracked;
                }
                None => {
                    let column = Column {
                        pages: if kept {
                            from.pages.clone()
                        } else {
                            PageVec::new()
                        },
                        tracked: from.tracked,
                        stamps: if kept {
                            from.stamps.clone()
                        } else {
                            PageVec::new()
                        },
                        pending: Vec::new(),
                    };
                    self.columns.push(WriteCell::new(column));
                }
            }
        }
    }

    /// An empty table; `tracked` says which components carry row stamps.
    pub(crate) fn new(meta: Arc<TableMeta>, tracked: impl Fn(ComponentId) -> bool) -> Table {
        Table {
            columns: meta
                .columns
                .iter()
                .map(|&(c, _)| {
                    WriteCell::new(Column {
                        pages: PageVec::new(),
                        tracked: tracked(c),
                        stamps: PageVec::new(),
                        pending: Vec::new(),
                    })
                })
                .collect(),
            meta,
            uid: next_uid(),
            arrived: Stamp(0),
            len: 0,
            first: 0,
            entities: PageVec::new(),
            pending: core::sync::atomic::AtomicBool::new(false),
        }
    }

    pub(crate) fn col(&self, column: usize) -> &Column {
        self.columns[column].get()
    }

    pub(crate) fn col_mut(&mut self, column: usize) -> &mut Column {
        self.columns[column].get_mut()
    }

    /// Whether its column `column` holds the very pages and row stamps the
    /// same column of `other`, a revision of the table, holds.
    pub(crate) fn same_column(&self, column: usize, other: &Table) -> bool {
        let (a, b) = (self.col(column), other.col(column));
        a.pages.same(&b.pages) && a.tracked == b.tracked && a.stamps.same(&b.stamps)
    }

    /// Takes the column `column` of `other`, a revision of the table: its
    /// pages and row stamps, shared.
    pub(crate) fn adopt_column(&mut self, column: usize, other: &Table) {
        self.col_mut(column).clone_from(other.col(column));
    }

    /// Lets go of its pages, keeping its buffers: a spare's, which a copy
    /// fills again, holds no page a revision could otherwise write in place.
    pub(crate) fn drop_pages(&mut self) {
        self.entities = PageVec::new();
        for cell in &mut self.columns {
            let column = cell.get_mut();
            column.pages = PageVec::new();
            column.stamps = PageVec::new();
            column.pending.clear();
        }
    }

    /// Settles every column's pages queries took for a write.
    ///
    /// # Safety
    ///
    /// No query of this table runs.
    pub(crate) unsafe fn settle(&self) {
        if !self
            .pending
            .swap(false, core::sync::atomic::Ordering::Relaxed)
        {
            return;
        }
        for cell in &self.columns {
            if !cell.get().has_pending() {
                continue;
            }
            // SAFETY: the caller's: no one else holds the column.
            unsafe { cell.write() }.settle(|p| self.page_len(p));
        }
    }

    /// `column`'s cell, for a write through a shared store.
    pub(crate) fn cell_mut(&mut self, column: usize) -> &mut Column {
        self.columns[column].get_mut()
    }

    /// `column`'s cell, for a query's writes, which the next settle visits.
    pub(crate) fn cell_for_query(&self, column: usize) -> &WriteCell<Column> {
        self.pending
            .store(true, core::sync::atomic::Ordering::Relaxed);
        &self.columns[column]
    }

    pub(crate) fn is_tracked(&self, column: usize) -> bool {
        self.col(column).tracked
    }

    /// Gives `column` row stamps, each row's the stamp of its page: what is
    /// known of when it last changed.
    pub(crate) fn track(&mut self, pool: &Pool, column: usize) {
        if self.is_tracked(column) {
            return;
        }
        let size = self.meta.columns[column].1 as usize;
        let col = self.columns[column].get_mut();
        col.tracked = true;
        let mut stamps = PageVec::new();
        for page in &col.pages {
            let at = page.stamp();
            let rows = page.bytes() / size;
            let mut s = PageRef::new(pool, rows * STAMP as usize, at);
            let ptr = s.write(at).ptr_mut().cast::<Stamp>();
            for r in 0..rows {
                // SAFETY: the page has room for `rows` stamps.
                unsafe { ptr.add(r).write(at) };
            }
            stamps.push(pool, s);
        }
        col.stamps = stamps;
    }

    /// The row stamps of page `p` of a tracked `column`.
    pub(crate) fn row_stamps(&self, column: usize, p: usize) -> Option<&[Stamp]> {
        let col = self.col(column);
        let page = col.stamps.as_slice().get(p).filter(|_| col.tracked)?;
        // SAFETY: the page's first `page_len` stamps are written.
        Some(unsafe { core::slice::from_raw_parts(page.ptr().cast(), self.page_len(p)) })
    }

    /// Records that `row` of a tracked `column` changed at `stamp`.
    pub(crate) fn mark(&mut self, column: usize, row: u32, stamp: Stamp) {
        let (p, at) = self.split(row);
        self.col_mut(column).mark(p, at, stamp);
    }

    pub(crate) fn len(&self) -> u32 {
        self.len
    }

    pub(crate) fn rows_per_page(&self) -> u32 {
        1 << self.meta.shift
    }

    pub(crate) fn pages(&self) -> usize {
        self.entities.len()
    }

    /// The rows of page `p`.
    pub(crate) fn page_len(&self, p: usize) -> usize {
        let r = self.rows_per_page() as usize;
        (self.len as usize).saturating_sub(p * r).min(r)
    }

    /// The page and the row in it of `row`.
    pub(crate) fn split(&self, row: u32) -> (usize, usize) {
        (
            (row >> self.meta.shift) as usize,
            (row & (self.rows_per_page() - 1)) as usize,
        )
    }

    /// The entities of page `p`, in row order.
    pub(crate) fn entities(&self, p: usize) -> &[EntityId] {
        let page = &self.entities[p];
        // SAFETY: the page's first `page_len` rows are written ids, and a
        // page is aligned for `EntityId`.
        unsafe { core::slice::from_raw_parts(page.ptr().cast(), self.page_len(p)) }
    }

    pub(crate) fn entity(&self, row: u32) -> EntityId {
        let (p, at) = self.split(row);
        self.entities(p)[at]
    }

    pub(crate) fn entity_page(&self, p: usize) -> &PageRef {
        &self.entities[p]
    }

    /// The least and greatest x, y, z over page `p` of the `Vec3` at
    /// `offset` in `column`'s records, cached on the page until it is
    /// written, so revisions sharing it share them. `None` for no rows.
    ///
    /// # Safety
    ///
    /// `column`'s records hold three `F32` at `offset`.
    pub(crate) unsafe fn page_bounds(
        &self,
        column: usize,
        offset: u32,
        p: usize,
    ) -> Option<[f32; 6]> {
        let size = self.meta.columns[column].1 as usize;
        debug_assert!(offset as usize + 12 <= size);
        // SAFETY: the page's first `page_len` records are written, each with
        // three `F32` at `offset` (the caller's).
        unsafe {
            self.column_page(column, p)
                .bounds(offset, size, self.page_len(p) as u32)
        }
    }

    pub(crate) fn column_page(&self, column: usize, p: usize) -> &PageRef {
        &self.col(column).pages[p]
    }

    /// Page `p` of `column` for a write at `stamp`.
    pub(crate) fn column_page_mut(&mut self, column: usize, p: usize, stamp: Stamp) -> PageMut<'_> {
        self.col_mut(column).page_mut(p, stamp)
    }

    /// For a write of page `p` of `column` at `stamp`: the page's entities,
    /// the column's page, and its row stamps if tracked.
    pub(crate) fn page_parts(
        &mut self,
        column: usize,
        p: usize,
        stamp: Stamp,
    ) -> (&[EntityId], PageMut<'_>, Option<PageMut<'_>>) {
        let len = self.page_len(p);
        // SAFETY: as in `entities`.
        let ids = unsafe { core::slice::from_raw_parts(self.entities[p].ptr().cast(), len) };
        let col = self.columns[column].get_mut();
        let stamps = match col.tracked {
            true => Some(col.stamps.get_mut(p).write(stamp)),
            false => None,
        };
        (ids, col.pages.get_mut(p).write(stamp), stamps)
    }

    /// Sets the stamp of page `p` of the entities (`None`) or of `column`,
    /// as a restore found it.
    pub(crate) fn set_page_stamp(&mut self, column: Option<usize>, p: usize, stamp: Stamp) {
        match column {
            None => self.entities.get_mut(p).write(stamp),
            Some(c) => self.col_mut(c).page_mut(p, stamp),
        };
    }

    /// The entities' page table.
    pub(crate) fn entity_pages(&self) -> &PageVec {
        &self.entities
    }

    /// `column`'s page table, and its row stamps' if tracked.
    pub(crate) fn column_pages(&self, column: usize) -> (&PageVec, Option<&PageVec>) {
        let col = self.col(column);
        (&col.pages, col.tracked.then_some(&col.stamps))
    }

    /// Every page of the table: its entities and columns, for comparing
    /// revisions.
    /// The bytes of its pages that `newer` (the same table of a later
    /// revision) does not share.
    pub(crate) fn unshared_bytes(&self, newer: Option<&Table>) -> usize {
        let Some(newer) = newer else {
            return self.entities.bytes()
                + self
                    .columns
                    .iter()
                    .map(|c| c.get().pages.bytes() + c.get().stamps.bytes())
                    .sum::<usize>();
        };
        let mut bytes = self.entities.unshared_bytes(&newer.entities);
        for (c, column) in self.columns.iter().enumerate() {
            let column = column.get();
            match newer.columns.get(c) {
                Some(theirs) => {
                    let theirs = theirs.get();
                    bytes += column.pages.unshared_bytes(&theirs.pages)
                        + column.stamps.unshared_bytes(&theirs.stamps);
                }
                None => bytes += column.pages.bytes() + column.stamps.bytes(),
            }
        }
        bytes
    }

    pub(crate) fn all_pages(&self) -> impl Iterator<Item = &PageRef> {
        self.entities.iter().chain(
            self.columns
                .iter()
                .flat_map(|c| c.get().pages.iter().chain(&c.get().stamps)),
        )
    }

    /// Where `row` of `column` is.
    pub(crate) fn row_ptr(&self, column: usize, row: u32) -> *const u8 {
        let (p, at) = self.split(row);
        let size = self.meta.columns[column].1 as usize;
        // SAFETY: `at < R` rows of `size` bytes fit the page.
        unsafe { self.col(column).pages[p].ptr().add(at * size) }
    }

    /// Where `row` of `column` is, for a write at `stamp`.
    pub(crate) fn row_ptr_mut(&mut self, column: usize, row: u32, stamp: Stamp) -> *mut u8 {
        let (p, at) = self.split(row);
        let size = self.meta.columns[column].1 as usize;
        let mut page = self.col_mut(column).page_mut(p, stamp);
        // SAFETY: `at < R` rows of `size` bytes fit the page.
        unsafe { page.ptr_mut().add(at * size) }
    }

    /// Makes room for row `len`: a new page, or the first one grown.
    fn room(&mut self, pool: &Pool, stamp: Stamp) {
        let r = self.rows_per_page();
        let (p, at) = self.split(self.len);
        if p == self.entities.len() {
            let rows = if p == 0 { FIRST_ROWS.min(r) } else { r };
            if p == 0 {
                self.first = rows;
            }
            self.entities
                .push(pool, PageRef::new(pool, (rows * ID) as usize, stamp));
            for (c, &(_, size)) in self.columns.iter_mut().zip(&self.meta.columns) {
                let c = c.get_mut();
                c.pages
                    .push(pool, PageRef::new(pool, (rows * size) as usize, stamp));
                if c.tracked {
                    c.stamps
                        .push(pool, PageRef::new(pool, (rows * STAMP) as usize, stamp));
                }
            }
        } else if p == 0 && at as u32 == self.first {
            self.first = (self.first * 2).min(r);
            let rows = self.first;
            self.entities
                .get_mut(0)
                .write(stamp)
                .grow((rows * ID) as usize);
            for (c, &(_, size)) in self.columns.iter_mut().zip(&self.meta.columns) {
                let c = c.get_mut();
                c.pages.get_mut(0).write(stamp).grow((rows * size) as usize);
                if c.tracked {
                    c.stamps
                        .get_mut(0)
                        .write(stamp)
                        .grow((rows * STAMP) as usize);
                }
            }
        }
    }

    /// Adds a row for `id` and returns it. The caller writes every column of
    /// it before anything reads the table.
    pub(crate) fn push(&mut self, pool: &Pool, id: EntityId, stamp: Stamp) -> u32 {
        let row = self.len;
        self.room(pool, stamp);
        let (p, at) = self.split(row);
        let mut page = self.entities.get_mut(p).write(stamp);
        // SAFETY: row `at` of the page has room for an id, aligned.
        unsafe { page.ptr_mut().cast::<EntityId>().add(at).write(id) };
        self.len += 1;
        // A new row is a change of every tracked column.
        for c in &mut self.columns {
            let c = c.get_mut();
            if c.tracked {
                c.mark(p, at, stamp);
            }
        }
        row
    }

    /// Adds a row for each of `ids`, in order, and returns the first. The
    /// caller writes every column of them before anything reads the table.
    pub(crate) fn push_rows(&mut self, pool: &Pool, ids: &[EntityId], stamp: Stamp) -> u32 {
        let first = self.len;
        let mut done = 0;
        while done < ids.len() {
            self.room(pool, stamp);
            let (p, at) = self.split(self.len);
            let cap = if p == 0 {
                self.first
            } else {
                self.rows_per_page()
            } as usize;
            let n = (cap - at).min(ids.len() - done);
            let mut page = self.entities.get_mut(p).write(stamp);
            // SAFETY: rows `at..at + n` of the page have room for ids,
            // aligned.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    ids[done..].as_ptr(),
                    page.ptr_mut().cast::<EntityId>().add(at),
                    n,
                )
            };
            // New rows are a change of every tracked column.
            for c in &mut self.columns {
                if let Some(mut page) = c.get_mut().stamps_mut(p, stamp) {
                    let ptr = page.ptr_mut().cast::<Stamp>();
                    for k in at..at + n {
                        // SAFETY: room for the page's rows' stamps.
                        unsafe { ptr.add(k).write(stamp) };
                    }
                }
            }
            self.len += n as u32;
            done += n;
        }
        first
    }

    /// Removes `row`, moving the last row into it, and returns the entity
    /// that moved, if one did.
    pub(crate) fn swap_remove(&mut self, row: u32, stamp: Stamp) -> Option<EntityId> {
        let last = self.len - 1;
        let (lp, lat) = self.split(last);
        let moved = (row != last).then(|| {
            let (p, at) = self.split(row);
            for (c, &(_, size)) in self.columns.iter_mut().zip(&self.meta.columns) {
                let c = c.get_mut();
                move_row(
                    c.pages.as_mut_slice(),
                    (lp, lat),
                    (p, at),
                    size as usize,
                    stamp,
                );
                if c.tracked {
                    move_row(
                        c.stamps.as_mut_slice(),
                        (lp, lat),
                        (p, at),
                        STAMP as usize,
                        stamp,
                    );
                }
            }
            move_row(
                self.entities.as_mut_slice(),
                (lp, lat),
                (p, at),
                ID as usize,
                stamp,
            );
            self.entity(row)
        });
        self.len = last;
        // A page whose last row leaves goes, the first one too: an empty
        // table holds no page.
        if lat == 0 {
            self.entities.pop();
            for c in &mut self.columns {
                let c = c.get_mut();
                c.pages.pop();
                c.stamps.pop();
            }
        } else {
            self.entities.get_mut(lp).write(stamp);
            for c in &mut self.columns {
                let c = c.get_mut();
                c.pages.get_mut(lp).write(stamp);
                if lp < c.stamps.len() {
                    c.stamps.get_mut(lp).write(stamp);
                }
            }
        }
        moved
    }

    /// Copies row `from` of `self` into the new row `to` of `into`, for every
    /// column the two share.
    pub(crate) fn copy_shared(&self, from: u32, into: &mut Table, to: u32, stamp: Stamp) {
        for (column, &(component, size)) in self.meta.columns.iter().enumerate() {
            if let Some(target) = into.meta.column(component) {
                let src = self.row_ptr(column, from);
                let dst = into.row_ptr_mut(target, to, stamp);
                // SAFETY: both are records of `size` bytes in distinct pages.
                unsafe { core::ptr::copy_nonoverlapping(src, dst, size as usize) };
                // Moving tables changes no value: the row keeps its stamp.
                if into.is_tracked(target) && self.is_tracked(column) {
                    let (p, at) = self.split(from);
                    let kept = self.row_stamps(column, p).expect("tracked")[at];
                    into.mark(target, to, kept);
                }
            }
        }
    }
}

impl Table {
    /// Takes the rows of `from`, a table of the same components in another
    /// store of the pool, into this empty one, each entity and each id
    /// field of the columns `fields` names (by column, the fields' offsets)
    /// as `map` gives it. The pages of the other columns, and every row
    /// stamp, are shared as they are; the entity pages and those holding ids
    /// are written anew at `stamp`. False, taking nothing, if a column is
    /// tracked in one table and not the other.
    pub(crate) fn adopt(
        &mut self,
        pool: &Pool,
        from: &Table,
        stamp: Stamp,
        fields: &[Vec<u32>],
        map: &dyn Fn(EntityId) -> EntityId,
    ) -> bool {
        debug_assert!(self.len == 0 && self.meta.components == from.meta.components);
        if (0..self.columns.len()).any(|c| self.col(c).tracked != from.col(c).tracked) {
            return false;
        }
        let mut entities = PageVec::new();
        for p in 0..from.pages() {
            let src = from.entity_page(p);
            let mut page = PageRef::new(pool, src.bytes(), stamp);
            let ptr = page.write(stamp).ptr_mut().cast::<EntityId>();
            for (k, &id) in from.entities(p).iter().enumerate() {
                // SAFETY: the page has room for as many ids as `src`.
                unsafe { ptr.add(k).write(map(id)) };
            }
            entities.push(pool, page);
        }
        self.entities = entities;
        for (c, cell) in self.columns.iter_mut().enumerate() {
            let src = from.columns[c].get();
            let column = cell.get_mut();
            column.stamps = src.stamps.clone();
            if fields[c].is_empty() {
                column.pages = src.pages.clone();
                continue;
            }
            let size = self.meta.columns[c].1 as usize;
            let mut pages = PageVec::new();
            for (p, s) in src.pages.iter().enumerate() {
                let mut page = PageRef::new(pool, s.bytes(), stamp);
                let dst = page.write(stamp).ptr_mut();
                // SAFETY: the copy is as large as `s`; an untyped copy.
                unsafe { core::ptr::copy_nonoverlapping(s.ptr(), dst, s.bytes()) };
                for k in 0..from.page_len(p) {
                    // SAFETY: row `k` of the page is a record of the column's
                    // layout, its id fields at `fields[c]`.
                    unsafe { remap_ids(dst.add(k * size), &fields[c], map) };
                }
                pages.push(pool, page);
            }
            column.pages = pages;
        }
        self.len = from.len;
        self.first = from.first;
        true
    }

    /// Appends the rows of `from`, a table of the same components, as
    /// `ids` (one a row, in order) at `stamp`, each id field of the columns
    /// `fields` names as `map` gives it: copied row by row, each row's
    /// change stamps as `from` holds them, as [`adopt`](Self::adopt) shares
    /// them; a column `from` does not track takes `stamp`.
    pub(crate) fn append(
        &mut self,
        pool: &Pool,
        from: &Table,
        ids: &[EntityId],
        stamp: Stamp,
        fields: &[Vec<u32>],
        map: &dyn Fn(EntityId) -> EntityId,
    ) {
        let first = self.push_rows(pool, ids, stamp);
        let meta = self.meta.clone();
        for (c, &(_, size)) in meta.columns.iter().enumerate() {
            for k in 0..from.len {
                let src = from.row_ptr(c, k);
                let dst = self.row_ptr_mut(c, first + k, stamp);
                // SAFETY: records of `size` bytes in distinct pages; the
                // id fields at `fields[c]`.
                unsafe {
                    core::ptr::copy_nonoverlapping(src, dst, size as usize);
                    remap_ids(dst, &fields[c], map);
                }
            }
            if !(self.col(c).tracked && from.col(c).tracked) {
                continue;
            }
            let mut row = first;
            for p in 0..from.pages() {
                let stamps = from.row_stamps(c, p).expect("a tracked column");
                let mut k = 0;
                while k < stamps.len() {
                    // The run of rows into one page here.
                    let (q, r) = self.split(row);
                    let n = (self.rows_per_page() as usize - r).min(stamps.len() - k);
                    let mut page = self.col_mut(c).stamps_mut(q, stamp).expect("tracked");
                    // SAFETY: room for a page's rows' stamps, `r + n` of them.
                    unsafe {
                        let dst = page.ptr_mut().cast::<Stamp>().add(r);
                        core::ptr::copy_nonoverlapping(stamps[k..].as_ptr(), dst, n);
                    }
                    k += n;
                    row += n as u32;
                }
            }
        }
    }
}

/// Rewrites each `EntityId` at `offsets` in the record at `record` as `map`
/// gives it.
///
/// # Safety
///
/// `record` is a writable record holding an id at each offset.
unsafe fn remap_ids(record: *mut u8, offsets: &[u32], map: &dyn Fn(EntityId) -> EntityId) {
    for &o in offsets {
        // SAFETY: an id field of the record, maybe unaligned.
        unsafe {
            let at = record.add(o as usize).cast::<EntityId>();
            at.write_unaligned(map(at.read_unaligned()));
        }
    }
}

/// Moves the record at `from` (page, row) of a column of `size`-byte
/// records into `to`.
fn move_row(
    pages: &mut [PageRef],
    from: (usize, usize),
    to: (usize, usize),
    size: usize,
    stamp: Stamp,
) {
    if from.0 == to.0 {
        let base = pages[to.0].write(stamp).ptr_mut();
        // SAFETY: two distinct rows of the page.
        unsafe {
            core::ptr::copy_nonoverlapping(base.add(from.1 * size), base.add(to.1 * size), size)
        };
    } else {
        let src = pages[from.0].ptr();
        let dst = pages[to.0].write(stamp).ptr_mut();
        // SAFETY: rows of two distinct pages; `src`'s page is not written,
        // so its allocation stays.
        unsafe {
            core::ptr::copy_nonoverlapping(src.add(from.1 * size), dst.add(to.1 * size), size)
        };
    }
}
