//! The store: one revision of the entities, tables, resources and events.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::any::Any;
use core::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use super::cell::WriteCell;
use super::command::{Commands, InvalidRecord, NOBODY, Op};
use super::directory::Directory;
use super::event::EventQueue;
use super::hash::{Hasher, Lanes, column_hash, page_hash, words_hash};
use super::layout::{Component, FieldKind, FieldType, Layout, same_fields, valid_record};
use super::nodes::Tables;
use super::page::{PageRef, PageVec, Pool};
use super::region::{NO_REGION, RegionGrid};
use super::registry::{RegisterError, Registry, Resource};
use super::table::{Table, TableMeta};
use super::template::RowTemplate;
use super::{Bundle, BundleSink, ComponentId, EventId, ResourceId, Stamp, TableId};
use crate::EntityId;

/// The tables of one component set and its markers past which, mostly
/// sparse, they count as split by markers.
const SPLIT_TABLES: usize = 8;

/// A store's tables ([`Store::table_stats`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableStats {
    /// All its tables.
    pub tables: usize,
    /// Those holding rows but less than a page of them. A world split
    /// into regions has many: each region's last page is partial.
    pub sparse: usize,
    /// The markers splitting rows of the same components within one region
    /// into many sparse tables, by name; empty when none does.
    pub split: Vec<Box<str>>,
    /// The sparse tables of the rows those markers split.
    pub split_sparse: usize,
}

impl TableStats {
    /// The dev tools' warning, when markers split rows into sparse tables.
    pub fn warning(&self) -> Option<String> {
        (!self.split.is_empty()).then(|| {
            alloc::format!(
                "{} of {} tables hold less than a page; markers {} split rows of the same \
                 components apart (a gameplay flag belongs in `Tags`)",
                self.split_sparse,
                self.tables,
                self.split.join(", ")
            )
        })
    }
}

pub(crate) struct ResourceSlot {
    pub(crate) value: SharedResource,
    pub(crate) stamp: Stamp,
    /// The hash of its saved bytes; 0 until computed after the last write.
    pub(crate) hash: AtomicU64,
    /// Which write its value is: unique over every store of the process,
    /// new at each write, kept by the revisions that share the value. Two
    /// writes at one stamp (a tick run again after a rollback) differ.
    pub(crate) generation: u64,
}

/// A resource generation no store has handed out.
pub(crate) fn next_generation() -> u64 {
    static GENERATION: AtomicU64 = AtomicU64::new(1);
    GENERATION.fetch_add(1, Ordering::Relaxed)
}

/// A copy of `value`, a resource `R` a revision shares, into a replaced
/// value of resource `r` no revision holds any longer, or a new one.
fn copy_resource<R: Resource>(
    spares: &Mutex<Vec<Vec<SharedResource>>>,
    r: usize,
    value: &SharedResource,
) -> Option<SharedResource> {
    let from = value.downcast_ref::<R>()?;
    let spare = spares.lock().ok().and_then(|mut spares| {
        let list = spares.get_mut(r)?;
        // Only the list holds it: no revision does.
        let at = list.iter().position(|v| Arc::strong_count(v) == 1)?;
        Some(list.swap_remove(at))
    });
    if let Some(mut spare) = spare
        && let Some(to) = Arc::get_mut(&mut spare).and_then(|v| v.downcast_mut::<R>())
    {
        to.clone_from(from);
        return Some(spare);
    }
    Some(Arc::new(from.clone()))
}

/// Keeps `shared`, the value of resource `r` a write replaced, for a later
/// copy once the revisions holding it are gone.
fn keep_resource(spares: &Mutex<Vec<Vec<SharedResource>>>, r: usize, shared: SharedResource) {
    let Ok(mut spares) = spares.lock() else {
        return;
    };
    if spares.len() <= r {
        spares.resize_with(r + 1, Vec::new);
    }
    let list = &mut spares[r];
    if list.len() < RESOURCE_SPARES {
        list.push(shared);
    }
}

impl ResourceSlot {
    pub(super) fn new(value: Arc<dyn Any + Send + Sync>, stamp: Stamp) -> ResourceSlot {
        ResourceSlot {
            value,
            stamp,
            hash: AtomicU64::new(0),
            generation: next_generation(),
        }
    }
}

impl Clone for ResourceSlot {
    fn clone(&self) -> ResourceSlot {
        ResourceSlot {
            value: self.value.clone(),
            stamp: self.stamp,
            hash: AtomicU64::new(self.hash.load(Ordering::Relaxed)),
            generation: self.generation,
        }
    }
}

/// The cached hash of a resource that does not save: it is no part of
/// what a revision encodes, so none of its hash.
const UNSAVED: u64 = 1;

/// The tables by component set and by region, and the table an entity of
/// one table moves to when it gains or loses a component.
#[derive(Debug, Clone, Default)]
pub(super) struct Index {
    /// Each component set's slot in `by_set`, by when its first table was
    /// made.
    pub(super) sets: BTreeMap<Box<[ComponentId]>, u32>,
    /// By set's slot, each region's table.
    pub(crate) by_set: Vec<RegionTables>,
    /// The slots in query order: by component set, the sets compared by
    /// their sorted component ids, so the order is the same however the
    /// world came to hold them.
    order: Vec<u32>,
    /// By region, each set's table, in query order.
    pub(crate) by_region: BTreeMap<u32, Vec<u32>>,
    pub(super) edges: BTreeMap<(u32, ComponentId, bool), u32>,
    /// By set's slot, its tables of dropped regions, which a new region of
    /// the set takes before a table is made.
    pub(super) idle: Vec<Vec<u32>>,
    /// Which tables are where: a value no other layout of any store had,
    /// taken anew when a region's tables are dropped or taken again, so a
    /// query that kept its tables finds them again.
    pub(super) epoch: u64,
}

impl Index {
    /// Each component set's tables, by region, in query order.
    pub(crate) fn sets(&self) -> impl Iterator<Item = &RegionTables> + Clone {
        self.order.iter().map(|&s| &self.by_set[s as usize])
    }
}

/// One component set's tables, by region: contiguous, as queries walk them.
#[derive(Debug, Clone, Default)]
pub(crate) struct RegionTables(Vec<(u32, u32)>);

impl RegionTables {
    fn get(&self, region: &u32) -> Option<&u32> {
        let at = self.0.binary_search_by_key(region, |&(r, _)| r).ok()?;
        Some(&self.0[at].1)
    }

    pub(super) fn insert(&mut self, region: u32, t: u32) {
        let at = self.0.partition_point(|&(r, _)| r < region);
        self.0.insert(at, (region, t));
    }

    pub(super) fn remove(&mut self, region: u32) {
        self.0.retain(|&(r, _)| r != region);
    }

    /// Each region as `to` maps it.
    pub(super) fn renumber(&mut self, to: &dyn Fn(u32) -> u32) {
        for (r, _) in &mut self.0 {
            *r = to(*r);
        }
        self.0.sort_unstable_by_key(|&(r, _)| r);
    }

    /// The tables, by region.
    pub(crate) fn values(&self) -> impl Iterator<Item = &u32> + Clone {
        self.0.iter().map(|(_, t)| t)
    }
}

/// One revision of a world's storage. Cloning it is a revision: O(regions),
/// sharing every region's tables, and their pages, until one of the two
/// writes them.
pub struct Store {
    pub(crate) pool: Pool,
    pub(crate) registry: Arc<Registry>,
    pub(crate) directory: Directory,
    pub(crate) tables: Tables,
    pub(super) index: Arc<Index>,
    pub(crate) resources: Vec<WriteCell<Option<ResourceSlot>>>,
    pub(crate) events: Vec<WriteCell<EventQueue>>,
    pub(crate) stamp: Stamp,
    /// How rows group by position, if they do.
    pub(crate) grid: Option<RegionGrid>,
    /// The parts of the spawn being applied.
    scratch: Vec<(ComponentId, *const u8)>,
    pub(super) set: Vec<ComponentId>,
    /// The moves a regroup found.
    moves: Vec<(EntityId, u32)>,
    /// By resource, the values a write after a revision replaced, which the
    /// next such write reuses once no revision holds them: shared by the
    /// revisions, so a warm ring of them copies resources without
    /// allocating.
    resource_spares: Arc<Mutex<Vec<Vec<SharedResource>>>>,
}

/// A resource's value, shared by the revisions holding it.
pub(crate) type SharedResource = Arc<dyn Any + Send + Sync>;

/// The replaced values kept for each resource.
const RESOURCE_SPARES: usize = 8;

// SAFETY: `scratch` holds pointers only while a spawn applies, under
// `&mut self`; everything else is `Send + Sync`.
unsafe impl Send for Store {}
// SAFETY: as above; `&Store` never reads `scratch`.
unsafe impl Sync for Store {}

impl Clone for Store {
    fn clone(&self) -> Store {
        let mut store = Store {
            pool: self.pool.clone(),
            registry: self.registry.clone(),
            directory: Directory::default(),
            tables: Tables::default(),
            index: self.index.clone(),
            resources: Vec::new(),
            events: Vec::new(),
            stamp: self.stamp,
            grid: self.grid,
            scratch: Vec::new(),
            set: Vec::new(),
            moves: Vec::new(),
            resource_spares: self.resource_spares.clone(),
        };
        store.clone_from(self);
        store
    }

    /// Takes `other`'s revision into `self`, reusing its buffers: a ring of
    /// revisions taken this way allocates nothing once warm.
    fn clone_from(&mut self, other: &Store) {
        self.pool.clone_from(&other.pool);
        self.registry.clone_from(&other.registry);
        self.directory.clone_from(&other.directory);
        self.tables.clone_from(&other.tables);
        self.index.clone_from(&other.index);
        self.resources.clone_from(&other.resources);
        self.events.clone_from(&other.events);
        self.stamp = other.stamp;
        self.grid = other.grid;
        if !Arc::ptr_eq(&self.resource_spares, &other.resource_spares) {
            self.resource_spares = other.resource_spares.clone();
        }
    }
}

impl Store {
    /// Takes into `into` a revision of only the tables, every row as it is
    /// now, which the store's writes after leave as they were: each region
    /// is shared until the store next writes it. It holds no directory,
    /// resource or event: read only tables from it.
    pub(crate) fn rows_into(&self, into: &mut Store) {
        into.registry.clone_from(&self.registry);
        into.tables.clone_from(&self.tables);
        into.stamp = self.stamp;
    }

    /// Takes from `fork` what hooks that wrote only the components
    /// `components` and sent only the events `events` did there: their
    /// columns and queues, and the components they began tracking. `fork`
    /// is a revision of this store taken before the hooks ran, with the
    /// same tables, as a hook changes structure only at a commit; a region
    /// whose columns came out the same stays shared.
    pub(crate) fn take_writes(
        &mut self,
        fork: &Store,
        components: &[ComponentId],
        events: &[EventId],
    ) {
        debug_assert_eq!(self.tables.len(), fork.tables.len(), "the same tables");
        if !Arc::ptr_eq(&self.registry, &fork.registry) {
            let fresh: Vec<ComponentId> = fork
                .registry
                .tracked()
                .filter(|&c| !self.registry.is_tracked(c))
                .collect();
            for c in fresh {
                self.track(c);
            }
        }
        for t in 0..self.tables.len().min(fork.tables.len()) {
            let theirs = &fork.tables[t];
            for &c in components {
                let Some(column) = self.tables[t].meta.column(c) else {
                    continue;
                };
                if !self.tables[t].same_column(column, theirs) {
                    self.tables[t].adopt_column(column, theirs);
                }
            }
        }
        for e in events {
            if let (Some(mine), Some(theirs)) = (
                self.events.get_mut(e.0 as usize),
                fork.events.get(e.0 as usize),
            ) {
                mine.clone_from(theirs);
            }
        }
        self.stamp = self.stamp.max(fork.stamp);
    }

    /// Lets go of the pages a fork [`take_writes`](Self::take_writes) took
    /// from shares, keeping the buffers for the next fork: what it shares
    /// the store writes in place again. Read nothing from it until then.
    pub(crate) fn release_fork(&mut self) {
        self.tables.release();
        self.directory.clone_from(&Directory::default());
        self.resources.clear();
    }

    /// Lets go of the regions [`rows_into`](Self::rows_into) shared, keeping
    /// the buffers for the next: read nothing from it until then.
    pub(crate) fn release_rows(&mut self) {
        self.tables.release();
    }

    /// Takes into `into` a revision of only the columns `keep` names, with
    /// the directory and every table's rows: what reads those components
    /// as they were, by entity or by page, while a write of any other
    /// column copies nothing. Its other columns hold no pages and it holds
    /// no resource or event: read nothing else from it.
    pub fn columns_into(&self, keep: &[ComponentId], into: &mut Store) {
        into.pool.clone_from(&self.pool);
        into.registry.clone_from(&self.registry);
        into.directory.clone_from(&self.directory);
        into.index.clone_from(&self.index);
        into.resources.clear();
        into.events.clear();
        into.stamp = self.stamp;
        if into.tables.len() > self.tables.len() {
            into.tables = Tables::default();
        }
        for (i, table) in self.tables.iter().enumerate() {
            if i < into.tables.len() {
                into.tables[i].clone_columns_from(table, keep);
            } else {
                let mut to = Table::new(table.meta.clone(), |_| false);
                to.clone_columns_from(table, keep);
                into.tables.push(table.meta.region, to);
            }
        }
    }
}

impl Default for Store {
    fn default() -> Store {
        Store::new()
    }
}

/// Where a live entity's row is.
#[derive(Clone, Copy)]
struct At {
    table: u32,
    row: u32,
}

impl Store {
    /// An empty store, at stamp 0.
    pub fn new() -> Store {
        let mut store = Store {
            pool: Pool::default(),
            registry: Arc::default(),
            directory: Directory::default(),
            tables: Tables::default(),
            index: Arc::default(),
            resources: Vec::new(),
            events: Vec::new(),
            stamp: Stamp(0),
            grid: None,
            scratch: Vec::new(),
            set: Vec::new(),
            moves: Vec::new(),
            resource_spares: Arc::default(),
        };
        store.table_for_set(NO_REGION);
        store
    }

    /// An empty store of `other`'s build: its registry and pool.
    pub(super) fn new_like(other: &Store) -> Store {
        let mut store = Store::new();
        store.pool = other.pool.clone();
        store.registry = other.registry.clone();
        store.events = other
            .registry
            .events
            .layouts
            .iter()
            .map(|l| WriteCell::new(EventQueue::new(l.size)))
            .collect();
        store
    }

    /// An empty store of this build and pool, which decodes images for it
    /// on another thread.
    pub(crate) fn shell(&self) -> Store {
        Store::new_like(self)
    }

    /// The stamp writes take.
    pub fn stamp(&self) -> Stamp {
        self.stamp
    }

    /// Makes writes take `stamp`, at least the current one.
    pub fn set_stamp(&mut self, stamp: Stamp) {
        debug_assert!(stamp >= self.stamp, "stamps never decrease");
        self.stamp = stamp;
    }

    // Registration.

    /// Registers Rust component `T`, or binds it to the component of its
    /// name if that has its layout.
    pub fn register<T: Component>(&mut self) -> Result<ComponentId, RegisterError> {
        if let Some(c) = self.registry.component::<T>() {
            return Ok(c);
        }
        Arc::make_mut(&mut self.registry)
            .register_component(Layout::of::<T>(), Some(core::any::TypeId::of::<T>()))
    }

    /// Registers a component by its layout, as a `.vs` record declares it.
    pub fn register_layout(&mut self, layout: Layout) -> Result<ComponentId, RegisterError> {
        if let Some(c) = self.registry.component_named(&layout.name)
            && *self.registry.layout(c) == layout
        {
            return Ok(c);
        }
        Arc::make_mut(&mut self.registry).register_component(layout, None)
    }

    pub fn component<T: Component>(&self) -> Option<ComponentId> {
        self.registry.component::<T>()
    }

    pub fn component_named(&self, name: &str) -> Option<ComponentId> {
        self.registry.component_named(name)
    }

    /// Whether `c` is a Rust component: its layout is its type's, and no
    /// record may change it.
    /// What the indices component `c`'s enum fields store mean, as the
    /// records bound to the store last said.
    pub(crate) fn enum_names(&self, c: ComponentId) -> Option<&super::registry::EnumNames> {
        self.registry.enum_names.get(&c.0)
    }

    /// What the indices event `e`'s enum fields store mean.
    pub(crate) fn event_enum_names(&self, e: EventId) -> Option<&super::registry::EnumNames> {
        self.registry.event_enum_names.get(&e.0)
    }

    /// Records what the indices event `e`'s enum fields store mean.
    pub(crate) fn set_event_enum_names(&mut self, e: EventId, names: super::registry::EnumNames) {
        if self.event_enum_names(e) != Some(&names) {
            Arc::make_mut(&mut self.registry)
                .event_enum_names
                .insert(e.0, names);
        }
    }

    /// Records what the indices component `c`'s enum fields store mean.
    pub(crate) fn set_enum_names(&mut self, c: ComponentId, names: super::registry::EnumNames) {
        if self.enum_names(c) != Some(&names) {
            Arc::make_mut(&mut self.registry)
                .enum_names
                .insert(c.0, names);
        }
    }

    pub fn is_rust_component(&self, c: ComponentId) -> bool {
        self.registry.is_rust_component(c)
    }

    /// Whether `e` is a Rust event.
    pub fn is_rust_event(&self, e: EventId) -> bool {
        self.registry.is_rust_event(e)
    }

    pub fn layout(&self, c: ComponentId) -> &Layout {
        self.registry.layout(c)
    }

    /// Every component, in registration order.
    pub fn layouts(&self) -> &[Layout] {
        &self.registry.components.layouts
    }

    fn component_or_register<T: Component>(&mut self) -> ComponentId {
        self.register::<T>().unwrap_or_else(|e| panic!("{e}"))
    }

    /// Registers Rust event type `E`.
    pub fn register_event<E: Component>(&mut self) -> Result<EventId, RegisterError> {
        if let Some(e) = self.registry.event::<E>() {
            return Ok(e);
        }
        let e = Arc::make_mut(&mut self.registry)
            .register_event(Layout::of::<E>(), Some(core::any::TypeId::of::<E>()))?;
        self.ensure_queue(e);
        Ok(e)
    }

    /// Registers an event type by its layout.
    pub fn register_event_layout(&mut self, layout: Layout) -> Result<EventId, RegisterError> {
        if let Some(e) = self.registry.event_named(&layout.name)
            && *self.registry.event_layout(e) == layout
        {
            return Ok(e);
        }
        let e = Arc::make_mut(&mut self.registry).register_event(layout, None)?;
        self.ensure_queue(e);
        Ok(e)
    }

    /// Makes this store's ids mean what those of `bound`, the registry a
    /// schedule's systems were set up by, mean, returning whether they do:
    /// they already do when this registry extends `bound`, and when `bound`
    /// extends this one it takes the ids it lacks, which no row holds. An id
    /// meaning something else in the two (a revision of another branch)
    /// takes nothing: set the systems up again.
    pub(crate) fn take_ids(&mut self, bound: &Arc<Registry>) -> bool {
        if Arc::ptr_eq(&self.registry, bound) || self.registry.extends(bound) {
            return true;
        }
        if !bound.extends(&self.registry) {
            return false;
        }
        // What the enum indices of its rows mean stays this store's.
        let known = self.registry.components.layouts.len() as u32;
        let mut names = self.registry.enum_names.clone();
        for (c, n) in bound.enum_names.range(known..) {
            names.insert(*c, n.clone());
        }
        let mut event_names = self.registry.event_enum_names.clone();
        let known_events = self.registry.events.layouts.len() as u32;
        for (e, n) in bound.event_enum_names.range(known_events..) {
            event_names.insert(*e, n.clone());
        }
        if names == bound.enum_names && event_names == bound.event_enum_names {
            self.registry = bound.clone();
        } else {
            let mut registry = (**bound).clone();
            registry.enum_names = names;
            registry.event_enum_names = event_names;
            self.registry = Arc::new(registry);
        }
        if let Some(last) = self.registry.events.layouts.len().checked_sub(1) {
            self.ensure_queue(EventId(last as u32));
        }
        true
    }

    fn ensure_queue(&mut self, e: EventId) {
        while self.events.len() <= e.0 as usize {
            let size = self
                .registry
                .event_layout(EventId(self.events.len() as u32))
                .size;
            self.events.push(WriteCell::new(EventQueue::new(size)));
        }
    }

    /// A writer's command buffer.
    pub fn commands(&self, writer: u32) -> Commands {
        Commands::new(self.registry.clone(), writer)
    }

    // Entities.

    /// The live entities.
    pub fn len(&self) -> usize {
        self.directory.live() as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The entity slots the directory holds, live or free: every id's
    /// index is below it.
    pub fn slot_count(&self) -> usize {
        self.directory.slot_count() as usize
    }

    pub fn contains(&self, id: EntityId) -> bool {
        self.directory.get(id).is_some()
    }

    fn at(&self, id: EntityId) -> Option<At> {
        self.directory.get(id).map(|(table, row)| At { table, row })
    }

    /// Takes the id the next spawn would get, for a spawn known before its
    /// commit ([`Commands::spawn_reserved`]); the entity is not alive until
    /// that commits. Give back reservations newest first
    /// ([`unreserve`](Self::unreserve)) and the store is as it was.
    pub fn reserve(&mut self) -> EntityId {
        self.directory.reserve(&self.pool)
    }

    /// Gives back the newest reservation, `id`, whose spawn will not commit.
    pub fn unreserve(&mut self, id: EntityId) {
        if self.directory.is_reserved(id) {
            self.directory.unreserve(id);
        }
    }

    /// Spawns an entity holding `bundle`.
    pub fn spawn<B: Bundle>(&mut self, bundle: B) -> EntityId {
        struct Sink<'a>(&'a mut Store);
        impl BundleSink for Sink<'_> {
            fn part<T: Component>(&mut self, value: &T) {
                let c = self.0.component_or_register::<T>();
                self.0.scratch.push((c, (value as *const T).cast()));
            }
        }
        self.scratch.clear();
        bundle.parts(&mut Sink(self));
        self.spawn_scratch()
    }

    /// Spawns an entity holding the records `parts`.
    pub fn spawn_records(
        &mut self,
        parts: &[(ComponentId, &[u8])],
    ) -> Result<EntityId, InvalidRecord> {
        for &(c, bytes) in parts {
            if !valid_record(self.registry.layout(c), bytes) {
                return Err(InvalidRecord(c));
            }
        }
        self.scratch.clear();
        self.scratch
            .extend(parts.iter().map(|&(c, b)| (c, b.as_ptr())));
        Ok(self.spawn_scratch())
    }

    /// Spawns an entity of the parts in `scratch`, whose pointers are valid
    /// records until it returns.
    /// Spawns an entity for each of `bundles`, their ids appended to `ids`
    /// in order: one table lookup, then rows a page at a time. The same as
    /// spawning them one by one.
    pub fn spawn_batch<B: Bundle>(
        &mut self,
        bundles: impl IntoIterator<Item = B>,
        ids: &mut Vec<EntityId>,
    ) {
        let mut bundles = bundles.into_iter().peekable();
        let Some(first) = bundles.peek() else {
            return;
        };
        // Where each part lies in a `B`, the same in every one.
        struct Sink<'a>(&'a mut Store, *const u8);
        impl BundleSink for Sink<'_> {
            fn part<T: Component>(&mut self, value: &T) {
                let c = self.0.component_or_register::<T>();
                let at = (value as *const T)
                    .cast::<u8>()
                    .wrapping_sub(self.1 as usize);
                self.0.scratch.push((c, at));
            }
        }
        self.scratch.clear();
        let base = (first as *const B).cast::<u8>();
        first.parts(&mut Sink(self, base));
        self.scratch.reverse();
        self.scratch.sort_by_key(|&(c, _)| c);
        self.scratch.dedup_by_key(|&mut (c, _)| c);
        self.set.clear();
        self.set.extend(self.scratch.iter().map(|&(c, _)| c));
        // Bundles placed by position go to their regions one by one.
        if self
            .grid
            .is_some_and(|g| self.set.binary_search(&g.component).is_ok())
        {
            self.scratch.clear();
            ids.extend(bundles.map(|b| self.spawn(b)));
            return;
        }
        let t = self.table_for_set(NO_REGION);
        let stamp = self.stamp;
        // Each column, its part's offset in a `B` and its record size.
        let parts: Vec<(usize, usize, usize)> = self
            .scratch
            .iter()
            .filter_map(|&(c, at)| {
                let meta = &self.tables[t as usize].meta;
                let column = meta.column(c)?;
                Some((column, at as usize, meta.columns[column].1 as usize))
            })
            .collect();
        self.scratch.clear();
        // A bundle whose parts are not its own fields spawns one by one.
        if parts
            .iter()
            .any(|&(_, offset, size)| offset.saturating_add(size) > size_of::<B>())
        {
            ids.extend(bundles.map(|b| self.spawn(b)));
            return;
        }
        let mut chunk: Vec<B> = Vec::with_capacity(1024);
        let mut chunk_ids: Vec<EntityId> = Vec::with_capacity(1024);
        loop {
            chunk.clear();
            chunk.extend(bundles.by_ref().take(1024));
            if chunk.is_empty() {
                break;
            }
            let table = &mut self.tables[t as usize];
            let len = table.len();
            chunk_ids.clear();
            for k in 0..chunk.len() {
                chunk_ids.push(self.directory.alloc(&self.pool, t, len + k as u32));
            }
            let first = table.push_rows(&self.pool, &chunk_ids, stamp);
            let mut done = 0;
            while done < chunk.len() {
                let (p, at) = table.split(first + done as u32);
                let n = (table.page_len(p) - at).min(chunk.len() - done);
                for &(column, offset, size) in &parts {
                    let mut page = table.column_page_mut(column, p, stamp);
                    let dst = page.ptr_mut();
                    for (k, b) in chunk[done..done + n].iter().enumerate() {
                        // SAFETY: the part is a record of `size` bytes at
                        // `offset` in the bundle, and row `at + k` of the
                        // page has room for it.
                        unsafe {
                            core::ptr::copy_nonoverlapping(
                                (b as *const B).cast::<u8>().add(offset),
                                dst.add((at + k) * size),
                                size,
                            )
                        };
                    }
                }
                done += n;
            }
            ids.extend_from_slice(&chunk_ids);
        }
    }

    fn spawn_scratch(&mut self) -> EntityId {
        self.spawn_scratch_at(None)
    }

    /// [`spawn_scratch`](Self::spawn_scratch) into the reservation
    /// `reserved` if given.
    fn spawn_scratch_at(&mut self, reserved: Option<EntityId>) -> EntityId {
        // The last value of a component given twice wins.
        self.scratch.reverse();
        self.scratch.sort_by_key(|&(c, _)| c);
        self.scratch.dedup_by_key(|&mut (c, _)| c);
        self.set.clear();
        self.set.extend(self.scratch.iter().map(|&(c, _)| c));
        let region = self.spawn_region();
        let t = self.table_for_set(region);
        let stamp = self.stamp;
        let table = &mut self.tables[t as usize];
        let id = match reserved {
            Some(id) => {
                self.directory.place_reserved(id, t, table.len());
                id
            }
            None => self.directory.alloc(&self.pool, t, table.len()),
        };
        let row = table.push(&self.pool, id, stamp);
        for &(c, src) in &self.scratch {
            if let Some(column) = table.meta.column(c) {
                let size = table.meta.columns[column].1 as usize;
                let dst = table.row_ptr_mut(column, row, stamp);
                // SAFETY: `src` is a record of `c` while the spawn applies, and
                // `dst` the new row's.
                unsafe { core::ptr::copy_nonoverlapping(src, dst, size) };
            }
        }
        self.scratch.clear();
        id
    }

    /// Spawns a copy of `template` into the reservation `reserved` (a new
    /// id if `None`), the records in `scratch` in place of its own: its
    /// table the one it spawned into last when that still holds its
    /// components in the region.
    fn spawn_template(&mut self, template: &RowTemplate, reserved: Option<EntityId>) -> EntityId {
        let region = match self.grid {
            None => NO_REGION,
            Some(grid) => {
                let part = |c: ComponentId| {
                    self.scratch
                        .iter()
                        .find(|&&(p, _)| p == c)
                        .map(|&(_, at)| at)
                        .or_else(|| template.part(c))
                };
                match grid.source(|c| part(c).is_some()).and_then(part) {
                    // SAFETY: a record of the grid's component, its position
                    // a `Vec3` at `offset`.
                    Some(at) => unsafe { grid_region(&grid, at) },
                    None => NO_REGION,
                }
            }
        };
        let t = match template.table_in(region) {
            Some(t)
                if self.tables.get(t as usize).is_some_and(|table| {
                    table.meta.region == region && *table.meta.components == *template.set
                }) =>
            {
                t
            }
            _ => {
                self.set.clear();
                self.set.extend_from_slice(&template.set);
                let t = self.table_for_set(region);
                template.remember(region, t);
                t
            }
        };
        let stamp = self.stamp;
        let table = &mut self.tables[t as usize];
        let id = match reserved {
            Some(id) => {
                self.directory.place_reserved(id, t, table.len());
                id
            }
            None => self.directory.alloc(&self.pool, t, table.len()),
        };
        let row = table.push(&self.pool, id, stamp);
        for column in 0..table.meta.columns.len() {
            let (c, size) = table.meta.columns[column];
            let src = match self.scratch.iter().find(|&&(p, _)| p == c) {
                Some(&(_, at)) => at,
                None => template
                    .part(c)
                    .expect("the template holds its table's components"),
            };
            let dst = table.row_ptr_mut(column, row, stamp);
            // SAFETY: `src` is a record of `c` (the template's or the
            // spawn's) and `dst` the new row's.
            unsafe { core::ptr::copy_nonoverlapping(src, dst, size as usize) };
        }
        self.scratch.clear();
        id
    }

    /// Despawns `id`; false if it is not alive.
    pub fn despawn(&mut self, id: EntityId) -> bool {
        let Some(at) = self.at(id) else {
            return false;
        };
        let stamp = self.stamp;
        if let Some(moved) = self.tables[at.table as usize].swap_remove(at.row, stamp) {
            self.directory.place(moved.index(), at.table, at.row);
        }
        self.directory.free(id);
        true
    }

    /// Sets `id`'s `T`, adding it if `id` lacks one; false if `id` is not
    /// alive.
    pub fn insert<T: Component>(&mut self, id: EntityId, value: T) -> bool {
        let c = self.component_or_register::<T>();
        // SAFETY: `value` is a record of `T`, which `c` is.
        unsafe { self.insert_ptr(id, c, (&raw const value).cast()) }
    }

    /// Sets `id`'s `component` to the record `bytes`; `Ok(false)` if `id` is
    /// not alive.
    pub fn insert_record(
        &mut self,
        id: EntityId,
        component: ComponentId,
        bytes: &[u8],
    ) -> Result<bool, InvalidRecord> {
        if !valid_record(self.registry.layout(component), bytes) {
            return Err(InvalidRecord(component));
        }
        // SAFETY: `bytes` is a valid record of `component`.
        Ok(unsafe { self.insert_ptr(id, component, bytes.as_ptr()) })
    }

    /// # Safety
    ///
    /// `src` is a record of `component`.
    unsafe fn insert_ptr(&mut self, id: EntityId, component: ComponentId, src: *const u8) -> bool {
        let Some(mut at) = self.at(id) else {
            return false;
        };
        let stamp = self.stamp;
        if !self.tables[at.table as usize].meta.has(component) {
            let to = self.edge(at.table, component, true);
            at = At {
                table: to,
                row: self.move_entity(id, at, to),
            };
        }
        let table = &mut self.tables[at.table as usize];
        if let Some(column) = table.meta.column(component) {
            let size = table.meta.columns[column].1 as usize;
            if table.is_tracked(column) {
                let layout = self.registry.layout(component);
                // SAFETY: both are records of `component`.
                if unsafe { same_fields(layout, src, table.row_ptr(column, at.row)) } {
                    return true;
                }
                table.mark(column, at.row, stamp);
            }
            let dst = table.row_ptr_mut(column, at.row, stamp);
            // SAFETY: the caller's record, into `id`'s row.
            unsafe { core::ptr::copy(src, dst, size) };
        }
        true
    }

    /// Removes `id`'s `T`; false if it had none.
    pub fn remove<T: Component>(&mut self, id: EntityId) -> bool {
        self.component::<T>()
            .is_some_and(|c| self.remove_component(id, c))
    }

    /// Removes `id`'s `component`; false if it had none.
    pub fn remove_component(&mut self, id: EntityId, component: ComponentId) -> bool {
        let Some(at) = self.at(id) else {
            return false;
        };
        if !self.tables[at.table as usize].meta.has(component) {
            return false;
        }
        let to = self.edge(at.table, component, false);
        self.move_entity(id, at, to);
        true
    }

    /// Takes `component` off every row in a region `strip` names: what a
    /// client is not sent of them. Returns the rows it came off.
    pub(crate) fn strip_component(
        &mut self,
        component: ComponentId,
        strip: &dyn Fn(u32) -> bool,
    ) -> usize {
        let mut ids = Vec::new();
        for table in self.tables.iter() {
            if table.len() == 0 || !table.meta.has(component) || !strip(table.meta.region) {
                continue;
            }
            for p in 0..table.pages() {
                ids.extend_from_slice(table.entities(p));
            }
        }
        for &id in &ids {
            self.remove_component(id, component);
        }
        ids.len()
    }

    /// Writes the empty value (zeros; nobody for an id) over `component`'s
    /// field `field` on every row in a region `strip` names: a field a
    /// client is not sent. False when the component has no such field.
    pub(crate) fn clear_field(
        &mut self,
        component: ComponentId,
        field: &str,
        strip: &dyn Fn(u32) -> bool,
    ) -> bool {
        let Some(f) = self.registry.layout(component).field(field) else {
            return false;
        };
        let (offset, kind) = (f.offset as usize, f.kind);
        let stamp = self.stamp;
        let tables: Vec<u32> = self
            .index
            .by_region
            .iter()
            .filter(|(r, _)| strip(**r))
            .flat_map(|(_, t)| t.iter().copied())
            .collect();
        for t in tables {
            let table = &mut self.tables[t as usize];
            let Some(column) = table.meta.column(component) else {
                continue;
            };
            for row in 0..table.len() {
                let dst = table.row_ptr_mut(column, row, stamp);
                // SAFETY: the field lies within the record at `dst`, of its
                // kind's size.
                unsafe {
                    let dst = dst.add(offset);
                    match kind {
                        FieldKind::Entity => dst.cast::<EntityId>().write_unaligned(NOBODY),
                        _ => core::ptr::write_bytes(dst, 0, kind.size() as usize),
                    }
                }
                if table.is_tracked(column) {
                    table.mark(column, row, stamp);
                }
            }
        }
        true
    }

    /// On every row in a region `stale` names whose entity `old` holds with
    /// the same components, puts back the records `old` has: rows whose
    /// values stay as last sent while who is there is current. Returns the
    /// rows put back.
    pub(crate) fn keep_values_from(&mut self, old: &Store, stale: &dyn Fn(u32) -> bool) -> usize {
        if !self.fits(old) {
            return 0;
        }
        let stamp = self.stamp;
        let tables: Vec<u32> = self
            .index
            .by_region
            .iter()
            .filter(|(r, _)| stale(**r))
            .flat_map(|(_, t)| t.iter().copied())
            .collect();
        let mut rows = 0;
        for t in tables {
            let len = self.tables[t as usize].len();
            for row in 0..len {
                let id = self.tables[t as usize].entity(row);
                let Some(was) = old.at(id) else {
                    continue;
                };
                let from = &old.tables[was.table as usize];
                let table = &mut self.tables[t as usize];
                if from.meta.components != table.meta.components {
                    continue;
                }
                for column in 0..table.meta.columns.len() {
                    let size = table.meta.columns[column].1 as usize;
                    // SAFETY: records of the same component, `size` bytes
                    // each, in two stores' own pages.
                    let (src, now) = unsafe {
                        (
                            core::slice::from_raw_parts(from.row_ptr(column, was.row), size),
                            core::slice::from_raw_parts(table.row_ptr(column, row), size),
                        )
                    };
                    // A record that held still is left as it is: its page
                    // stays the one the states before it share.
                    if src == now {
                        continue;
                    }
                    let dst = table.row_ptr_mut(column, row, stamp);
                    // SAFETY: as above; `dst` is this store's own page, apart
                    // from `src`'s.
                    unsafe { core::ptr::copy_nonoverlapping(src.as_ptr(), dst, size) };
                    if table.is_tracked(column) {
                        table.mark(column, row, stamp);
                    }
                }
                rows += 1;
            }
        }
        rows
    }

    /// About the bytes the rows of `region` encode to: each row's id and
    /// records.
    pub(crate) fn region_bytes(&self, region: u32) -> usize {
        let id = core::mem::size_of::<EntityId>();
        let Some(tables) = self.index.by_region.get(&region) else {
            return 0;
        };
        tables
            .iter()
            .map(|&t| {
                let table = &self.tables[t as usize];
                let row: usize = table.meta.columns.iter().map(|&(_, s)| s as usize).sum();
                table.len() as usize * (id + row)
            })
            .sum()
    }

    /// Moves `id` from `at` to a new row of table `to`, keeping the
    /// components the two share, and returns the row. The caller writes the
    /// components `to` adds.
    fn move_entity(&mut self, id: EntityId, at: At, to: u32) -> u32 {
        let stamp = self.stamp;
        let [from, into] = self.tables.pair_mut(at.table as usize, to as usize);
        let row = into.push(&self.pool, id, stamp);
        from.copy_shared(at.row, into, row, stamp);
        if let Some(moved) = from.swap_remove(at.row, stamp) {
            self.directory.place(moved.index(), at.table, at.row);
        }
        self.directory.place(id.index(), to, row);
        row
    }

    /// The table of the components in `set`, made if new.
    pub(super) fn table_for_set(&mut self, region: u32) -> u32 {
        let place = self.index.sets.get(self.set.as_slice()).copied();
        if let Some(t) = place.and_then(|s| self.index.by_set[s as usize].get(&region)) {
            return *t;
        }
        if let Some(t) = place.and_then(|s| self.reuse_table(s, region)) {
            return t;
        }
        let t = self.tables.len() as u32;
        let index = Arc::make_mut(&mut self.index);
        let place = place.unwrap_or_else(|| {
            let s = index.by_set.len() as u32;
            let key: Box<[ComponentId]> = self.set.as_slice().into();
            let rank = index.sets.range(..key.clone()).count();
            index.sets.insert(key, s);
            index.by_set.push(RegionTables::default());
            index.order.insert(rank, s);
            s
        });
        index.by_set[place as usize].insert(region, t);
        let set = self.set.as_slice();
        let tables = &self.tables;
        let in_region = index.by_region.entry(region).or_default();
        let at = in_region.partition_point(|&u| &*tables[u as usize].meta.components < set);
        in_region.insert(at, t);
        let registry = &self.registry;
        let set: Box<[ComponentId]> = set.into();
        let meta = TableMeta::new(set, region, |c| registry.layout(c).size);
        let table = Table::new(Arc::new(meta), |c| registry.is_tracked(c));
        let pushed = self.tables.push(region, table);
        debug_assert_eq!(pushed, t);
        t
    }

    /// The region a spawn of the parts in `scratch` goes to: its position's
    /// when the store groups by position and the parts hold one.
    fn spawn_region(&self) -> u32 {
        let Some(grid) = self.grid else {
            return NO_REGION;
        };
        let part = |c| self.scratch.iter().find(|&&(p, _)| p == c);
        let source = grid.source(|c| part(c).is_some());
        match source.and_then(part) {
            // SAFETY: the part is a record of the grid's component while the
            // spawn applies, its position a `Vec3` at `offset`.
            Some(&(_, at)) => unsafe { grid_region(&grid, at) },
            None => NO_REGION,
        }
    }

    /// Groups rows by position from now on (`Some`): rows already placed
    /// move at the next [`regroup`](Self::regroup), which then reads every
    /// page. `None` moves every row to region 0 now.
    pub fn set_grid(&mut self, grid: Option<RegionGrid>) {
        let had = self.grid.is_some();
        self.grid = grid.map(|g| RegionGrid { seen: None, ..g });
        if had && self.grid.is_none() {
            // Without a grid every row is in region 0.
            let mut moves = core::mem::take(&mut self.moves);
            moves.clear();
            for table in self.tables.iter().filter(|t| t.meta.region != NO_REGION) {
                for p in 0..table.pages() {
                    moves.extend(table.entities(p).iter().map(|&id| (id, NO_REGION)));
                }
            }
            moves.sort_unstable_by_key(|&(id, _)| (id.index(), id.generation()));
            for &(id, _) in &moves {
                self.move_to_region(id, NO_REGION);
            }
            self.moves = moves;
        }
    }

    pub fn grid(&self) -> Option<RegionGrid> {
        self.grid
    }

    /// Moves each entity that left its region's cell by more than the
    /// margin to the region it is in, in id order, reading only the pages
    /// of the position written since the last regroup. Returns the moves.
    pub fn regroup(&mut self) -> u32 {
        let Some(grid) = self.grid else {
            return 0;
        };
        let mut moves = core::mem::take(&mut self.moves);
        moves.clear();
        for table in self.tables.iter() {
            let source = grid.source(|c| table.meta.has(c));
            let Some(column) = source.and_then(|c| table.meta.column(c)) else {
                continue;
            };
            let size = table.meta.columns[column].1 as usize;
            for p in 0..table.pages() {
                let page = table.column_page(column, p);
                if grid.seen.is_some_and(|seen| page.stamp() < seen) {
                    continue;
                }
                let ids = table.entities(p);
                for (r, &id) in ids.iter().enumerate() {
                    // SAFETY: row `r` of the page is a record of the grid's
                    // component.
                    let (x, z) = unsafe { grid_point(&grid, page.ptr().add(r * size)) };
                    if grid.stays(table.meta.region, x, z) {
                        continue;
                    }
                    let to = grid.region_of(x, z);
                    if to != table.meta.region {
                        moves.push((id, to));
                    }
                }
            }
        }
        moves.sort_unstable_by_key(|&(id, _)| (id.index(), id.generation()));
        for &(id, region) in &moves {
            self.move_to_region(id, region);
        }
        let n = moves.len() as u32;
        self.moves = moves;
        if let Some(g) = &mut self.grid {
            g.seen = Some(self.stamp);
        }
        n
    }

    /// Moves `id`'s row to the table of its components in `region`.
    pub fn move_to_region(&mut self, id: EntityId, region: u32) -> bool {
        let Some(at) = self.at(id) else {
            return false;
        };
        let from = &self.tables[at.table as usize].meta;
        if from.region == region {
            return true;
        }
        self.set.clear();
        self.set.extend_from_slice(&from.components);
        let to = self.table_for_set(region);
        self.move_entity(id, at, to);
        true
    }

    /// The region `id`'s row is in.
    pub fn region_of(&self, id: EntityId) -> Option<u32> {
        let at = self.at(id)?;
        Some(self.tables[at.table as usize].meta.region)
    }

    /// The table an entity of `from` moves to on gaining (`add`) or losing
    /// `component`.
    fn edge(&mut self, from: u32, component: ComponentId, add: bool) -> u32 {
        if let Some(&t) = self.index.edges.get(&(from, component, add)) {
            return t;
        }
        let meta = &self.tables[from as usize].meta;
        // An entity that loses its position has no region.
        let region = match self.grid {
            Some(grid) if !add && component == grid.component => NO_REGION,
            _ => meta.region,
        };
        self.set.clear();
        self.set
            .extend(meta.components.iter().copied().filter(|&c| c != component));
        if add {
            let at = self.set.partition_point(|&c| c < component);
            self.set.insert(at, component);
        }
        let t = self.table_for_set(region);
        Arc::make_mut(&mut self.index)
            .edges
            .insert((from, component, add), t);
        t
    }

    // Commits.

    /// Applies each writer's commands, writer by writer in slice order and
    /// each writer's in its order, and returns how many named no live
    /// entity. Each writer's pending ids resolve to its spawns; afterwards
    /// [`Commands::spawned`] holds them.
    pub fn commit<'a>(&mut self, writers: impl IntoIterator<Item = &'a mut Commands>) -> u32 {
        // SAFETY: `&mut self`: no query runs.
        unsafe { self.settle_writes() };
        let mut skipped = 0;
        for w in writers {
            w.register_unregistered(&mut self.registry);
            w.spawned.clear();
            for i in 0..w.ops.len() {
                let ok = match w.ops[i] {
                    Op::Spawn {
                        from,
                        to,
                        reserved,
                        template,
                    } => {
                        for k in from..to {
                            let (c, at) = w.parts[k as usize];
                            w.resolve_fields(c, at);
                        }
                        if template != super::command::NONE {
                            let base = w.bytes.as_ptr().cast::<u8>();
                            let parts = &w.parts[from as usize..to as usize];
                            self.scratch.clear();
                            // SAFETY: each part's record lies in the buffer.
                            self.scratch.extend(
                                parts
                                    .iter()
                                    .map(|&(c, a)| (c, unsafe { base.add(a as usize) })),
                            );
                            let reserved = (reserved != NOBODY).then_some(reserved);
                            let id = self.spawn_template(&w.templates[template as usize], reserved);
                            if reserved.is_none() {
                                w.spawned.push(id);
                            }
                            continue;
                        }
                        self.scratch.clear();
                        let base = w.bytes.as_ptr().cast::<u8>();
                        let parts = &w.parts[from as usize..to as usize];
                        // SAFETY: each part's record lies in the buffer.
                        let at = |at: u32| unsafe { base.add(at as usize) };
                        self.scratch.extend(parts.iter().map(|&(c, a)| (c, at(a))));
                        match reserved {
                            NOBODY => {
                                let id = self.spawn_scratch();
                                w.spawned.push(id);
                            }
                            id => {
                                self.spawn_scratch_at(Some(id));
                            }
                        }
                        true
                    }
                    Op::Despawn(id) => self.despawn(w.resolve(id)),
                    Op::Insert { id, component, at } => {
                        let id = w.resolve(id);
                        w.resolve_fields(component, at);
                        // SAFETY: the buffer holds a record of `component` at `at`.
                        id != NOBODY
                            && unsafe {
                                self.insert_ptr(
                                    id,
                                    component,
                                    w.bytes.as_ptr().cast::<u8>().add(at as usize),
                                )
                            }
                    }
                    Op::Remove { id, component } => self.remove_component(w.resolve(id), component),
                };
                skipped += u32::from(!ok);
            }
            w.clear();
            w.registry = self.registry.clone();
        }
        skipped
    }

    // Reads and writes in place.

    pub fn has<T: Component>(&self, id: EntityId) -> bool {
        self.component::<T>()
            .is_some_and(|c| self.has_component(id, c))
    }

    pub fn has_component(&self, id: EntityId, c: ComponentId) -> bool {
        self.at(id)
            .is_some_and(|at| self.tables[at.table as usize].meta.has(c))
    }

    /// `id`'s `T`.
    pub fn get<T: Component>(&self, id: EntityId) -> Option<&T> {
        self.get_of(self.component::<T>()?, id)
    }

    /// [`get`](Self::get) with `T`'s id, `c`, known: no type lookup.
    pub(crate) fn get_of<T: Component>(&self, c: ComponentId, id: EntityId) -> Option<&T> {
        debug_assert_eq!(&*self.registry.layout(c).name, T::NAME);
        let at = self.at(id)?;
        let table = &self.tables[at.table as usize];
        if !table.meta.has(c) {
            return None;
        }
        Some(match table.meta.column(c) {
            // SAFETY: the row is a written record of `T`, aligned.
            Some(column) => unsafe { &*table.row_ptr(column, at.row).cast::<T>() },
            // SAFETY: a marker is zero-sized; any aligned pointer is one.
            None => unsafe { &*core::ptr::NonNull::<T>::dangling().as_ptr() },
        })
    }

    /// `id`'s `T` for a write in place, stamping its page; a tracked
    /// component's row is stamped when the guard drops, if its value changed.
    pub fn get_mut<T: Component>(&mut self, id: EntityId) -> Option<Mut<'_, T>> {
        let c = self.component::<T>()?;
        self.get_mut_of(c, id)
    }

    /// [`get_mut`](Self::get_mut) with `T`'s id, `c`, known: no type lookup.
    pub(crate) fn get_mut_of<T: Component>(
        &mut self,
        c: ComponentId,
        id: EntityId,
    ) -> Option<Mut<'_, T>> {
        debug_assert_eq!(&*self.registry.layout(c).name, T::NAME);
        let at = self.at(id)?;
        let stamp = self.stamp;
        let table = &mut self.tables[at.table as usize];
        if !table.meta.has(c) {
            return None;
        }
        let Some(column) = table.meta.column(c) else {
            return Some(Mut {
                value: core::ptr::NonNull::<T>::dangling().as_ptr(),
                old: None,
                table: None,
            });
        };
        let value = table.row_ptr_mut(column, at.row, stamp).cast::<T>();
        let tracked = table.is_tracked(column);
        Some(Mut {
            value,
            // SAFETY: the row is a written record of `T`.
            old: tracked.then(|| unsafe { value.read() }),
            table: tracked.then_some((table, column, at.row, stamp, self.registry.layout(c))),
        })
    }

    /// Copies `id`'s `component` into `out`, padding as zeros; false if `id`
    /// lacks it.
    pub fn read_record(&self, id: EntityId, c: ComponentId, out: &mut [u8]) -> bool {
        let Some(at) = self.at(id) else {
            return false;
        };
        let table = &self.tables[at.table as usize];
        if !table.meta.has(c) {
            return false;
        }
        let layout = self.registry.layout(c);
        assert_eq!(
            out.len(),
            layout.size as usize,
            "a record of `{}`",
            layout.name
        );
        if let Some(column) = table.meta.column(c) {
            // SAFETY: the row is a written record of the layout.
            unsafe { copy_fields(layout, table.row_ptr(column, at.row), out) };
        } else {
            out.fill(0);
        }
        true
    }

    /// Field `field` of `id`'s `component`, if it is an `F`.
    pub fn field<F: FieldType>(&self, id: EntityId, c: ComponentId, field: usize) -> Option<F> {
        let f = self.registry.layout(c).fields.get(field)?;
        if f.kind != F::KIND {
            return None;
        }
        let at = self.at(id)?;
        let table = &self.tables[at.table as usize];
        let column = table.meta.column(c)?;
        // SAFETY: the field is a written `F`, aligned for its kind.
        Some(unsafe {
            table
                .row_ptr(column, at.row)
                .add(f.offset as usize)
                .cast::<F>()
                .read()
        })
    }

    /// Sets field `field` of `id`'s `component`, if it is an `F`; false if
    /// not, or `id` lacks the component.
    pub fn set_field<F: FieldType>(
        &mut self,
        id: EntityId,
        c: ComponentId,
        field: usize,
        value: F,
    ) -> bool {
        let Some(f) = self.registry.layout(c).fields.get(field) else {
            return false;
        };
        if f.kind != F::KIND {
            return false;
        }
        let offset = f.offset as usize;
        let Some(at) = self.at(id) else {
            return false;
        };
        let stamp = self.stamp;
        let table = &mut self.tables[at.table as usize];
        let Some(column) = table.meta.column(c) else {
            return false;
        };
        if table.is_tracked(column) {
            // SAFETY: the field is a written `F`, aligned for its kind.
            let old = unsafe { table.row_ptr(column, at.row).add(offset).cast::<F>().read() };
            if bytes_of_field(&old) == bytes_of_field(&value) {
                return true;
            }
            table.mark(column, at.row, stamp);
        }
        // SAFETY: the field is an `F`, aligned for its kind.
        unsafe {
            table
                .row_ptr_mut(column, at.row, stamp)
                .add(offset)
                .cast::<F>()
                .write(value)
        };
        true
    }

    // Tables and pages.

    /// A mark of table `t`'s region that stays while nothing writes it:
    /// whoever mirrors the table may keep what it read.
    /// The identity of the last table, 0 without one: with the count, what
    /// a cache of table indices checks the tables it saw are these.
    pub(crate) fn last_table_uid(&self, seen: usize) -> u64 {
        match seen.checked_sub(1) {
            Some(t) if t < self.tables.len() => self.tables[t].uid,
            _ => 0,
        }
    }

    pub(crate) fn table_written(&self, t: TableId) -> u64 {
        self.tables.written(t.0 as usize)
    }

    /// Table `t` for a query's writes through `&Store`: its region's node
    /// becomes the store's own the first time in a phase.
    pub(crate) fn table_for_write(&self, t: TableId) -> &Table {
        self.tables.for_write(t.0 as usize)
    }

    /// Ends a phase's writes through `&Store`.
    pub(crate) fn close_writes(&mut self) {
        self.tables.close();
    }

    /// The tables holding every component of `all` and none of `none`, in
    /// query order: by component set (by their sorted component ids), then
    /// by region.
    pub fn matching<'a>(
        &'a self,
        all: &'a [ComponentId],
        none: &'a [ComponentId],
    ) -> impl Iterator<Item = TableId> + 'a {
        self.index
            .sets()
            .filter(move |regions| {
                let Some(&t) = regions.values().next() else {
                    return false;
                };
                let m = &self.tables[t as usize].meta;
                all.iter().all(|&c| m.has(c)) && !none.iter().any(|&c| m.has(c))
            })
            .flat_map(|regions| regions.values().map(|&t| TableId(t)))
    }

    pub fn tables(&self) -> usize {
        self.tables.len()
    }

    /// The regions some table of which holds rows, ascending.
    pub fn regions_with_rows(&self) -> impl Iterator<Item = u32> + '_ {
        self.index
            .by_region
            .iter()
            .filter(|(_, ts)| ts.iter().any(|&t| self.tables[t as usize].len() > 0))
            .map(|(&r, _)| r)
    }

    /// Its tables and how markers split them (`game.tables`): a table is
    /// sparse when it holds rows but fills less than a page, and markers
    /// split rows when tables differing only in markers are many and mostly
    /// sparse — each such table pays its own pages, columns and iteration
    /// step for the few rows it holds. A gameplay flag belongs in `Tags`.
    pub fn table_stats(&self) -> TableStats {
        let mut stats = TableStats {
            tables: self.tables.len(),
            sparse: 0,
            split: Vec::new(),
            split_sparse: 0,
        };
        let marker = |c: &ComponentId| self.registry.layout(*c).size == 0;
        // By region and data components: the tables, the sparse ones, the
        // markers splitting them.
        type Group = (usize, usize, Vec<ComponentId>);
        let mut groups: BTreeMap<(u32, Vec<ComponentId>), Group> = BTreeMap::new();
        for table in self.tables.iter() {
            let sparse = table.len() > 0 && table.len() < table.rows_per_page();
            stats.sparse += usize::from(sparse);
            let m = &table.meta.components;
            let data: Vec<ComponentId> = m.iter().copied().filter(|c| !marker(c)).collect();
            let group = groups.entry((table.meta.region, data)).or_default();
            group.0 += 1;
            group.1 += usize::from(sparse);
            for c in m.iter().copied().filter(marker) {
                if !group.2.contains(&c) {
                    group.2.push(c);
                }
            }
        }
        for (_, (tables, sparse, markers)) in groups {
            if tables >= SPLIT_TABLES && sparse * 2 >= tables {
                stats.split_sparse += sparse;
                for c in markers {
                    let name = self.registry.layout(c).name.clone();
                    if !stats.split.contains(&name) {
                        stats.split.push(name);
                    }
                }
            }
        }
        stats.split.sort();
        stats
    }

    pub fn table(&self, t: TableId) -> TableView<'_> {
        TableView {
            table: &self.tables[t.0 as usize],
            registry: &self.registry,
        }
    }

    /// Page `p` of table `t`'s `T` column for a write in place, stamping it.
    /// None for a tracked component, whose writes are compared row by row
    /// ([`get_mut`](Self::get_mut), [`each_mut`](Self::each_mut)).
    pub fn column_mut<T: Component>(&mut self, t: TableId, p: usize) -> Option<&mut [T]> {
        let c = self.component::<T>()?;
        self.column_mut_of(c, t, p)
    }

    /// [`column_mut`](Self::column_mut) with `T`'s id, `c`, known: no type
    /// lookup.
    pub(crate) fn column_mut_of<T: Component>(
        &mut self,
        c: ComponentId,
        t: TableId,
        p: usize,
    ) -> Option<&mut [T]> {
        debug_assert_eq!(&*self.registry.layout(c).name, T::NAME);
        let stamp = self.stamp;
        let table = &mut self.tables[t.0 as usize];
        let column = table.meta.column(c)?;
        if table.is_tracked(column) {
            return None;
        }
        let len = table.page_len(p);
        let mut page = table.column_page_mut(column, p, stamp);
        // SAFETY: the page's first `len` rows are written records of `T`.
        Some(unsafe { core::slice::from_raw_parts_mut(page.ptr_mut().cast::<T>(), len) })
    }

    /// Every page holding a `T`, in query order: its entities and their
    /// `T`s, side by side. The fast read path: a reduction over the slices
    /// can keep several accumulators in a fixed shape.
    pub fn pages<T: Component>(&self) -> impl Iterator<Item = (&[EntityId], &[T])> {
        let c = self.component::<T>();
        let tables = self
            .index
            .sets()
            .flat_map(|regions| regions.values())
            .map(|&t| &self.tables[t as usize])
            .filter(move |t| c.is_some_and(|c| t.meta.column(c).is_some()));
        tables.flat_map(move |table| {
            let column = c.and_then(|c| table.meta.column(c)).expect("a column");
            (0..table.pages()).map(move |p| {
                let page = table.column_page(column, p);
                // SAFETY: the page's first rows are written records of `T`.
                let values = unsafe {
                    core::slice::from_raw_parts(page.ptr().cast::<T>(), table.page_len(p))
                };
                (table.entities(p), values)
            })
        })
    }

    /// Calls `f` with every entity holding a `T`, in query order.
    pub fn each<T: Component>(&self, mut f: impl FnMut(EntityId, &T)) {
        let Some(c) = self.component::<T>() else {
            return;
        };
        for regions in self.index.sets() {
            let Some(&first) = regions.values().next() else {
                continue;
            };
            let Some(column) = self.tables[first as usize].meta.column(c) else {
                continue;
            };
            for &t in regions.values() {
                let table = &self.tables[t as usize];
                for p in 0..table.pages() {
                    let page = table.column_page(column, p);
                    let len = table.page_len(p);
                    // SAFETY: the page's first `len` rows are written
                    // records of `T`.
                    let values =
                        unsafe { core::slice::from_raw_parts(page.ptr().cast::<T>(), len) };
                    for (&id, value) in table.entities(p).iter().zip(values) {
                        f(id, value);
                    }
                }
            }
        }
    }

    /// Calls `f` with every entity holding a `T` for a write in place,
    /// stamping every page, and for a tracked component the rows whose value
    /// changed.
    pub fn each_mut<T: Component>(&mut self, mut f: impl FnMut(EntityId, &mut T)) {
        let Some(c) = self.component::<T>() else {
            return;
        };
        let stamp = self.stamp;
        let index = Arc::clone(&self.index);
        for &t in index.sets().flat_map(|regions| regions.values()) {
            let table = &mut self.tables[t as usize];
            let Some(column) = table.meta.column(c) else {
                continue;
            };
            let layout = self.registry.layout(c);
            for p in 0..table.pages() {
                let len = table.page_len(p);
                let (ids, mut page, stamps) = table.page_parts(column, p, stamp);
                // SAFETY: the page's first `len` rows are written records of `T`.
                let values =
                    unsafe { core::slice::from_raw_parts_mut(page.ptr_mut().cast::<T>(), len) };
                match stamps {
                    None => {
                        for (&id, value) in ids.iter().zip(values) {
                            f(id, value);
                        }
                    }
                    Some(mut stamps) => {
                        let stamps = stamps.ptr_mut().cast::<Stamp>();
                        for (r, (&id, value)) in ids.iter().zip(values).enumerate() {
                            let old = *value;
                            f(id, value);
                            // SAFETY: both are records of `T`; row `r`'s
                            // stamp is in the page.
                            unsafe {
                                if !same_fields(
                                    layout,
                                    (&raw const old).cast(),
                                    (&raw const *value).cast(),
                                ) {
                                    stamps.add(r).write(stamp);
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// Gives component `c` row stamps, so [`each_changed`](Self::each_changed)
    /// is exact for it. Rows written before have their page's stamp.
    pub fn track(&mut self, c: ComponentId) {
        if self.registry.is_tracked(c) {
            return;
        }
        Arc::make_mut(&mut self.registry).track(c);
        for t in 0..self.tables.len() {
            if let Some(column) = self.tables[t].meta.column(c) {
                self.tables[t].track(&self.pool, column);
            }
        }
    }

    /// How many pages this world took from the allocator, and how many it
    /// reused from its pool.
    pub fn page_counters(&self) -> (u64, u64) {
        self.pool.counters()
    }

    pub fn is_tracked(&self, c: ComponentId) -> bool {
        self.registry.is_tracked(c)
    }

    /// Calls `f` with every entity whose tracked `T` changed value after
    /// `since`, in query order. Pages written no later than `since` are
    /// skipped whole.
    pub fn each_changed<T: Component>(&self, since: Stamp, mut f: impl FnMut(EntityId, &T)) {
        let Some(c) = self.component::<T>() else {
            return;
        };
        assert!(self.is_tracked(c), "`{}` is not tracked", T::NAME);
        for t in self.matching(&[c], &[]) {
            let table = self.table(t);
            for p in 0..table.pages() {
                if table.stamp(c, p).is_none_or(|s| s <= since) {
                    continue;
                }
                let stamps = table.row_stamps(c, p).expect("tracked");
                let values = table.column::<T>(p).expect("a column");
                for ((&id, value), &s) in table.entities(p).iter().zip(values).zip(stamps) {
                    if s > since {
                        f(id, value);
                    }
                }
            }
        }
    }

    // Resources.

    /// Registers resource `R`, so a restore loads it by name.
    pub fn register_resource<R: Resource>(&mut self) -> ResourceId {
        match self.registry.resource::<R>() {
            Some(id) => id,
            None => Arc::make_mut(&mut self.registry).register_resource::<R>(),
        }
    }

    /// Sets resource `R`.
    pub fn insert_resource<R: Resource>(&mut self, value: R) {
        let id = self.register_resource::<R>();
        let at = id.0 as usize;
        if self.resources.len() <= at {
            self.resources.resize_with(at + 1, Default::default);
        }
        *self.resources[at].get_mut() = Some(ResourceSlot::new(Arc::new(value), self.stamp));
    }

    fn resource_slot<R: Resource>(&self) -> Option<&ResourceSlot> {
        let id = self.registry.resource::<R>()?;
        self.resources.get(id.0 as usize)?.get().as_ref()
    }

    pub fn resource<R: Resource>(&self) -> Option<&R> {
        self.resource_slot::<R>()?.value.downcast_ref()
    }

    /// When resource `R` was last written.
    pub fn resource_stamp<R: Resource>(&self) -> Option<Stamp> {
        Some(self.resource_slot::<R>()?.stamp)
    }

    /// Which write resource `R`'s value is: equal for two stores exactly
    /// when they share that write's value, so a cache of what it says stays
    /// valid while the generation does, across rollbacks and restores.
    pub fn resource_generation<R: Resource>(&self) -> Option<u64> {
        Some(self.resource_slot::<R>()?.generation)
    }

    /// Resource `R` for a write, copied first if another revision shares it.
    pub fn resource_mut<R: Resource>(&mut self) -> Option<&mut R> {
        let id = self.registry.resource::<R>()?;
        let slot = self.resources.get_mut(id.0 as usize)?.get_mut().as_mut()?;
        slot.stamp = self.stamp;
        *slot.hash.get_mut() = 0;
        slot.generation = next_generation();
        if Arc::get_mut(&mut slot.value).is_none() {
            let copy = copy_resource::<R>(&self.resource_spares, id.0 as usize, &slot.value)?;
            let shared = core::mem::replace(&mut slot.value, copy);
            keep_resource(&self.resource_spares, id.0 as usize, shared);
        }
        Arc::get_mut(&mut slot.value)?.downcast_mut()
    }

    pub fn remove_resource<R: Resource>(&mut self) -> bool {
        let Some(id) = self.registry.resource::<R>() else {
            return false;
        };
        self.resources
            .get_mut(id.0 as usize)
            .and_then(|c| c.get_mut().take())
            .is_some()
    }

    // Events.

    /// Sends `event`, stamped with the current stamp.
    pub fn send<E: Component>(&mut self, event: E) {
        let e = self.register_event::<E>().unwrap_or_else(|e| panic!("{e}"));
        let dst = self.events[e.0 as usize]
            .get_mut()
            .push(&self.pool, self.stamp);
        // SAFETY: room for a record of `E`, aligned.
        unsafe { dst.cast::<E>().write(event) };
    }

    /// Sends the record `bytes` of event type `e`.
    pub fn send_record(&mut self, e: EventId, bytes: &[u8]) -> Result<(), InvalidRecord> {
        if !valid_record(self.registry.event_layout(e), bytes) {
            return Err(InvalidRecord(ComponentId(e.0)));
        }
        let dst = self.events[e.0 as usize]
            .get_mut()
            .push(&self.pool, self.stamp);
        // SAFETY: room for the record.
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len()) };
        Ok(())
    }

    /// The `E`s sent after `after`, oldest first, with their stamps.
    pub fn read<E: Component>(&self, after: Stamp) -> impl Iterator<Item = (Stamp, &E)> {
        let queue = self
            .registry
            .event::<E>()
            .map(|e| self.events[e.0 as usize].get());
        queue.into_iter().flat_map(move |q| {
            // SAFETY: each record is a written `E`, aligned.
            q.since(after).map(|(s, p)| (s, unsafe { &*p.cast::<E>() }))
        })
    }

    pub fn event_named(&self, name: &str) -> Option<EventId> {
        self.registry.event_named(name)
    }

    pub fn event_layout(&self, e: EventId) -> &Layout {
        self.registry.event_layout(e)
    }

    /// Calls `f` with each record of event type `e` sent after `after`,
    /// oldest first, and its stamp; the record is copied into `scratch`,
    /// padding as zeros.
    pub fn read_events(
        &self,
        e: EventId,
        after: Stamp,
        scratch: &mut Vec<u8>,
        mut f: impl FnMut(Stamp, &[u8]),
    ) {
        let layout = self.registry.event_layout(e);
        scratch.resize(layout.size as usize, 0);
        for (s, p) in self.events[e.0 as usize].get().since(after) {
            // SAFETY: a written record of the event's layout.
            unsafe { copy_fields(layout, p, scratch) };
            f(s, scratch);
        }
    }

    /// The events of type `e` kept.
    pub fn events_kept(&self, e: EventId) -> usize {
        self.events[e.0 as usize].get().len()
    }

    /// Drops the event pages wholly sent before `before`: what every reader
    /// has read.
    pub fn drop_events_before(&mut self, before: Stamp) {
        for q in &mut self.events {
            q.get_mut().drop_before(before);
        }
    }

    // Revisions.

    /// The content hash of the revision: every slot, table, page's
    /// canonical bytes, saved resource and kept event, in fixed order, and
    /// none of their stamps — revisions holding the same content hash
    /// alike, whatever was copied, given back or restamped. A page's hash is
    /// cached in it, so after a tick only the pages it wrote are hashed
    /// again.
    pub fn hash(&self) -> u64 {
        self.hash_with(&mut Vec::new())
    }

    /// [`hash`](Self::hash) with the caller's scratch buffer, which keeps
    /// its capacity across calls.
    pub fn hash_with(&self, scratch: &mut Vec<u8>) -> u64 {
        let mut h = Hasher::new(0x5649_534f_5354_4f52);
        self.directory.hash(&mut h);
        // Region by region, each holding rows: what tables were made and
        // emptied is no part of the content.
        let mut regions = Lanes::new(0x52_4547_494f_4e53);
        self.tables.each_region_hash(
            // A dropped region's idle tables hold no rows.
            |region| {
                let tables = self.index.by_region.get(&region)?;
                self.region_hash(region, tables.iter(), scratch)
            },
            |hash| regions.push(hash),
        );
        h.word(regions.finish());
        for (r, slot) in self.resources.iter().enumerate() {
            let Some(slot) = slot.get() else { continue };
            let cached = slot.hash.load(Ordering::Relaxed);
            let hash = if cached != 0 {
                cached
            } else {
                let info = self.registry.resources[r];
                scratch.clear();
                let digest = (info.digest)(&*slot.value);
                let hash = match digest {
                    Some(d) => {
                        let mut rh = Hasher::new(1);
                        rh.bytes(info.name.as_bytes());
                        rh.word(d);
                        rh.finish().max(UNSAVED + 1)
                    }
                    None => match (info.save)(&*slot.value, scratch) {
                        true => {
                            let mut rh = Hasher::new(0);
                            rh.bytes(info.name.as_bytes());
                            rh.bytes(scratch);
                            rh.finish().max(UNSAVED + 1)
                        }
                        false => UNSAVED,
                    },
                };
                slot.hash.store(hash, Ordering::Relaxed);
                hash
            };
            if hash != UNSAVED {
                h.word(hash);
            }
        }
        h.word(self.events.len() as u64);
        for (e, q) in self.events.iter().enumerate() {
            q.get().hash(
                self.registry.event_layout(EventId(e as u32)),
                &mut h,
                scratch,
            );
        }
        h.finish()
    }

    /// The hash of `region`, of `tables` by their sets' places: the region
    /// and each table holding rows, its set, length and columns. `None`
    /// when none holds rows.
    fn region_hash<'t>(
        &self,
        region: u32,
        tables: impl Iterator<Item = &'t u32>,
        scratch: &mut Vec<u8>,
    ) -> Option<u64> {
        let mut h = Hasher::new(0x5245_4749_4f4e ^ u64::from(region) << 16);
        let mut any = false;
        for &t in tables {
            let table = &self.tables[t as usize];
            if table.len() == 0 {
                continue;
            }
            any = true;
            h.word(table.meta.components.len() as u64);
            for &c in &table.meta.components {
                h.bytes(self.registry.layout(c).name.as_bytes());
            }
            h.word(u64::from(table.len()));
            let rows = |p| table.page_len(p);
            h.word(column_hash(table.entity_pages(), rows, words_hash));
            for (column, &(c, _)) in table.meta.columns.iter().enumerate() {
                let layout = self.registry.layout(c);
                let (pages, _) = table.column_pages(column);
                h.word(column_hash(pages, rows, |page, n| {
                    page_hash(page, layout, n, scratch)
                }));
            }
        }
        any.then(|| h.finish())
    }

    /// The content hash with every stamp: each page's, each row's, each
    /// saved resource's and each kept event's. Two runs whose content
    /// hashes agree but whose stamps differ will see different `changed()`
    /// rows; this tells them apart, to find where. For tools: it hashes the
    /// stamps afresh each call.
    pub fn full_hash(&self) -> u64 {
        let mut scratch = Vec::new();
        let mut h = Hasher::new(self.hash_with(&mut scratch));
        let page_stamps = |h: &mut Hasher, pages: &PageVec| {
            h.word(pages.len() as u64);
            for page in pages.iter() {
                h.word(page.stamp().0);
            }
        };
        let tables = self.index.by_region.values().flat_map(|t| t.iter());
        for table in tables.map(|&t| &self.tables[t as usize]) {
            if table.len() == 0 {
                continue;
            }
            page_stamps(&mut h, table.entity_pages());
            let rows = |p| table.page_len(p);
            for column in 0..table.meta.columns.len() {
                let (pages, stamps) = table.column_pages(column);
                page_stamps(&mut h, pages);
                if let Some(stamps) = stamps {
                    h.word(column_hash(stamps, rows, words_hash));
                }
            }
        }
        for slot in self.resources.iter().filter_map(|s| s.get().as_ref()) {
            if slot.hash.load(Ordering::Relaxed) != UNSAVED {
                h.word(slot.stamp.0);
            }
        }
        for q in &self.events {
            q.get().hash_stamps(&mut h);
        }
        h.finish()
    }

    /// The bytes of its pages that `newer`, a later revision of the same
    /// world, does not share: what dropping this revision would free while
    /// `newer` is kept. Pages are never written once shared, so over a run of
    /// revisions the sum of each one's against the next is what they hold
    /// beyond the newest. Resources are shared values and not counted.
    pub fn unshared_bytes(&self, newer: &Store) -> usize {
        let mut bytes = self.directory.unshared_bytes(&newer.directory);
        for (t, table) in self.tables.iter().enumerate() {
            bytes += table.unshared_bytes(newer.tables.get(t));
        }
        for (e, q) in self.events.iter().enumerate() {
            let theirs = newer.events.get(e).map(|q| &q.get().pages);
            bytes += q
                .get()
                .pages
                .iter()
                .filter(|p| theirs.is_none_or(|t| !t.iter().any(|q| q.ptr_eq(p))))
                .map(PageRef::bytes)
                .sum::<usize>();
        }
        bytes
    }

    /// What its pages did, counted over every revision of the world.
    pub fn page_counts(&self) -> super::page::PageCounts {
        self.pool.page_counts()
    }

    /// Gives back each page of a tracked column a query took for a write
    /// whose rows all came out unchanged: the page it was if the write
    /// copied it, or its old stamp. A system that touches every row and
    /// changes few then leaves the rest shared with the revisions holding
    /// them. Only the tables a query wrote are visited.
    ///
    /// # Safety
    ///
    /// No query of the store runs.
    pub(crate) unsafe fn settle_writes(&self) {
        self.tables.each_opened(|table| {
            // SAFETY: the caller's.
            unsafe { table.settle() };
        });
    }

    /// The bytes of all its pages.
    pub fn bytes(&self) -> usize {
        let mut bytes = self.directory.unshared_bytes(&Directory::default());
        for table in self.tables.iter() {
            bytes += table.unshared_bytes(None);
        }
        bytes
    }

    /// How many of its pages `other` shares, and how many it has: what a
    /// revision costs is the pages it does not share.
    pub fn shared_pages(&self, other: &Store) -> (usize, usize) {
        let mut shared = 0;
        let mut total = 0;
        for (t, table) in self.tables.iter().enumerate() {
            total += table.all_pages().count();
            if let Some(theirs) = other.tables.get(t) {
                shared += table
                    .all_pages()
                    .zip(theirs.all_pages())
                    .filter(|(a, b)| a.ptr_eq(b))
                    .count();
            }
        }
        (shared, total)
    }
}

/// A table of a store, read page by page.
#[derive(Clone, Copy)]
pub struct TableView<'a> {
    table: &'a Table,
    registry: &'a Registry,
}

impl<'a> TableView<'a> {
    /// Its rows.
    pub fn len(&self) -> usize {
        self.table.len() as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Its components, sorted.
    pub fn components(&self) -> &'a [ComponentId] {
        &self.table.meta.components
    }

    pub fn has(&self, c: ComponentId) -> bool {
        self.table.meta.has(c)
    }

    /// The region its rows are in.
    pub fn region(&self) -> u32 {
        self.table.meta.region
    }

    /// Where its rows are new from for a reader that last looked at
    /// `since` (`None`: all of them): from the start when rows whose stamps
    /// are older arrived since, spliced in from an image.
    pub fn new_since(&self, since: Option<Stamp>) -> Option<Stamp> {
        since.filter(|&s| self.table.arrived <= s)
    }

    /// The rows a page holds when full: `R`.
    pub fn rows_per_page(&self) -> usize {
        self.table.rows_per_page() as usize
    }

    pub fn pages(&self) -> usize {
        self.table.pages()
    }

    pub fn page_len(&self, p: usize) -> usize {
        self.table.page_len(p)
    }

    /// The entities of page `p`, in row order.
    pub fn entities(&self, p: usize) -> &'a [EntityId] {
        self.table.entities(p)
    }

    /// Page `p` of its `T` column.
    pub fn column<T: Component>(&self, p: usize) -> Option<&'a [T]> {
        self.column_of(self.registry.component::<T>()?, p)
    }

    /// [`column`](Self::column) with `T`'s id, `c`, known: no type lookup.
    pub(crate) fn column_of<T: Component>(&self, c: ComponentId, p: usize) -> Option<&'a [T]> {
        debug_assert_eq!(&*self.registry.layout(c).name, T::NAME);
        let column = self.table.meta.column(c)?;
        let page = self.table.column_page(column, p);
        // SAFETY: the page's first rows are written records of `T`.
        Some(unsafe { core::slice::from_raw_parts(page.ptr().cast::<T>(), self.table.page_len(p)) })
    }

    /// Copies the record of `c` in row `r` of page `p` into `out`, padding
    /// as zeros; false for a marker or a component the table lacks.
    pub fn read_record(&self, c: ComponentId, p: usize, r: usize, out: &mut [u8]) -> bool {
        let Some(column) = self.table.meta.column(c) else {
            return false;
        };
        let layout = self.registry.layout(c);
        assert!(r < self.table.page_len(p) && out.len() == layout.size as usize);
        let page = self.table.column_page(column, p);
        // SAFETY: row `r` of the page is a written record of the layout.
        unsafe { copy_fields(layout, page.ptr().add(r * layout.size as usize), out) };
        true
    }

    /// When page `p` of `c`'s column was last written; for a marker, when
    /// its rows were.
    pub fn stamp(&self, c: ComponentId, p: usize) -> Option<Stamp> {
        if !self.table.meta.has(c) {
            return None;
        }
        Some(match self.table.meta.column(c) {
            Some(column) => self.table.column_page(column, p).stamp(),
            None => self.table.entity_page(p).stamp(),
        })
    }

    /// The row stamps of page `p` of a tracked `c`: when each row's value
    /// last changed.
    pub fn row_stamps(&self, c: ComponentId, p: usize) -> Option<&'a [Stamp]> {
        self.table.row_stamps(self.table.meta.column(c)?, p)
    }

    /// When page `p`'s rows last changed: an entity came, left or moved.
    pub fn rows_stamp(&self, p: usize) -> Stamp {
        self.table.entity_page(p).stamp()
    }

    /// Whether `other`, the same table in another revision, holds page `p`
    /// with the same rows: the very same page of entities.
    pub fn same_rows(&self, other: &TableView<'_>, p: usize) -> bool {
        p < other.pages()
            && self.page_len(p) == other.page_len(p)
            && self.table.entity_page(p).ptr_eq(other.table.entity_page(p))
    }

    /// Whether `other`, the same table in another revision, holds page `p`
    /// of `c`'s column unchanged: the very same page.
    pub fn same_column(&self, other: &TableView<'_>, c: ComponentId, p: usize) -> bool {
        match (self.table.meta.column(c), other.table.meta.column(c)) {
            (Some(a), Some(b)) => {
                p < other.pages()
                    && other.table.col(b).pages.len() > p
                    && self
                        .table
                        .column_page(a, p)
                        .ptr_eq(other.table.column_page(b, p))
            }
            _ => false,
        }
    }
}

/// Copies the fields of the record of `layout` at `src` into `out`, its
/// padding as zeros.
///
/// # Safety
///
/// `src` is a record of `layout` whose fields are written; `out` is as
/// long as the record.
pub(crate) unsafe fn copy_fields(layout: &Layout, src: *const u8, out: &mut [u8]) {
    out.fill(0);
    for f in &layout.fields {
        let (at, n) = (f.offset as usize, f.kind.size() as usize);
        // SAFETY: the field's bytes are written and lie in both records.
        unsafe { core::ptr::copy_nonoverlapping(src.add(at), out[at..at + n].as_mut_ptr(), n) };
    }
}

/// The bytes of a field value, for comparing.
fn bytes_of_field<F: FieldType>(value: &F) -> &[u8] {
    // SAFETY: field types are plain scalars and vectors of them, without
    // padding (`bool` is one initialized byte).
    unsafe {
        core::slice::from_raw_parts((value as *const F).cast::<u8>(), core::mem::size_of::<F>())
    }
}

/// A component borrowed for a write. For a tracked component it keeps the
/// old value and stamps the row on drop if the value changed.
pub struct Mut<'a, T: Component> {
    value: *mut T,
    old: Option<T>,
    table: Option<(&'a mut Table, usize, u32, Stamp, &'a Layout)>,
}

impl<T: Component> core::ops::Deref for Mut<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: the row is a written `T` this guard borrows.
        unsafe { &*self.value }
    }
}

impl<T: Component> core::ops::DerefMut for Mut<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: as above, uniquely.
        unsafe { &mut *self.value }
    }
}

impl<T: Component> Drop for Mut<'_, T> {
    fn drop(&mut self) {
        if let (Some(old), Some((table, column, row, stamp, layout))) =
            (&self.old, self.table.as_mut())
        {
            // SAFETY: both are records of `T`.
            if !unsafe {
                same_fields(
                    layout,
                    (old as *const T).cast(),
                    self.value.cast_const().cast(),
                )
            } {
                table.mark(*column, *row, *stamp);
            }
        }
    }
}

/// The ground-plane point of the position at `record`.
///
/// # Safety
///
/// `record` is a record of `grid`'s component.
unsafe fn grid_point(grid: &RegionGrid, record: *const u8) -> (f32, f32) {
    // SAFETY: the caller's: an `F32` x at `offset`, z eight bytes on.
    unsafe {
        let at = record.add(grid.offset as usize).cast::<f32>();
        (at.read_unaligned(), at.add(2).read_unaligned())
    }
}

/// The region of the position at `record`.
///
/// # Safety
///
/// As [`grid_point`].
unsafe fn grid_region(grid: &RegionGrid, record: *const u8) -> u32 {
    // SAFETY: the caller's.
    let (x, z) = unsafe { grid_point(grid, record) };
    grid.region_of(x, z)
}
