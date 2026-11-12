//! Moving whole regions of rows between stores of one build and pool: a
//! cell's image spliced into a world, a region taken out of it as an image
//! of its own, and the tables of an emptied region dropped.
//!
//! An image is a store whose ids are its own (a baked cell's from 0). A
//! splice gives its rows new ids in the world, in table and row order, and
//! rewrites each id field through them: an id naming none of its entities
//! becomes nobody. Into a table holding no rows, the image's pages move as
//! they are, shared, but for the entity pages and the pages of columns
//! holding ids, written anew: O(pages), plus the ids. Into one holding rows,
//! they are copied row by row.
//!
//! A dropped region's tables go idle, by component set, and the next region
//! of that set takes one rather than a new table, so a walk across a large
//! world holds as many tables as the regions it holds at once.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use super::command::NOBODY;
use super::region::NO_REGION;
use super::table::{Table, TableMeta};
use super::{FieldKind, Store};
use crate::EntityId;

/// The next layout epoch: unique across every store.
fn next_epoch() -> u64 {
    static EPOCH: AtomicU64 = AtomicU64::new(1);
    EPOCH.fetch_add(1, Ordering::Relaxed)
}

impl Store {
    /// Which tables are where: it changes when a region's tables are
    /// dropped or a dropped one is taken again.
    pub(crate) fn layout_epoch(&self) -> u64 {
        self.index.epoch
    }

    /// By column of `meta`, the offsets of its id fields.
    fn id_fields(&self, meta: &TableMeta) -> Vec<Vec<u32>> {
        meta.columns
            .iter()
            .map(|&(c, _)| {
                let fields = self.registry.layout(c).fields.iter();
                fields
                    .filter(|f| f.kind == FieldKind::Entity)
                    .map(|f| f.offset)
                    .collect()
            })
            .collect()
    }

    /// Whether `image`'s rows splice into this store: each component they
    /// hold has here the layout it has there, at the same id. A store
    /// registers components only after those it had, so an image of an
    /// earlier registry fits; one of another build may not.
    pub fn fits(&self, image: &Store) -> bool {
        if Arc::ptr_eq(&self.registry, &image.registry) {
            return true;
        }
        let here = &self.registry.components.layouts;
        let there = &image.registry.components.layouts;
        image
            .tables
            .iter()
            .filter(|t| t.len() > 0)
            .flat_map(|t| t.meta.components.iter())
            .all(|c| {
                let c = c.0 as usize;
                here.get(c).is_some_and(|l| there.get(c) == Some(l))
            })
    }

    /// Puts every row of `image`, a store of this pool whose rows
    /// [`fit`](Self::fits), into this one, each with a new id, in the
    /// image's table and row order; returns the rows. An id field naming one
    /// of the image's entities names its new id; any other names nobody.
    ///
    /// # Panics
    ///
    /// If the image does not fit: its records would be read by the wrong
    /// layouts.
    pub fn splice(&mut self, image: &Store) -> u32 {
        self.splice_mapped(image, &|region| region)
    }

    /// [`splice`](Self::splice), each of the image's tables into the region
    /// `region` maps its own to: an image of other coordinates spliced into
    /// a world's.
    ///
    /// # Panics
    ///
    /// As [`splice`](Self::splice).
    pub fn splice_mapped(&mut self, image: &Store, region: &dyn Fn(u32) -> u32) -> u32 {
        assert!(
            self.fits(image),
            "an image spliced into a store of other component layouts"
        );
        // An image whose enum indices mean another order of their variants
        // (taken before a reload reordered them) comes in told by this
        // store's.
        let remaps = self.remaps_from(image);
        if !remaps.is_empty() {
            let mut told = image.clone();
            for (c, remap) in &remaps {
                told.remap_rows(*c, remap);
            }
            told.registry = self.registry.clone();
            return self.splice_mapped(&told, region);
        }
        let stamp = self.stamp;
        let mut map = alloc::vec![NOBODY; image.directory.slot_count() as usize];
        let mut plan = Vec::new();
        let mut rows = 0;
        for (i, table) in image.tables.iter().enumerate() {
            if table.len() == 0 {
                continue;
            }
            self.set.clear();
            self.set.extend_from_slice(&table.meta.components);
            let t = self.table_for_set(region(table.meta.region));
            let first = self.tables[t as usize].len();
            let mut k = first;
            for p in 0..table.pages() {
                for &id in table.entities(p) {
                    map[id.index() as usize] = self.directory.alloc(&self.pool, t, k);
                    k += 1;
                }
            }
            rows += table.len();
            plan.push((i, t, first));
        }
        let to = |id: EntityId| match image.directory.get(id) {
            Some(_) => map[id.index() as usize],
            None => NOBODY,
        };
        let mut ids = Vec::new();
        for (i, t, first) in plan {
            let from = image.tables.get(i).expect("an image table");
            let fields = self.id_fields(&from.meta);
            let pool = self.pool.clone();
            let table = &mut self.tables[t as usize];
            table.arrived = stamp;
            if first == 0 && table.adopt(&pool, from, stamp, &fields, &to) {
                continue;
            }
            ids.clear();
            for p in 0..from.pages() {
                ids.extend(from.entities(p).iter().map(|&id| to(id)));
            }
            table.append(&pool, from, &ids, stamp, &fields, &to);
        }
        rows
    }

    /// A copy of this image with each table in the region `region` maps its
    /// own to.
    pub fn relabelled(&self, region: &dyn Fn(u32) -> u32) -> Store {
        let mut out = Store::new_like(self);
        out.grid = self.grid;
        out.stamp = self.stamp;
        out.splice_mapped(self, region);
        out
    }

    /// Takes the rows of `region` (of every region for `None`) out of this
    /// store into a store of their own, as an image: ids from 0 in table
    /// and row order, each id field naming one of them rewritten to its new
    /// id and any other to nobody. Their ids here are freed in that order,
    /// and `region`'s tables, now empty, dropped.
    pub fn take_rows(&mut self, region: Option<u32>) -> Store {
        let tables: Vec<u32> = match region {
            Some(r) => self.index.by_region.get(&r).cloned().unwrap_or_default(),
            None => self.index.by_region.values().flatten().copied().collect(),
        };
        let mut out = Store::new_like(self);
        out.grid = self.grid;
        out.stamp = self.stamp;
        let mut locals: Vec<(EntityId, EntityId)> = Vec::new();
        let mut plan = Vec::new();
        for &t in &tables {
            let table = &self.tables[t as usize];
            if table.len() == 0 {
                continue;
            }
            out.set.clear();
            out.set.extend_from_slice(&table.meta.components);
            let to = out.table_for_set(table.meta.region);
            let mut k = 0;
            for p in 0..table.pages() {
                for &id in table.entities(p) {
                    locals.push((id, out.directory.alloc(&out.pool, to, k)));
                    k += 1;
                }
            }
            plan.push((t, to));
        }
        let freed: Vec<EntityId> = locals.iter().map(|&(id, _)| id).collect();
        locals.sort_unstable_by_key(|&(id, _)| id.index());
        let local =
            |id: EntityId| match locals.binary_search_by_key(&id.index(), |&(g, _)| g.index()) {
                Ok(i) if locals[i].0 == id => locals[i].1,
                _ => NOBODY,
            };
        let stamp = self.stamp;
        for &(t, to) in &plan {
            let from = &self.tables[t as usize];
            let fields = self.id_fields(&from.meta);
            let pool = out.pool.clone();
            let table = &mut out.tables[to as usize];
            if !table.adopt(&pool, from, stamp, &fields, &local) {
                let ids: Vec<EntityId> = (0..from.pages())
                    .flat_map(|p| from.entities(p).iter().map(|&id| local(id)))
                    .collect();
                table.append(&pool, from, &ids, stamp, &fields, &local);
            }
        }
        for &id in &freed {
            self.directory.free(id);
        }
        let registry = self.registry.clone();
        for &(t, _) in &plan {
            let meta = self.tables[t as usize].meta.clone();
            self.tables[t as usize] = Table::new(meta, |c| registry.is_tracked(c));
        }
        if let Some(r) = region {
            self.drop_region(r);
        }
        out
    }

    /// Drops the tables of `region`, which hold no rows: false if one holds
    /// rows, or for region 0. Query order and the hash ignore empty tables,
    /// so nothing a revision holds changes but where its tables are.
    pub fn drop_region(&mut self, region: u32) -> bool {
        let Some(tables) = self.index.by_region.get(&region) else {
            return false;
        };
        if region == NO_REGION || tables.iter().any(|&t| self.tables[t as usize].len() != 0) {
            return false;
        }
        let tables = tables.clone();
        let index = Arc::make_mut(&mut self.index);
        for &t in &tables {
            let set = &self.tables[t as usize].meta.components;
            let s = index.sets[set] as usize;
            index.by_set[s].remove(region);
            if index.idle.len() <= s {
                index.idle.resize_with(s + 1, Vec::new);
            }
            index.idle[s].push(t);
        }
        index
            .edges
            .retain(|&(from, _, _), to| !tables.contains(&from) && !tables.contains(to));
        index.by_region.remove(&region);
        index.epoch = next_epoch();
        true
    }

    /// Renumbers each region as `to` maps it, keeping its tables and their
    /// rows in place: what a move of the origin by whole cells does to the
    /// regions of cells. `to` keeps the regions' order.
    pub fn renumber_regions(&mut self, to: &dyn Fn(u32) -> u32) {
        self.tables.renumber(to);
        let index = Arc::make_mut(&mut self.index);
        for set in &mut index.by_set {
            set.renumber(to);
        }
        let by_region = core::mem::take(&mut index.by_region);
        index.by_region = by_region.into_iter().map(|(r, t)| (to(r), t)).collect();
        index.epoch = next_epoch();
    }

    /// Drops the tables of every region but 0 holding no rows; returns how
    /// many regions it dropped.
    pub fn drop_empty_regions(&mut self) -> u32 {
        let empty: Vec<u32> = self
            .index
            .by_region
            .iter()
            .filter(|&(&r, tables)| {
                r != NO_REGION && tables.iter().all(|&t| self.tables[t as usize].len() == 0)
            })
            .map(|(&r, _)| r)
            .collect();
        for &r in &empty {
            self.drop_region(r);
        }
        empty.len() as u32
    }

    /// An idle table of set slot `s`, made the table of that set in
    /// `region`.
    pub(super) fn reuse_table(&mut self, s: u32, region: u32) -> Option<u32> {
        let t = *self.index.idle.get(s as usize)?.last()?;
        let index = Arc::make_mut(&mut self.index);
        index.idle[s as usize].pop();
        let meta = Arc::new(self.tables[t as usize].meta.in_region(region));
        let registry = &self.registry;
        let table = Table::new(meta, |c| registry.is_tracked(c));
        self.tables.move_table(t, region, table);
        index.by_set[s as usize].insert(region, t);
        let tables = &self.tables;
        let set = &tables[t as usize].meta.components;
        let in_region = index.by_region.entry(region).or_default();
        let at = in_region.partition_point(|&u| tables[u as usize].meta.components < *set);
        in_region.insert(at, t);
        index.epoch = next_epoch();
        Some(t)
    }
}
