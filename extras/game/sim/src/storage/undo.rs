//! Transactions: what a `.vs` hook writes, undone if it faults.
//!
//! Every row write appends the old record to a log first, with the row's
//! stamp and its page's, so undo is O(writes): replaying the log backwards
//! restores each row's earliest value, stamps included, without marking
//! which rows were seen. An `update` writes its results into fresh pages
//! and swaps them in once every row is done, logging the pages it replaced;
//! a fault before the swap drops the fresh pages. Events sent and resources
//! written are logged by the queue's length and the resource's old value.

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::layout::{FieldKind, FieldType, Layout, same_fields, valid_record};
use super::page::PageRef;
use super::store::ResourceSlot;
use super::table::{Column, Table};
use super::{Component, ComponentId, EventId, Resource, ResourceId, Stamp, Store};
use crate::EntityId;

enum Undo {
    /// Row `row` of `column` of `table` held the `size` bytes at `at` of the
    /// log, its row stamp `row_stamp` if tracked, its page stamp `page`.
    Row {
        table: u32,
        column: u32,
        row: u32,
        at: u32,
        size: u32,
        row_stamp: Option<Stamp>,
        page: Stamp,
    },
    /// Page `p` of `column` of `table` was these pages before an update.
    Page {
        table: u32,
        column: u32,
        p: u32,
        records: PageRef,
        stamps: Option<PageRef>,
    },
    /// The queue of `event` held `len` events.
    Events { event: u32, len: u32 },
    /// The resource was this.
    Resource { id: u32, old: Option<ResourceSlot> },
}

/// An update's fresh page: its table, column and page, its records and
/// row stamps if tracked, and whether its records changed.
struct Fresh {
    table: u32,
    column: u32,
    p: u32,
    records: PageRef,
    stamps: Option<PageRef>,
    changed: bool,
}

/// The most components an update reads, and writes.
pub(crate) const MAX_COLUMNS: usize = 8;

/// A page an update runs: which of its tables, the table, the page and its
/// rows, the records of each component read, and the fresh page of each
/// written.
pub(crate) struct UpdatePage {
    /// The table's index among the update's.
    pub of: usize,
    pub table: *const Table,
    pub p: usize,
    pub rows: usize,
    pub ins: [*const u8; MAX_COLUMNS],
    pub outs: [*mut u8; MAX_COLUMNS],
    /// Its first fresh page.
    at: usize,
    /// The column of each component read.
    columns: [usize; MAX_COLUMNS],
}

// SAFETY: the pointers are into the store's tables and pages and the
// update's fresh pages, all alive and unchanged for the update; a run
// writes only the fresh pages of the pages it was given, each given once.
unsafe impl Send for UpdatePage {}
// SAFETY: as above; shared, a page is only read.
unsafe impl Sync for UpdatePage {}

/// A hook's log, kept between hooks for its buffers.
#[derive(Default)]
pub struct UndoLog {
    entries: Vec<Undo>,
    bytes: Vec<u8>,
    /// The event types whose length is logged.
    events: Vec<u32>,
    /// The resources whose value is logged.
    resources: Vec<u32>,
    /// An update's pages, written before any is swapped in.
    fresh: Vec<Fresh>,
    /// The pages an update runs.
    pages: Vec<UpdatePage>,
}

impl UndoLog {
    pub fn new() -> UndoLog {
        UndoLog::default()
    }

    /// The writes logged.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.bytes.clear();
        self.events.clear();
        self.resources.clear();
        self.fresh.clear();
        self.pages.clear();
    }
}

/// A hook's writes to a store, undone by [`abort`](Txn::abort).
pub struct Txn<'a> {
    store: &'a mut Store,
    log: &'a mut UndoLog,
    stamp: Stamp,
}

impl Store {
    /// A transaction over this store, its writes at `stamp`.
    pub fn transaction<'a>(&'a mut self, log: &'a mut UndoLog, stamp: Stamp) -> Txn<'a> {
        log.clear();
        Txn {
            store: self,
            log,
            stamp,
        }
    }

    /// A transaction continuing the one `log` holds: its writes join the
    /// ones logged, and an abort undoes them all. A hook calls each native
    /// through one; dropping it keeps the log for the next.
    pub fn resume<'a>(&'a mut self, log: &'a mut UndoLog, stamp: Stamp) -> Txn<'a> {
        Txn {
            store: self,
            log,
            stamp,
        }
    }
}

impl<'a> Txn<'a> {
    /// Column `column` of `table` for a write: the table's region becomes
    /// the store's own.
    fn column(&mut self, table: u32, column: usize) -> &mut Column {
        self.store.tables[table as usize].cell_mut(column)
    }

    /// Where `id`'s record of `c` is: its table, column and row.
    fn locate(&self, id: EntityId, c: ComponentId) -> Option<(u32, usize, u32)> {
        let (t, row) = self.store.directory.get(id)?;
        let column = self.store.tables[t as usize].meta.column(c)?;
        Some((t, column, row))
    }

    /// Row `row` of `column` for a write, its old record logged.
    fn row_for_write(&mut self, t: u32, column: usize, row: u32) -> *mut u8 {
        let store = &*self.store;
        let table = &store.tables[t as usize];
        let (p, r) = table.split(row);
        let size = table.meta.columns[column].1 as usize;
        let at = self.log.bytes.len();
        // SAFETY: the row is a written record of `size` bytes.
        let old = unsafe { core::slice::from_raw_parts(table.row_ptr(column, row), size) };
        self.log.bytes.extend_from_slice(old);
        self.log.entries.push(Undo::Row {
            table: t,
            column: column as u32,
            row,
            at: at as u32,
            size: size as u32,
            row_stamp: table.row_stamps(column, p).map(|s| s[r]),
            page: table.column_page(column, p).stamp(),
        });
        let stamp = self.stamp;
        let mut page = self.column(t, column).page_mut(p, stamp);
        // SAFETY: row `r` of the page.
        unsafe { page.ptr_mut().add(r * size) }
    }

    /// Stamps row `row` of a tracked `column` if its record now differs
    /// from `old`.
    fn settle(&mut self, t: u32, column: usize, row: u32, layout: &Layout, old: *const u8) {
        let store = &*self.store;
        let table = &store.tables[t as usize];
        if !table.is_tracked(column) {
            return;
        }
        // SAFETY: both are records of the layout.
        if unsafe { same_fields(layout, old, table.row_ptr(column, row)) } {
            return;
        }
        let (p, r) = table.split(row);
        let stamp = self.stamp;
        self.column(t, column).mark(p, r, stamp);
    }

    /// Sets `id`'s `c` to the record `bytes`; false if `id` lacks it or the
    /// bytes are no record of it.
    pub fn set_record(&mut self, id: EntityId, c: ComponentId, bytes: &[u8]) -> bool {
        // SAFETY: no write of a transaction replaces or changes the
        // store's registry, which the store holds for the whole call: a
        // count taken would be one more write to a count every fork of the
        // store shares, at every row.
        let layout = unsafe { &*Arc::as_ptr(&self.store.registry) }.layout(c);
        if !valid_record(layout, bytes) {
            return false;
        }
        let Some((t, column, row)) = self.locate(id, c) else {
            return false;
        };
        // An unchanged record is no write: its page is not copied or stamped.
        // SAFETY: both are records of the layout.
        if unsafe {
            same_fields(
                layout,
                bytes.as_ptr(),
                self.store.tables[t as usize].row_ptr(column, row),
            )
        } {
            return true;
        }
        let dst = self.row_for_write(t, column, row);
        let old = self.log.bytes.len() - bytes.len();
        // SAFETY: a record of `c`.
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len()) };
        let old = self.log.bytes[old..].as_ptr();
        self.settle(t, column, row, layout, old);
        true
    }

    /// Writes `id`'s `T`, component `c`, through `f`; `None` if `id` lacks
    /// it.
    pub fn write<T: Component, R>(
        &mut self,
        id: EntityId,
        c: ComponentId,
        f: impl FnOnce(&mut T) -> R,
    ) -> Option<R> {
        // SAFETY: no write of a transaction replaces or changes the
        // store's registry, which the store holds for the whole call: a
        // count taken would be one more write to a count every fork of the
        // store shares, at every row.
        let layout = unsafe { &*Arc::as_ptr(&self.store.registry) }.layout(c);
        debug_assert_eq!(
            &*layout.name,
            T::NAME,
            "component {c:?} is no `{}`",
            T::NAME
        );
        let (t, column, row) = self.locate(id, c)?;
        // `f` writes a copy; an unchanged value is no write.
        // SAFETY: the row is a written record of `T`, aligned.
        let mut value = unsafe {
            *self.store.tables[t as usize]
                .row_ptr(column, row)
                .cast::<T>()
        };
        let out = f(&mut value);
        // SAFETY: both are records of the layout.
        if unsafe {
            same_fields(
                layout,
                (&raw const value).cast(),
                self.store.tables[t as usize].row_ptr(column, row),
            )
        } {
            return Some(out);
        }
        let dst = self.row_for_write(t, column, row).cast::<T>();
        let old = self.log.bytes.len() - core::mem::size_of::<T>();
        // SAFETY: the row is a written record of `T`, aligned.
        unsafe { dst.write(value) };
        let old = self.log.bytes[old..].as_ptr();
        self.settle(t, column, row, layout, old);
        Some(out)
    }

    /// Sets field `field` of `id`'s `c`, if it is an `F`.
    pub fn set_field<F: FieldType>(
        &mut self,
        id: EntityId,
        c: ComponentId,
        field: usize,
        value: F,
    ) -> bool {
        // SAFETY: no write of a transaction replaces or changes the
        // store's registry, which the store holds for the whole call: a
        // count taken would be one more write to a count every fork of the
        // store shares, at every row.
        let layout = unsafe { &*Arc::as_ptr(&self.store.registry) }.layout(c);
        let Some(f) = layout.fields.get(field).filter(|f| f.kind == F::KIND) else {
            return false;
        };
        let offset = f.offset as usize;
        let Some((t, column, row)) = self.locate(id, c) else {
            return false;
        };
        // SAFETY: the field is an `F` of the row's record.
        let now = unsafe {
            self.store.tables[t as usize]
                .row_ptr(column, row)
                .add(offset)
                .cast::<F>()
                .read()
        };
        if field_bytes(&now) == field_bytes(&value) {
            return true;
        }
        let dst = self.row_for_write(t, column, row);
        let size = layout.size as usize;
        let old = self.log.bytes.len() - size;
        // SAFETY: the field is an `F`, aligned for its kind.
        unsafe { dst.add(offset).cast::<F>().write(value) };
        let old = self.log.bytes[old..].as_ptr();
        self.settle(t, column, row, layout, old);
        true
    }

    /// Sends the record `bytes` of event type `e`; false if it is no record
    /// of it.
    pub fn send_record(&mut self, e: EventId, bytes: &[u8]) -> bool {
        if !valid_record(self.store.registry.event_layout(e), bytes) {
            return false;
        }
        let queue = self.store.events[e.0 as usize].get_mut();
        if !self.log.events.contains(&e.0) {
            self.log.events.push(e.0);
            self.log.entries.push(Undo::Events {
                event: e.0,
                len: queue.len() as u32,
            });
        }
        let dst = queue.push(&self.store.pool, self.stamp);
        // SAFETY: room for the record.
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len()) };
        true
    }

    /// Resource `R` for a write, its old value logged on the first.
    pub fn resource_mut<R: Resource>(&mut self, id: ResourceId) -> Option<&mut R> {
        let slot = self.store.resources.get_mut(id.0 as usize)?.get_mut();
        if !self.log.resources.contains(&id.0) {
            self.log.resources.push(id.0);
            self.log.entries.push(Undo::Resource {
                id: id.0,
                old: slot.clone(),
            });
        }
        let slot = slot.as_mut()?;
        slot.stamp = self.stamp;
        *slot.hash.get_mut() = 0;
        slot.generation = super::store::next_generation();
        if Arc::get_mut(&mut slot.value).is_none() {
            let copy: R = slot.value.downcast_ref::<R>()?.clone();
            slot.value = Arc::new(copy);
        }
        Arc::get_mut(&mut slot.value)?.downcast_mut()
    }

    /// Writes every record of `c` anew: `f` gets each entity, its record
    /// and the new record (a copy of the old) to write. The results go into
    /// fresh pages, swapped in when `f` has run over every row; if `f`
    /// returns `Err`, nothing is written and the error comes back. A `Bool`
    /// field written out of range keeps the record's old value.
    pub fn update<E>(
        &mut self,
        c: ComponentId,
        mut f: impl FnMut(EntityId, &[u8], &mut [u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        let registry = Arc::clone(&self.store.registry);
        let layout = registry.layout(c);
        let size = layout.size as usize;
        let bools = layout
            .fields
            .iter()
            .any(|field| field.kind == FieldKind::Bool);
        // SAFETY: `pages` hands `row` records of `c`, `size` bytes each.
        unsafe {
            self.pages(c, |id, before, after| {
                let (before, after) = (
                    core::slice::from_raw_parts(before, size),
                    core::slice::from_raw_parts_mut(after, size),
                );
                f(id, before, after)?;
                if bools && !valid_record(layout, after) {
                    after.copy_from_slice(before);
                }
                Ok(())
            })
        }
    }

    /// [`update`](Self::update) of a Rust component: each row's value and
    /// the new value to write, typed, with no check of the bytes.
    pub fn update_as<T: Component, E>(
        &mut self,
        mut f: impl FnMut(EntityId, &T, &mut T) -> Result<(), E>,
    ) -> Result<(), E> {
        let Some(c) = self.store.registry.component::<T>() else {
            return Ok(());
        };
        // SAFETY: the records of `c` are `T`s, aligned in their pages.
        unsafe {
            self.pages(c, |id, before, after| {
                f(id, &*before.cast::<T>(), &mut *after.cast::<T>())
            })
        }
    }

    /// Runs `row` over each record of `c` in fresh pages, then swaps them
    /// in, logging the old ones; on `Err` the fresh pages are dropped.
    ///
    /// # Safety
    ///
    /// `row` gets each row's record and its copy to write, and leaves a
    /// valid record of `c` in the copy.
    #[inline]
    unsafe fn pages<E>(
        &mut self,
        c: ComponentId,
        mut row: impl FnMut(EntityId, *const u8, *mut u8) -> Result<(), E>,
    ) -> Result<(), E> {
        let store = &*self.store;
        let stamp = self.stamp;
        let layout = store.registry.layout(c);
        let size = layout.size as usize;
        let pool = &store.pool;
        let fresh = &mut self.log.fresh;
        fresh.clear();
        for (t, table) in store.tables.iter().enumerate() {
            let Some(column) = table.meta.column(c) else {
                continue;
            };
            for p in 0..table.pages() {
                let old = table.column_page(column, p);
                let rows = table.page_len(p);
                let mut records = PageRef::new(pool, old.bytes(), stamp);
                let dst = records.write(stamp).ptr_mut();
                // SAFETY: the page's first `rows` records are written, and
                // the fresh page has room for as many.
                unsafe { core::ptr::copy_nonoverlapping(old.ptr(), dst, rows * size) };
                let mut stamps = table.row_stamps(column, p).map(|s| {
                    let mut page = PageRef::new(pool, table.rows_per_page() as usize * 8, stamp);
                    // SAFETY: room for the page's stamps.
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            s.as_ptr(),
                            page.write(stamp).ptr_mut().cast::<Stamp>(),
                            s.len(),
                        )
                    };
                    page
                });
                let src = old.ptr();
                let ids = table.entities(p);
                match &mut stamps {
                    None => {
                        for (r, &id) in ids.iter().enumerate() {
                            // SAFETY: row `r` of both pages, distinct
                            // allocations; the caller's for the rest.
                            let (before, after) = unsafe { (src.add(r * size), dst.add(r * size)) };
                            if let Err(e) = row(id, before, after) {
                                fresh.clear();
                                return Err(e);
                            }
                        }
                    }
                    Some(stamps) => {
                        let marks = stamps.write(stamp).ptr_mut().cast::<Stamp>();
                        for (r, &id) in ids.iter().enumerate() {
                            // SAFETY: as above.
                            let (before, after) = unsafe { (src.add(r * size), dst.add(r * size)) };
                            if let Err(e) = row(id, before, after) {
                                fresh.clear();
                                return Err(e);
                            }
                            // SAFETY: both are records of the layout; room
                            // for the page's stamps.
                            unsafe {
                                if !same_fields(layout, before, after) {
                                    marks.add(r).write(stamp);
                                }
                            }
                        }
                    }
                }
                fresh.push(Fresh {
                    table: t as u32,
                    column: column as u32,
                    p: p as u32,
                    records,
                    stamps,
                    changed: true,
                });
            }
        }
        // Every row is done: swap the pages in, logging the old ones.
        let log = &mut *self.log;
        for Fresh {
            table,
            column,
            p,
            records,
            stamps,
            ..
        } in log.fresh.drain(..)
        {
            let col = self.store.tables[table as usize].cell_mut(column as usize);
            let old_records = core::mem::replace(col.pages.get_mut(p as usize), records);
            let old_stamps = stamps.map(|s| core::mem::replace(col.stamps.get_mut(p as usize), s));
            log.entries.push(Undo::Page {
                table,
                column,
                p,
                records: old_records,
                stamps: old_stamps,
            });
        }
        Ok(())
    }

    /// Writes some columns of the tables `tables` anew, page by page, in
    /// three steps. Take: for each page `keep` keeps, in order, a fresh page
    /// for each of `writes` (an index into `reads`): a copy of the old, or,
    /// when `whole` says the run writes every byte of its rows, not copied.
    /// Run: `run` gets every taken page, with the pages of each of `reads` as
    /// they are and the fresh pages to write, and may run them on any thread.
    /// Commit: a fresh page whose records all stayed the same is dropped; the
    /// others are swapped in, their changed rows stamped if tracked, the old
    /// pages moved into the log. If `keep` or `run` returns `Err`, nothing is
    /// written.
    ///
    /// # Safety
    ///
    /// `run` leaves valid records of their components in the fresh pages,
    /// within each page's rows, writing every byte of them in those `whole`
    /// marks.
    pub(crate) unsafe fn update_columns<E>(
        &mut self,
        tables: &[u32],
        reads: &[ComponentId],
        writes: &[usize],
        whole: &[bool],
        mut keep: impl FnMut(&Table, usize) -> Result<bool, E>,
        run: impl FnOnce(&[UpdatePage]) -> Result<(), E>,
    ) -> Result<(), E> {
        assert!(reads.len() <= MAX_COLUMNS && writes.len() <= MAX_COLUMNS);
        let store = &*self.store;
        let stamp = self.stamp;
        let pool = &store.pool;
        let log = &mut *self.log;
        log.fresh.clear();
        log.pages.clear();
        for (i, &t) in tables.iter().enumerate() {
            let table = &store.tables[t as usize];
            let mut columns = [0usize; MAX_COLUMNS];
            for (i, &c) in reads.iter().enumerate() {
                columns[i] = table
                    .meta
                    .column(c)
                    .expect("the query's tables hold its columns");
            }
            for p in 0..table.pages() {
                match keep(table, p) {
                    Ok(true) => {}
                    Ok(false) => continue,
                    Err(e) => {
                        log.fresh.clear();
                        log.pages.clear();
                        return Err(e);
                    }
                }
                let rows = table.page_len(p);
                let mut ins = [core::ptr::null::<u8>(); MAX_COLUMNS];
                for i in 0..reads.len() {
                    ins[i] = table.column_page(columns[i], p).ptr();
                }
                let mut outs = [core::ptr::null_mut::<u8>(); MAX_COLUMNS];
                let at = log.fresh.len();
                for (o, &w) in writes.iter().enumerate() {
                    let column = columns[w];
                    let old = table.column_page(column, p);
                    let size = table.meta.columns[column].1 as usize;
                    let mut records = PageRef::new(pool, old.bytes(), stamp);
                    let dst = records.write(stamp).ptr_mut();
                    if !whole.get(o).copied().unwrap_or(false) {
                        // SAFETY: the page's first `rows` records are
                        // written, and the fresh page has room for as many.
                        unsafe { core::ptr::copy_nonoverlapping(old.ptr(), dst, rows * size) };
                    }
                    outs[o] = dst;
                    log.fresh.push(Fresh {
                        table: t,
                        column: column as u32,
                        p: p as u32,
                        records,
                        stamps: None,
                        changed: false,
                    });
                }
                log.pages.push(UpdatePage {
                    of: i,
                    table,
                    p,
                    rows,
                    ins,
                    outs,
                    at,
                    columns,
                });
            }
        }
        if let Err(e) = run(&log.pages) {
            log.fresh.clear();
            log.pages.clear();
            return Err(e);
        }
        // Keep the fresh pages that changed, stamping their rows.
        for page in &log.pages {
            // SAFETY: a table of the store, which the update does not change.
            let table = unsafe { &*page.table };
            let (p, rows) = (page.p, page.rows);
            for (k, &w) in writes.iter().enumerate() {
                let column = page.columns[w];
                let layout = store.registry.layout(reads[w]);
                let size = layout.size as usize;
                let old = table.column_page(column, p).ptr();
                let fresh = &mut log.fresh[page.at + k];
                let new = fresh.records.ptr();
                fresh.changed = match table.row_stamps(column, p) {
                    None => {
                        // SAFETY: `rows` records in each.
                        let (a, b) = unsafe {
                            (
                                core::slice::from_raw_parts(old, rows * size),
                                core::slice::from_raw_parts(new, rows * size),
                            )
                        };
                        a != b
                    }
                    Some(s) => {
                        let mut marks: Option<PageRef> = None;
                        for r in 0..rows {
                            // SAFETY: row `r` of each, records of the layout.
                            let same = unsafe {
                                same_fields(layout, old.add(r * size), new.add(r * size))
                            };
                            if same {
                                continue;
                            }
                            let m = marks.get_or_insert_with(|| {
                                let mut page =
                                    PageRef::new(pool, table.rows_per_page() as usize * 8, stamp);
                                // SAFETY: room for the page's stamps.
                                unsafe {
                                    core::ptr::copy_nonoverlapping(
                                        s.as_ptr(),
                                        page.write(stamp).ptr_mut().cast::<Stamp>(),
                                        s.len(),
                                    )
                                };
                                page
                            });
                            // SAFETY: row `r` of the page's stamps.
                            unsafe { m.write(stamp).ptr_mut().cast::<Stamp>().add(r).write(stamp) };
                        }
                        let changed = marks.is_some();
                        fresh.stamps = marks;
                        changed
                    }
                };
            }
        }
        log.pages.clear();
        // Every page is done: swap the changed ones in, logging the old.
        let log = &mut *self.log;
        for Fresh {
            table,
            column,
            p,
            records,
            stamps,
            changed,
        } in log.fresh.drain(..)
        {
            if !changed {
                continue;
            }
            let col = self.store.tables[table as usize].cell_mut(column as usize);
            let old_records = core::mem::replace(col.pages.get_mut(p as usize), records);
            let old_stamps = stamps.map(|s| core::mem::replace(col.stamps.get_mut(p as usize), s));
            log.entries.push(Undo::Page {
                table,
                column,
                p,
                records: old_records,
                stamps: old_stamps,
            });
        }
        Ok(())
    }

    /// Keeps the writes.
    pub fn commit(self) {
        self.log.clear();
    }

    /// Undoes every write, newest first.
    pub fn abort(self) {
        let log = &mut *self.log;
        while let Some(undo) = log.entries.pop() {
            match undo {
                Undo::Row {
                    table,
                    column,
                    row,
                    at,
                    size,
                    row_stamp,
                    page,
                } => {
                    let t = &mut self.store.tables[table as usize];
                    let (p, r) = t.split(row);
                    let col = t.cell_mut(column as usize);
                    let mut records = col.page_mut(p, page);
                    // SAFETY: row `r` holds a record of `size` bytes.
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            log.bytes[at as usize..].as_ptr(),
                            records.ptr_mut().add(r * size as usize),
                            size as usize,
                        )
                    };
                    if let Some(s) = row_stamp {
                        let old = col.stamps[p].stamp();
                        let mut stamps = col.stamps.get_mut(p).write(old);
                        // SAFETY: room for the page's stamps.
                        unsafe { stamps.ptr_mut().cast::<Stamp>().add(r).write(s) };
                    }
                }
                Undo::Page {
                    table,
                    column,
                    p,
                    records,
                    stamps,
                } => {
                    let col = self.store.tables[table as usize].cell_mut(column as usize);
                    *col.pages.get_mut(p as usize) = records;
                    if let Some(s) = stamps {
                        *col.stamps.get_mut(p as usize) = s;
                    }
                }
                Undo::Events { event, len } => {
                    self.store.events[event as usize]
                        .get_mut()
                        .truncate(len as usize);
                }
                Undo::Resource { id, old } => {
                    *self.store.resources[id as usize].get_mut() = old;
                }
            }
        }
        log.clear();
    }
}

/// The bytes of a field value, for comparing two of one kind.
fn field_bytes<F: FieldType>(value: &F) -> &[u8] {
    // SAFETY: field types are plain scalars and vectors of them, without
    // padding (`bool` is one initialized byte).
    unsafe {
        core::slice::from_raw_parts((value as *const F).cast::<u8>(), core::mem::size_of::<F>())
    }
}
