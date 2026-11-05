//! Archetype tables: the entities holding one set of components, a column
//! per component that has fields, in pages of `R` rows.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::page::{self, Page};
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
#[derive(Clone)]
pub(crate) struct Table {
    pub(crate) meta: Arc<TableMeta>,
    len: u32,
    /// The rows the first page has room for.
    first: u32,
    entities: Vec<Arc<Page>>,
    columns: Vec<Vec<Arc<Page>>>,
}

impl Table {
    pub(crate) fn new(meta: Arc<TableMeta>) -> Table {
        let columns = (0..meta.columns.len()).map(|_| Vec::new()).collect();
        Table {
            meta,
            len: 0,
            first: 0,
            entities: Vec::new(),
            columns,
        }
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

    pub(crate) fn entity_page(&self, p: usize) -> &Page {
        &self.entities[p]
    }

    pub(crate) fn column_page(&self, column: usize, p: usize) -> &Page {
        &self.columns[column][p]
    }

    /// Page `p` of `column` for a write at `stamp`.
    pub(crate) fn column_page_mut(&mut self, column: usize, p: usize, stamp: Stamp) -> &mut Page {
        page::write(&mut self.columns[column][p], stamp)
    }

    /// The entities of page `p` and the page of `column` for a write at
    /// `stamp`.
    pub(crate) fn entities_and_column_mut(
        &mut self,
        column: usize,
        p: usize,
        stamp: Stamp,
    ) -> (&[EntityId], &mut Page) {
        let len = self.page_len(p);
        // SAFETY: as in `entities`.
        let ids = unsafe { core::slice::from_raw_parts(self.entities[p].ptr().cast(), len) };
        (ids, page::write(&mut self.columns[column][p], stamp))
    }

    /// Every page of the table: its entities and columns, for comparing
    /// revisions.
    pub(crate) fn all_pages(&self) -> impl Iterator<Item = &Arc<Page>> {
        self.entities.iter().chain(self.columns.iter().flatten())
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
        let page = page::write(&mut self.columns[column][p], stamp);
        // SAFETY: `at < R` rows of `size` bytes fit the page.
        unsafe { page.ptr_mut().add(at * size) }
    }

    /// Adds a row for `id` and returns it. The caller writes every column of
    /// it before anything reads the table.
    pub(crate) fn push(&mut self, id: EntityId, stamp: Stamp) -> u32 {
        let row = self.len;
        let r = self.rows_per_page();
        let (p, at) = self.split(row);
        if p == self.entities.len() {
            let rows = if p == 0 { FIRST_ROWS.min(r) } else { r };
            if p == 0 {
                self.first = rows;
            }
            self.entities
                .push(Arc::new(Page::new((rows * ID) as usize, stamp)));
            for (c, &(_, size)) in self.columns.iter_mut().zip(&self.meta.columns) {
                c.push(Arc::new(Page::new((rows * size) as usize, stamp)));
            }
        } else if p == 0 && at as u32 == self.first {
            self.first = (self.first * 2).min(r);
            let rows = self.first;
            page::write(&mut self.entities[0], stamp).grow((rows * ID) as usize);
            for (c, &(_, size)) in self.columns.iter_mut().zip(&self.meta.columns) {
                page::write(&mut c[0], stamp).grow((rows * size) as usize);
            }
        }
        let page = page::write(&mut self.entities[p], stamp);
        // SAFETY: row `at` of the page has room for an id, aligned.
        unsafe { page.ptr_mut().cast::<EntityId>().add(at).write(id) };
        self.len += 1;
        row
    }

    /// Removes `row`, moving the last row into it, and returns the entity
    /// that moved, if one did.
    pub(crate) fn swap_remove(&mut self, row: u32, stamp: Stamp) -> Option<EntityId> {
        let last = self.len - 1;
        let (lp, lat) = self.split(last);
        let moved = (row != last).then(|| {
            let (p, at) = self.split(row);
            for (c, &(_, size)) in self.columns.iter_mut().zip(&self.meta.columns) {
                move_row(c, (lp, lat), (p, at), size as usize, stamp);
            }
            move_row(&mut self.entities, (lp, lat), (p, at), ID as usize, stamp);
            self.entity(row)
        });
        self.len = last;
        if lat == 0 && lp > 0 {
            self.entities.pop();
            for c in &mut self.columns {
                c.pop();
            }
        } else {
            page::write(&mut self.entities[lp], stamp);
            for c in &mut self.columns {
                page::write(&mut c[lp], stamp);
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
            }
        }
    }
}

/// Moves the record at `from` (page, row) of a column of `size`-byte
/// records into `to`.
fn move_row(
    pages: &mut [Arc<Page>],
    from: (usize, usize),
    to: (usize, usize),
    size: usize,
    stamp: Stamp,
) {
    if from.0 == to.0 {
        let page = page::write(&mut pages[to.0], stamp);
        let base = page.ptr_mut();
        // SAFETY: two distinct rows of the page.
        unsafe {
            core::ptr::copy_nonoverlapping(base.add(from.1 * size), base.add(to.1 * size), size)
        };
    } else {
        let src = pages[from.0].ptr();
        let dst = page::write(&mut pages[to.0], stamp).ptr_mut();
        // SAFETY: rows of two distinct pages; `src`'s page is not written,
        // so its allocation stays.
        unsafe {
            core::ptr::copy_nonoverlapping(src.add(from.1 * size), dst.add(to.1 * size), size)
        };
    }
}
