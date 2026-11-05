//! Archetype tables: the entities holding one set of components, a column
//! per component that has fields, in pages of `R` rows.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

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
}

impl TableMeta {
    /// The table of `components` (sorted, distinct), `size` giving each
    /// one's record size.
    pub(crate) fn new(
        components: Box<[ComponentId]>,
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
}

/// A table's rows: its entities and columns, page by page. Rows `0..len`
/// are written; page `p` holds rows `p·R..(p+1)·R`.
pub(crate) struct Table {
    pub(crate) meta: Arc<TableMeta>,
    len: u32,
    /// The rows the first page has room for.
    first: u32,
    entities: PageVec,
    columns: Vec<PageVec>,
    /// Per column, whether its rows carry stamps, and their pages: the
    /// stamp of each row's last change of value.
    tracked: Vec<bool>,
    stamps: Vec<PageVec>,
}

const STAMP: u32 = core::mem::size_of::<Stamp>() as u32;

impl Clone for Table {
    fn clone(&self) -> Table {
        Table {
            meta: self.meta.clone(),
            len: self.len,
            first: self.first,
            entities: self.entities.clone(),
            columns: self.columns.clone(),
            tracked: self.tracked.clone(),
            stamps: self.stamps.clone(),
        }
    }

    /// Reuses `self`'s page tables, so a revision ring allocates nothing.
    fn clone_from(&mut self, other: &Table) {
        self.meta.clone_from(&other.meta);
        self.len = other.len;
        self.first = other.first;
        self.entities.clone_from(&other.entities);
        self.columns.clone_from(&other.columns);
        self.tracked.clone_from(&other.tracked);
        self.stamps.clone_from(&other.stamps);
    }
}

impl Table {
    /// An empty table; `tracked` says which components carry row stamps.
    pub(crate) fn new(meta: Arc<TableMeta>, tracked: impl Fn(ComponentId) -> bool) -> Table {
        let n = meta.columns.len();
        Table {
            tracked: meta.columns.iter().map(|&(c, _)| tracked(c)).collect(),
            columns: (0..n).map(|_| PageVec::new()).collect(),
            stamps: (0..n).map(|_| PageVec::new()).collect(),
            meta,
            len: 0,
            first: 0,
            entities: PageVec::new(),
        }
    }

    pub(crate) fn is_tracked(&self, column: usize) -> bool {
        self.tracked[column]
    }

    /// Gives `column` row stamps, each row's the stamp of its page: what is
    /// known of when it last changed.
    pub(crate) fn track(&mut self, pool: &Pool, column: usize) {
        if self.tracked[column] {
            return;
        }
        self.tracked[column] = true;
        let mut pages = PageVec::new();
        for page in (0..self.pages()).map(|p| {
            let page = &self.columns[column][p];
            let at = page.stamp();
            let rows = page.bytes() / self.meta.columns[column].1 as usize;
            let mut stamps = PageRef::new(pool, rows * STAMP as usize, at);
            let ptr = stamps.write(at).ptr_mut().cast::<Stamp>();
            for r in 0..rows {
                // SAFETY: the page has room for `rows` stamps.
                unsafe { ptr.add(r).write(at) };
            }
            stamps
        }) {
            pages.push(pool, page);
        }
        self.stamps[column] = pages;
    }

    /// The row stamps of page `p` of a tracked `column`.
    pub(crate) fn row_stamps(&self, column: usize, p: usize) -> Option<&[Stamp]> {
        let page = self.stamps[column]
            .as_slice()
            .get(p)
            .filter(|_| self.tracked[column])?;
        // SAFETY: the page's first `page_len` stamps are written.
        Some(unsafe { core::slice::from_raw_parts(page.ptr().cast(), self.page_len(p)) })
    }

    /// Records that `row` of a tracked `column` changed at `stamp`.
    pub(crate) fn mark(&mut self, column: usize, row: u32, stamp: Stamp) {
        let (p, at) = self.split(row);
        let mut page = self.stamps[column].get_mut(p).write(stamp);
        // SAFETY: room for `R` stamps.
        unsafe { page.ptr_mut().cast::<Stamp>().add(at).write(stamp) };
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

    fn split(&self, row: u32) -> (usize, usize) {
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

    pub(crate) fn column_page(&self, column: usize, p: usize) -> &PageRef {
        &self.columns[column][p]
    }

    /// Page `p` of `column` for a write at `stamp`.
    pub(crate) fn column_page_mut(&mut self, column: usize, p: usize, stamp: Stamp) -> PageMut<'_> {
        self.columns[column].get_mut(p).write(stamp)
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
        let stamps = match self.tracked[column] {
            true => Some(self.stamps[column].get_mut(p).write(stamp)),
            false => None,
        };
        (ids, self.columns[column].get_mut(p).write(stamp), stamps)
    }

    /// Sets the stamp of page `p` of the entities (`None`) or of `column`,
    /// as a restore found it.
    pub(crate) fn set_page_stamp(&mut self, column: Option<usize>, p: usize, stamp: Stamp) {
        match column {
            None => self.entities.get_mut(p).write(stamp),
            Some(c) => self.columns[c].get_mut(p).write(stamp),
        };
    }

    /// The entities' page table.
    pub(crate) fn entity_pages(&self) -> &PageVec {
        &self.entities
    }

    /// `column`'s page table, and its row stamps' if tracked.
    pub(crate) fn column_pages(&self, column: usize) -> (&PageVec, Option<&PageVec>) {
        (
            &self.columns[column],
            self.tracked[column].then_some(&self.stamps[column]),
        )
    }

    /// Every page of the table: its entities and columns, for comparing
    /// revisions.
    pub(crate) fn all_pages(&self) -> impl Iterator<Item = &PageRef> {
        self.entities
            .iter()
            .chain(self.columns.iter().flatten())
            .chain(self.stamps.iter().flatten())
    }

    /// Where `row` of `column` is.
    pub(crate) fn row_ptr(&self, column: usize, row: u32) -> *const u8 {
        let (p, at) = self.split(row);
        let size = self.meta.columns[column].1 as usize;
        // SAFETY: `at < R` rows of `size` bytes fit the page.
        unsafe { self.columns[column][p].ptr().add(at * size) }
    }

    /// Where `row` of `column` is, for a write at `stamp`.
    pub(crate) fn row_ptr_mut(&mut self, column: usize, row: u32, stamp: Stamp) -> *mut u8 {
        let (p, at) = self.split(row);
        let size = self.meta.columns[column].1 as usize;
        let mut page = self.columns[column].get_mut(p).write(stamp);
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
                c.push(pool, PageRef::new(pool, (rows * size) as usize, stamp));
            }
            for (s, _) in self
                .stamps
                .iter_mut()
                .zip(&self.tracked)
                .filter(|(_, t)| **t)
            {
                s.push(pool, PageRef::new(pool, (rows * STAMP) as usize, stamp));
            }
        } else if p == 0 && at as u32 == self.first {
            self.first = (self.first * 2).min(r);
            let rows = self.first;
            self.entities
                .get_mut(0)
                .write(stamp)
                .grow((rows * ID) as usize);
            for (c, &(_, size)) in self.columns.iter_mut().zip(&self.meta.columns) {
                c.get_mut(0).write(stamp).grow((rows * size) as usize);
            }
            for (s, _) in self
                .stamps
                .iter_mut()
                .zip(&self.tracked)
                .filter(|(_, t)| **t)
            {
                s.get_mut(0).write(stamp).grow((rows * STAMP) as usize);
            }
        }
    }

    /// Adds a row for `id` and returns it. The caller writes every column of
    /// it before anything reads the table.
    pub(crate) fn push(&mut self, pool: &Pool, id: EntityId, stamp: Stamp) -> u32 {
        self.push_rows(pool, core::slice::from_ref(&id), stamp)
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
            for (s, _) in self
                .stamps
                .iter_mut()
                .zip(&self.tracked)
                .filter(|(_, t)| **t)
            {
                let mut page = s.get_mut(p).write(stamp);
                let ptr = page.ptr_mut().cast::<Stamp>();
                for k in at..at + n {
                    // SAFETY: room for the page's rows' stamps.
                    unsafe { ptr.add(k).write(stamp) };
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
                move_row(c.as_mut_slice(), (lp, lat), (p, at), size as usize, stamp);
            }
            for (s, _) in self
                .stamps
                .iter_mut()
                .zip(&self.tracked)
                .filter(|(_, t)| **t)
            {
                move_row(s.as_mut_slice(), (lp, lat), (p, at), STAMP as usize, stamp);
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
            for c in self.columns.iter_mut().chain(&mut self.stamps) {
                c.pop();
            }
        } else {
            self.entities.get_mut(lp).write(stamp);
            for c in self.columns.iter_mut().chain(&mut self.stamps) {
                if lp < c.len() {
                    c.get_mut(lp).write(stamp);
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
                if into.tracked[target] && self.tracked[column] {
                    let (p, at) = self.split(from);
                    let kept = self.row_stamps(column, p).expect("tracked")[at];
                    into.mark(target, to, kept);
                }
            }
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
