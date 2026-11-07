//! What the indices payload-free enum fields store mean, by variant name,
//! and rewriting stored indices from one meaning to another: rows, images
//! and event queues keep their values by name across a reorder.

use alloc::vec::Vec;

use super::registry::EnumNames;
use super::store::Store;
use super::{ComponentId, EventId, FieldKind, Layout};

/// For each enum field of a layout whose variants moved, its offset, kind
/// and what each stored index becomes.
pub(crate) struct Remap(Vec<(usize, FieldKind, Vec<u32>)>);

impl Remap {
    /// The rewrite of `layout`'s records from what `from` says their enum
    /// fields' indices mean to what `to` says: each variant to its index in
    /// `to`, one `to` lacks to the first. `None` when no index moves.
    pub(crate) fn new(layout: &Layout, from: &EnumNames, to: &EnumNames) -> Option<Remap> {
        let mut fields = Vec::new();
        for (name, now) in to.iter() {
            let Some((_, was)) = from.iter().find(|(n, _)| n == name) else {
                continue;
            };
            let Some(f) = layout.fields.iter().find(|f| f.name == *name) else {
                continue;
            };
            if was == now || !matches!(f.kind, FieldKind::U32 | FieldKind::Enum) {
                continue;
            }
            let map: Vec<u32> = was
                .iter()
                .map(|v| now.iter().position(|n| n == v).unwrap_or(0) as u32)
                .collect();
            if map.iter().enumerate().any(|(i, &m)| i as u32 != m) {
                fields.push((f.offset as usize, f.kind, map));
            }
        }
        (!fields.is_empty()).then_some(Remap(fields))
    }

    /// Whether the record at `record` stores an index that moves.
    ///
    /// # Safety
    ///
    /// `record` is a written record of the layout.
    unsafe fn moves(&self, record: *const u8) -> bool {
        self.0.iter().any(|(offset, kind, map)| {
            // SAFETY: the caller's; each field aligned for its kind.
            let i = unsafe { read(record.add(*offset), *kind) };
            map.get(i as usize).is_some_and(|&m| m != i)
        })
    }

    /// Rewrites the record at `record`.
    ///
    /// # Safety
    ///
    /// `record` is a written record of the layout, writable.
    unsafe fn apply(&self, record: *mut u8) {
        for (offset, kind, map) in &self.0 {
            // SAFETY: the caller's; each field aligned for its kind.
            unsafe {
                let at = record.add(*offset);
                let i = read(at, *kind);
                if let Some(&m) = map.get(i as usize) {
                    match kind {
                        FieldKind::U32 => at.cast::<u32>().write(m),
                        _ => at.cast::<u16>().write(m as u16),
                    }
                }
            }
        }
    }
}

/// The index an enum field of `kind` at `at` stores.
///
/// # Safety
///
/// A written field of `kind` at `at`, aligned for it.
unsafe fn read(at: *const u8, kind: FieldKind) -> u32 {
    // SAFETY: the caller's.
    unsafe {
        match kind {
            FieldKind::U32 => at.cast::<u32>().read(),
            _ => u32::from(at.cast::<u16>().read()),
        }
    }
}

impl Store {
    /// Rewrites, by `remap`, every row of component `c`, each page's stamp
    /// and every row stamp kept: the same values, told by other indices, so
    /// no write. Only the pages holding an index that moves are copied.
    /// How many rows it rewrote.
    pub(crate) fn remap_rows(&mut self, c: ComponentId, remap: &Remap) -> usize {
        let size = self.registry.layout(c).size as usize;
        let mut rewritten = 0;
        for t in 0..self.tables.len() {
            let table = &self.tables[t];
            let Some(column) = table.meta.column(c) else {
                continue;
            };
            for p in 0..table.pages() {
                let table = &self.tables[t];
                let len = table.page_len(p);
                let page = table.column_page(column, p);
                let base = page.ptr();
                let moving: Vec<usize> = (0..len)
                    // SAFETY: the page's first `len` records are written.
                    .filter(|&r| unsafe { remap.moves(base.add(r * size)) })
                    .collect();
                if moving.is_empty() {
                    continue;
                }
                let stamp = page.stamp();
                let mut page = self.tables[t].column_page_mut(column, p, stamp);
                let base = page.ptr_mut();
                for &r in &moving {
                    // SAFETY: as above, and the page is ours to write.
                    unsafe { remap.apply(base.add(r * size)) };
                }
                rewritten += moving.len();
            }
        }
        rewritten
    }

    /// Rewrites, by `remap`, every kept event of `e`, as
    /// [`remap_rows`](Self::remap_rows) its rows.
    pub(crate) fn remap_events(&mut self, e: EventId, remap: &Remap) -> usize {
        match self.events.get_mut(e.0 as usize) {
            Some(q) => q.get_mut().rewrite(
                |record| {
                    // SAFETY: a written record of the event's layout.
                    unsafe { remap.moves(record) }
                },
                |record| {
                    // SAFETY: as above, writable.
                    unsafe { remap.apply(record) }
                },
            ),
            None => 0,
        }
    }

    /// Rewrites the rows of every component and the kept events of every
    /// event `names` names (by component and by event) from what the store
    /// says their indices mean to what `names` says, then records `names`'
    /// as what they mean. How many values it rewrote.
    pub(crate) fn remap_enums(
        &mut self,
        components: &[(ComponentId, EnumNames)],
        events: &[(EventId, EnumNames)],
    ) -> usize {
        let mut rewritten = 0;
        for (c, names) in components {
            if let Some(was) = self.enum_names(*c).cloned()
                && let Some(remap) = Remap::new(self.registry.layout(*c), &was, names)
            {
                rewritten += self.remap_rows(*c, &remap);
            }
            self.set_enum_names(*c, names.clone());
        }
        for (e, names) in events {
            if let Some(was) = self.event_enum_names(*e).cloned()
                && let Some(remap) = Remap::new(self.registry.event_layout(*e), &was, names)
            {
                rewritten += self.remap_events(*e, &remap);
            }
            self.set_event_enum_names(*e, names.clone());
        }
        rewritten
    }

    /// The components whose enum indices mean another thing in `image`
    /// than here, with the rewrite from its meaning to this store's.
    pub(crate) fn remaps_from(&self, image: &Store) -> Vec<(ComponentId, Remap)> {
        let mut out = Vec::new();
        for (&c, names) in &image.registry.enum_names {
            let c = ComponentId(c);
            if let Some(here) = self.enum_names(c)
                && here != names
                && let Some(remap) = Remap::new(self.registry.layout(c), names, here)
            {
                out.push((c, remap));
            }
        }
        out
    }
}
