//! Queries: a system's typed view of the entities holding a set of
//! components, iterated table by table and page by page in query order.
//!
//! [`QueryData`] and [`QueryFilter`] are sealed: their methods see the
//! store's tables, which are the crate's own.
#![allow(private_interfaces)]
// The impls spell out the trait's lifetimes.
#![allow(clippy::needless_lifetimes)]

use alloc::vec::Vec;
use core::marker::PhantomData;

use viso_math::Vec3;

use super::access::Access;
use super::param::Run;
use crate::EntityId;
use crate::pool::Pool;
use crate::storage::layout::{Layout, same_fields};
use crate::storage::table::{Table, TableMeta};
use crate::storage::{Activities, Activity, Component, ComponentId, Stamp, Store, TableId};
use crate::world::components::{Placing, meets, within};

mod sealed {
    pub trait Sealed {}
}
use sealed::Sealed;

impl<T: Component> Sealed for &T {}
impl<T: Component> Sealed for &mut T {}
impl Sealed for EntityId {}
impl Sealed for () {}
impl<T> Sealed for With<T> {}
impl Sealed for AllRegions {}
impl<T> Sealed for Without<T> {}
impl<T> Sealed for Changed<T> {}

/// What a query hands out per entity: `&T`, `&mut T` (a [`Mut`]),
/// `EntityId`, and tuples of them.
///
/// # Safety
///
/// `fetch` and `item` touch only what `init` put in the access set: reads
/// of what it reads, writes of what it writes.
pub unsafe trait QueryData: Sealed {
    type State: Send + Sync + 'static;
    /// One page's pointers.
    type Fetch<'w>: Copy;
    type Item<'w>;

    fn init(store: &mut Store, access: &mut Access) -> Self::State;

    fn matches(state: &Self::State, meta: &TableMeta) -> bool;

    /// Page `p` of `table`, for writes at `stamp`.
    ///
    /// # Safety
    ///
    /// The table matches, `p` is one of its pages, and the access is
    /// granted: no one else touches what this writes while the fetch lives.
    unsafe fn fetch<'w>(
        state: &Self::State,
        table: &'w Table,
        p: usize,
        stamp: Stamp,
    ) -> Self::Fetch<'w>;

    /// Row `r` of the fetched page.
    ///
    /// # Safety
    ///
    /// `r` is a row of the page, handed out at most once while its item
    /// lives if the item writes.
    unsafe fn item<'w>(fetch: Self::Fetch<'w>, r: usize) -> Self::Item<'w>;

    /// What `for_each` hands out: plain references, a tracked component's
    /// row compared after the call returns.
    type Raw<'w>;
    /// The values before the call, of the tracked components.
    type Saved: Copy;

    /// # Safety
    ///
    /// As for [`item`](Self::item).
    unsafe fn raw<'w>(fetch: Self::Fetch<'w>, r: usize) -> Self::Raw<'w>;

    /// # Safety
    ///
    /// `r` is a written row of the page.
    unsafe fn save(fetch: Self::Fetch<'_>, r: usize) -> Self::Saved;

    /// Stamps row `r` of each tracked component whose value is no longer
    /// `saved`.
    ///
    /// # Safety
    ///
    /// `saved` is what `save` gave for the row, and no item of it lives.
    unsafe fn settle(fetch: Self::Fetch<'_>, r: usize, saved: Self::Saved);
}

/// Query data that only reads.
///
/// # Safety
///
/// Its items write nothing, so any number may live at once.
pub unsafe trait ReadOnly: QueryData {}

fn component<T: Component>(store: &mut Store) -> ComponentId {
    store.register::<T>().unwrap_or_else(|e| panic!("{e}"))
}

/// A page's records of `T`, or a dangling pointer for a marker.
fn column_ptr(table: &Table, c: ComponentId, p: usize) -> *const u8 {
    match table.meta.column(c) {
        Some(column) => table.column_page(column, p).ptr(),
        None => core::ptr::NonNull::<u8>::dangling().as_ptr(),
    }
}

// SAFETY: reads `T`, which `init` declares.
unsafe impl<T: Component> QueryData for &T {
    type State = ComponentId;
    type Fetch<'w> = *const T;
    type Item<'w> = &'w T;

    fn init(store: &mut Store, access: &mut Access) -> ComponentId {
        let c = component::<T>(store);
        access.read(c);
        c
    }

    fn matches(c: &ComponentId, meta: &TableMeta) -> bool {
        meta.has(*c)
    }

    unsafe fn fetch<'w>(c: &ComponentId, table: &'w Table, p: usize, _: Stamp) -> *const T {
        column_ptr(table, *c, p).cast()
    }

    unsafe fn item<'w>(fetch: *const T, r: usize) -> &'w T {
        // SAFETY: row `r` is a written record of `T` (a marker is
        // zero-sized), and no writer of `T` runs beside this reader.
        unsafe { &*fetch.add(if size_of::<T>() == 0 { 0 } else { r }) }
    }

    type Raw<'w> = &'w T;
    type Saved = ();

    unsafe fn raw<'w>(fetch: *const T, r: usize) -> &'w T {
        // SAFETY: the caller's.
        unsafe { Self::item(fetch, r) }
    }

    unsafe fn save(_: *const T, _: usize) {}

    unsafe fn settle(_: *const T, _: usize, _: ()) {}
}

// SAFETY: `&T` only reads.
unsafe impl<T: Component> ReadOnly for &T {}

/// A page of `T` for writes: its records and, if tracked, row stamps.
pub struct MutFetch<T> {
    values: *mut T,
    stamps: *mut Stamp,
    /// `T`'s layout, in the query's state, which outlives every item.
    layout: *const Layout,
    stamp: Stamp,
}

impl<T> Clone for MutFetch<T> {
    fn clone(&self) -> MutFetch<T> {
        *self
    }
}

impl<T> Copy for MutFetch<T> {}

// SAFETY: writes `T`, which `init` declares.
unsafe impl<T: Component> QueryData for &mut T {
    type State = (ComponentId, Layout);
    type Fetch<'w> = MutFetch<T>;
    type Item<'w> = Mut<'w, T>;

    fn init(store: &mut Store, access: &mut Access) -> (ComponentId, Layout) {
        let c = component::<T>(store);
        access.write(c);
        (c, store.layout(c).clone())
    }

    fn matches((c, _): &(ComponentId, Layout), meta: &TableMeta) -> bool {
        meta.has(*c)
    }

    unsafe fn fetch<'w>(
        (c, layout): &(ComponentId, Layout),
        table: &'w Table,
        p: usize,
        stamp: Stamp,
    ) -> MutFetch<T> {
        let Some(column) = table.meta.column(*c) else {
            return MutFetch {
                values: core::ptr::NonNull::dangling().as_ptr(),
                stamps: core::ptr::null_mut(),
                layout,
                stamp,
            };
        };
        // SAFETY: the access grants this column to this system alone.
        let col = unsafe { table.cell_for_query(column).write() };
        // Taken for a write, given back after the system if no row changed.
        let (values, stamps) = col.page_for_query(p, stamp);
        let (values, stamps) = (values.cast(), stamps.cast());
        MutFetch {
            values,
            stamps,
            layout,
            stamp,
        }
    }

    unsafe fn item<'w>(fetch: MutFetch<T>, r: usize) -> Mut<'w, T> {
        let r = if size_of::<T>() == 0 { 0 } else { r };
        // SAFETY: row `r` is a written record of `T`, handed out once.
        let value = unsafe { &mut *fetch.values.add(r) };
        // Each branch builds its guard: an untracked row copies nothing.
        if fetch.stamps.is_null() {
            Mut {
                value,
                slot: core::ptr::null_mut(),
                old: core::mem::MaybeUninit::uninit(),
                stamp: fetch.stamp,
                layout: fetch.layout,
            }
        } else {
            Mut {
                old: core::mem::MaybeUninit::new(*value),
                value,
                // SAFETY: the page's row stamps, one per row.
                slot: unsafe { fetch.stamps.add(r) },
                stamp: fetch.stamp,
                layout: fetch.layout,
            }
        }
    }

    type Raw<'w> = &'w mut T;
    type Saved = core::mem::MaybeUninit<T>;

    unsafe fn raw<'w>(fetch: MutFetch<T>, r: usize) -> &'w mut T {
        let r = if size_of::<T>() == 0 { 0 } else { r };
        // SAFETY: row `r` is a written record of `T`, handed out once.
        unsafe { &mut *fetch.values.add(r) }
    }

    #[inline]
    unsafe fn save(fetch: MutFetch<T>, r: usize) -> core::mem::MaybeUninit<T> {
        let mut old = core::mem::MaybeUninit::uninit();
        if !fetch.stamps.is_null() {
            // SAFETY: a written row.
            old.write(unsafe { *fetch.values.add(r) });
        }
        old
    }

    #[inline]
    unsafe fn settle(fetch: MutFetch<T>, r: usize, saved: core::mem::MaybeUninit<T>) {
        if fetch.stamps.is_null() {
            return;
        }
        // SAFETY: tracked: `saved` is the row's value before, the row and
        // its stamp are the page's, and the layout the state's.
        unsafe {
            if !same_fields(
                &*fetch.layout,
                saved.as_ptr().cast(),
                fetch.values.add(r).cast_const().cast(),
            ) {
                *fetch.stamps.add(r) = fetch.stamp;
            }
        }
    }
}

/// A component for a write in place. If the component is tracked, its row
/// is stamped when the guard drops, if its value changed.
pub struct Mut<'w, T: Component> {
    value: &'w mut T,
    /// The row's stamp if tracked, else null.
    slot: *mut Stamp,
    /// The value before, if tracked.
    old: core::mem::MaybeUninit<T>,
    stamp: Stamp,
    layout: *const Layout,
}

impl<T: Component> core::ops::Deref for Mut<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.value
    }
}

impl<T: Component> core::ops::DerefMut for Mut<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        self.value
    }
}

impl<T: Component> Drop for Mut<'_, T> {
    #[inline]
    fn drop(&mut self) {
        if self.slot.is_null() {
            return;
        }
        // SAFETY: tracked, so `old` is written and `layout` and `slot` are
        // the query state's and the page's, alive while the guard is.
        unsafe { settle_row(&*self.layout, self.old, self.value, self.slot, self.stamp) }
    }
}

/// Stamps a tracked row whose value is no longer `old`. Out of line, and
/// `old` by value: the guard's address is never taken, so an untracked
/// row's guard lives in registers.
///
/// # Safety
///
/// `old` is written; it and `value` are records of `layout`; `slot` is
/// the row's stamp.
#[inline(never)]
unsafe fn settle_row<T: Component>(
    layout: &Layout,
    old: core::mem::MaybeUninit<T>,
    value: &T,
    slot: *mut Stamp,
    stamp: Stamp,
) {
    // SAFETY: the caller's.
    unsafe {
        if !same_fields(layout, old.as_ptr().cast(), (value as *const T).cast()) {
            *slot = stamp;
        }
    }
}

// SAFETY: reads the entity ids, which no system writes.
unsafe impl QueryData for EntityId {
    type State = ();
    type Fetch<'w> = &'w [EntityId];
    type Item<'w> = EntityId;

    fn init(_: &mut Store, _: &mut Access) {}

    fn matches(_: &(), _: &TableMeta) -> bool {
        true
    }

    unsafe fn fetch<'w>(_: &(), table: &'w Table, p: usize, _: Stamp) -> &'w [EntityId] {
        table.entities(p)
    }

    unsafe fn item<'w>(fetch: Self::Fetch<'w>, r: usize) -> Self::Item<'w> {
        fetch[r]
    }

    type Raw<'w> = EntityId;
    type Saved = ();

    unsafe fn raw<'w>(fetch: Self::Fetch<'w>, r: usize) -> Self::Raw<'w> {
        fetch[r]
    }

    unsafe fn save(_: Self::Fetch<'_>, _: usize) {}

    unsafe fn settle(_: Self::Fetch<'_>, _: usize, _: ()) {}
}

// SAFETY: ids are only read.
unsafe impl ReadOnly for EntityId {}

macro_rules! tuples {
    ($($name:ident $i:tt),*) => {
        impl<$($name),*> Sealed for ($($name,)*) {}

        // SAFETY: each part touches what its `init` declares.
        unsafe impl<$($name: QueryData),*> QueryData for ($($name,)*) {
            type State = ($($name::State,)*);
            type Fetch<'w> = ($($name::Fetch<'w>,)*);
            type Item<'w> = ($($name::Item<'w>,)*);

            fn init(store: &mut Store, access: &mut Access) -> Self::State {
                // Each part on its own, so two aliasing parts are seen.
                ($({
                    let mut part = Access::default();
                    let state = $name::init(store, &mut part);
                    access.extend_part(&part);
                    state
                },)*)
            }

            fn matches(state: &Self::State, meta: &TableMeta) -> bool {
                true $(&& $name::matches(&state.$i, meta))*
            }

            unsafe fn fetch<'w>(state: &Self::State, table: &'w Table, p: usize, stamp: Stamp) -> Self::Fetch<'w> {
                // SAFETY: the caller's, part by part.
                unsafe { ($($name::fetch(&state.$i, table, p, stamp),)*) }
            }

            unsafe fn item<'w>(fetch: Self::Fetch<'w>, r: usize) -> Self::Item<'w> {
                // SAFETY: the caller's, part by part.
                unsafe { ($($name::item(fetch.$i, r),)*) }
            }

            type Raw<'w> = ($($name::Raw<'w>,)*);
            type Saved = ($($name::Saved,)*);

            unsafe fn raw<'w>(fetch: Self::Fetch<'w>, r: usize) -> Self::Raw<'w> {
                // SAFETY: the caller's, part by part.
                unsafe { ($($name::raw(fetch.$i, r),)*) }
            }

            #[inline]
            unsafe fn save(fetch: Self::Fetch<'_>, r: usize) -> Self::Saved {
                // SAFETY: the caller's, part by part.
                unsafe { ($($name::save(fetch.$i, r),)*) }
            }

            #[inline]
            unsafe fn settle(fetch: Self::Fetch<'_>, r: usize, saved: Self::Saved) {
                // SAFETY: the caller's, part by part.
                unsafe { $($name::settle(fetch.$i, r, saved.$i);)* }
            }
        }

        // SAFETY: every part only reads.
        unsafe impl<$($name: ReadOnly),*> ReadOnly for ($($name,)*) {}
    };
}

tuples!(A 0);
tuples!(A 0, B 1);
tuples!(A 0, B 1, C 2);
tuples!(A 0, B 1, C 2, D 3);
tuples!(A 0, B 1, C 2, D 3, E 4);
tuples!(A 0, B 1, C 2, D 3, E 4, F 5);
tuples!(A 0, B 1, C 2, D 3, E 4, F 5, G 6);
tuples!(A 0, B 1, C 2, D 3, E 4, F 5, G 6, H 7);

/// Which entities a query keeps: by the components their table holds, and
/// for `Changed` by row.
pub trait QueryFilter: Sealed {
    type State: Send + Sync + 'static;

    fn init(store: &mut Store, access: &mut Access) -> Self::State;

    fn matches(state: &Self::State, meta: &TableMeta) -> bool;

    /// Whether page `p` may hold a kept row: written after `since`.
    fn page(_state: &Self::State, _table: &Table, _p: usize, _since: Stamp) -> bool {
        true
    }

    /// Whether row `r` of page `p` is kept.
    fn row(_state: &Self::State, _table: &Table, _p: usize, _r: usize, _since: Stamp) -> bool {
        true
    }

    /// Whether `row` decides by row.
    const BY_ROW: bool = false;

    /// Whether `page` and `row` read `since`: the query then looks from
    /// where its run last yielded each region.
    const SINCE: bool = false;

    /// Whether the query yields the rows of every region, active or not.
    const ALL_REGIONS: bool = false;
}

impl QueryFilter for () {
    type State = ();
    fn init(_: &mut Store, _: &mut Access) {}
    fn matches(_: &(), _: &TableMeta) -> bool {
        true
    }
}

/// Entities holding a `T`.
pub struct With<T>(PhantomData<T>);

/// Every region's rows, active or not: a query yields only those of the
/// active regions (and of the reduced ones on the system's reduced ticks)
/// without it.
pub struct AllRegions;

impl QueryFilter for AllRegions {
    type State = ();
    const ALL_REGIONS: bool = true;
    fn init(_: &mut Store, _: &mut Access) {}
    fn matches(_: &(), _: &TableMeta) -> bool {
        true
    }
}

/// Entities without a `T`.
pub struct Without<T>(PhantomData<T>);

/// Entities whose `T` changed value since the system last ran. `T` becomes
/// tracked.
pub struct Changed<T>(PhantomData<T>);

impl<T: Component> QueryFilter for With<T> {
    type State = ComponentId;
    fn init(store: &mut Store, _: &mut Access) -> ComponentId {
        component::<T>(store)
    }
    fn matches(c: &ComponentId, meta: &TableMeta) -> bool {
        meta.has(*c)
    }
}

impl<T: Component> QueryFilter for Without<T> {
    type State = ComponentId;
    fn init(store: &mut Store, _: &mut Access) -> ComponentId {
        component::<T>(store)
    }
    fn matches(c: &ComponentId, meta: &TableMeta) -> bool {
        !meta.has(*c)
    }
}

impl<T: Component> QueryFilter for Changed<T> {
    type State = ComponentId;
    const BY_ROW: bool = true;
    const SINCE: bool = true;

    fn init(store: &mut Store, access: &mut Access) -> ComponentId {
        let c = component::<T>(store);
        store.track(c);
        access.read(c);
        c
    }

    fn matches(c: &ComponentId, meta: &TableMeta) -> bool {
        meta.column(*c).is_some()
    }

    fn page(c: &ComponentId, table: &Table, p: usize, since: Stamp) -> bool {
        let column = table.meta.column(*c).expect("a column");
        since == Run::NEVER || table.column_page(column, p).stamp() > since
    }

    fn row(c: &ComponentId, table: &Table, p: usize, r: usize, since: Stamp) -> bool {
        let column = table.meta.column(*c).expect("a column");
        since == Run::NEVER || table.row_stamps(column, p).is_some_and(|s| s[r] > since)
    }
}

macro_rules! filters {
    ($($name:ident $i:tt),*) => {
        impl<$($name: QueryFilter),*> QueryFilter for ($($name,)*) {
            type State = ($($name::State,)*);
            const BY_ROW: bool = false $(|| $name::BY_ROW)*;
            const SINCE: bool = false $(|| $name::SINCE)*;
            const ALL_REGIONS: bool = false $(|| $name::ALL_REGIONS)*;

            fn init(store: &mut Store, access: &mut Access) -> Self::State {
                ($($name::init(store, access),)*)
            }
            fn matches(state: &Self::State, meta: &TableMeta) -> bool {
                true $(&& $name::matches(&state.$i, meta))*
            }
            fn page(state: &Self::State, table: &Table, p: usize, since: Stamp) -> bool {
                true $(&& $name::page(&state.$i, table, p, since))*
            }
            fn row(state: &Self::State, table: &Table, p: usize, r: usize, since: Stamp) -> bool {
                true $(&& $name::row(&state.$i, table, p, r, since))*
            }
        }
    };
}

filters!(A 0);
filters!(A 0, B 1);
filters!(A 0, B 1, C 2);
filters!(A 0, B 1, C 2, D 3);

/// A query's ids and the tables it matched so far.
pub struct QueryState<D: QueryData, F: QueryFilter> {
    data: D::State,
    filter: F::State,
    /// Whether `D` writes: its tables are opened for writes.
    writes: bool,
    /// The matching tables, in query order: by set, then region.
    tables: Vec<u32>,
    /// The tables looked at.
    seen: usize,
    /// The store's layout epoch when it looked.
    epoch: u64,
    /// The identity of the last table it saw: another (a revision of
    /// another branch, a store read from bytes) means its indices are not
    /// this store's.
    last: u64,
    /// When the store has activities: the tables of `tables` of regions
    /// not dormant, each with its region and activity, for the activities
    /// the key says; whether any is reduced.
    regions: Vec<(u32, u32, Activity)>,
    regions_key: Option<(u64, usize, u64)>,
    any_reduced: bool,
    /// The tables a run yields, and when it filters by change each one's
    /// `since`: from the run that last yielded its region.
    live: Vec<u32>,
    live_since: Vec<Stamp>,
    /// What `live` was chosen for when no region is reduced.
    live_key: Option<(u64, usize, u64)>,
    filtered: bool,
    /// The pages `par_pages` hands out, fetched before the work starts.
    fetches: Fetches<D>,
}

/// Fetched pages kept between runs for their buffer: each entry is a table,
/// a page and its fetch, valid only during the call that wrote it.
struct Fetches<D: QueryData>(Vec<(u32, u32, Stamp, D::Fetch<'static>)>);

// SAFETY: the fetches are pointers into pages the query's access grants;
// they are written and read only inside one `par_pages` call, whose jobs
// each use their own.
unsafe impl<D: QueryData> Send for Fetches<D> {}
// SAFETY: as above.
unsafe impl<D: QueryData> Sync for Fetches<D> {}

impl<D: QueryData, F: QueryFilter> QueryState<D, F> {
    pub(crate) fn new(store: &mut Store, access: &mut Access) -> QueryState<D, F> {
        let mut own = Access::default();
        let data = D::init(store, &mut own);
        let writes = own.writes_any();
        access.extend(&own);
        // A filter reads only rows' stamps and tables' sets, between items:
        // it aliases none of its own query's items.
        let mut filter_access = Access::default();
        let filter = F::init(store, &mut filter_access);
        access.extend(&filter_access);
        QueryState {
            data,
            filter,
            writes,
            tables: Vec::new(),
            seen: 0,
            epoch: store.layout_epoch(),
            last: 0,
            regions: Vec::new(),
            regions_key: None,
            any_reduced: false,
            live: Vec::new(),
            live_since: Vec::new(),
            live_key: None,
            filtered: false,
            fetches: Fetches(Vec::new()),
        }
    }

    /// Table `t` as the query reaches it: opened for writes if it writes.
    #[inline]
    fn table<'w>(&self, store: &'w Store, t: u32) -> &'w Table {
        if self.writes {
            store.table_for_write(TableId(t))
        } else {
            &store.tables[t as usize]
        }
    }

    /// Chooses the tables `run` yields: those of the regions the store's
    /// activities let it, each reduced region on its own ticks; and, for a
    /// filter by change, where each table's rows are new from.
    pub(crate) fn select(&mut self, store: &Store, run: &Run) {
        let activity = (!F::ALL_REGIONS)
            .then(|| store.resource::<Activities>())
            .flatten();
        let Some(activity) = activity else {
            self.filtered = false;
            return;
        };
        self.filtered = true;
        // The generation, not the stamp: a tick run again after a rollback
        // may write other activities at the same stamp.
        let generation = store.resource_generation::<Activities>().unwrap_or(0);
        let key = (self.epoch, self.tables.len(), generation);
        if self.regions_key != Some(key) {
            self.regions.clear();
            for &t in &self.tables {
                let region = store.tables[t as usize].meta.region;
                let a = activity.of(region);
                if a != Activity::Dormant {
                    self.regions.push((t, region, a));
                }
            }
            self.any_reduced = self.regions.iter().any(|e| e.2 == Activity::Reduced);
            self.regions_key = Some(key);
            self.live_key = None;
        }
        let (tick, offset) = (run.tick, run.offset);
        if self.any_reduced {
            self.live.clear();
            let yielded = self.regions.iter().filter(|&&(_, region, a)| {
                a == Activity::Active || activity.yields(region, tick, run.every, offset)
            });
            self.live.extend(yielded.map(|e| e.0));
        } else if self.live_key != Some(key) {
            self.live.clear();
            self.live.extend(self.regions.iter().map(|e| e.0));
            self.live_key = Some(key);
        }
        if F::SINCE {
            self.live_since.clear();
            let Some(first) = run.first else {
                self.live_since.resize(self.live.len(), Run::NEVER);
                return;
            };
            for &t in &self.live {
                let region = store.tables[t as usize].meta.region;
                let since = activity
                    .yielded_before(region, tick, run.every, offset, first)
                    .map_or(Run::NEVER, |at| run.stamp_at(at));
                self.live_since.push(since);
            }
        }
    }

    /// Where the rows of the `i`th table of the run, `t`, are new from:
    /// `since` unless the run filters by region; from the start when rows
    /// whose stamps are older arrived in the table since (spliced in).
    #[inline]
    fn since_at(&self, store: &Store, i: usize, t: u32, since: Stamp) -> Stamp {
        let since = if F::SINCE && self.filtered {
            self.live_since[i]
        } else {
            since
        };
        if F::SINCE && since != Run::NEVER && store.tables[t as usize].arrived > since {
            Run::NEVER
        } else {
            since
        }
    }

    /// Table `t` for reading, unopened.
    #[inline]
    fn read<'w>(&self, store: &'w Store, t: u32) -> &'w Table {
        &store.tables[t as usize]
    }

    /// The tables a run iterates, in query order.
    #[inline]
    fn runs(&self) -> &[u32] {
        if self.filtered {
            &self.live
        } else {
            &self.tables
        }
    }

    /// Takes in the tables created since it last looked.
    pub(crate) fn update(&mut self, store: &Store) {
        if self.epoch != store.layout_epoch()
            || self.seen > store.tables.len()
            || store.last_table_uid(self.seen) != self.last
        {
            // Tables were dropped or taken again, or the store is another
            // (a restored revision, of fewer tables or another branch's, or
            // one read from bytes): find them anew.
            self.tables.clear();
            self.seen = 0;
            self.epoch = store.layout_epoch();
            self.last = 0;
            self.regions_key = None;
            self.live_key = None;
        }
        if self.seen == store.tables.len() {
            return;
        }
        let before = self.tables.len();
        for (t, table) in store.tables.iter().enumerate().skip(self.seen) {
            if D::matches(&self.data, &table.meta) && F::matches(&self.filter, &table.meta) {
                self.tables.push(t as u32);
            }
        }
        if self.tables.len() > before {
            // In query order: by component set, then region. Mostly in
            // order already.
            let key = |t: &u32| {
                let m = &store.tables[*t as usize].meta;
                (&*m.components, m.region)
            };
            self.tables.sort_by(|a, b| key(a).cmp(&key(b)));
        }
        self.seen = store.tables.len();
        self.last = store.last_table_uid(self.seen);
    }
}

/// The entities holding `D`'s components and kept by `F`, in query order:
/// by component set (by their sorted component ids), then by region, then
/// row order.
pub struct Query<'w, 's, D: QueryData, F: QueryFilter = ()> {
    store: &'w Store,
    state: &'s mut QueryState<D, F>,
    stamp: Stamp,
    since: Stamp,
    /// The pool `par_pages` runs on when the system runs alone, else null.
    pool: *const Pool,
}

impl<'w, 's, D: QueryData, F: QueryFilter> Query<'w, 's, D, F> {
    /// # Safety
    ///
    /// The query's access is granted for `'w`.
    pub(crate) unsafe fn new(
        store: &'w Store,
        state: &'s mut QueryState<D, F>,
        stamp: Stamp,
        since: Stamp,
        pool: *const Pool,
    ) -> Query<'w, 's, D, F> {
        Query {
            store,
            state,
            stamp,
            since,
            pool,
        }
    }

    fn iter_unchecked(&self) -> QueryIter<'_, D, F> {
        QueryIter {
            store: self.store,
            state: &*self.state,
            runs: self.state.runs(),
            stamp: self.stamp,
            since: self.since,
            base: self.since,
            t: 0,
            p: 0,
            r: 0,
            len: 0,
            fetch: None,
            table: None,
            page: 0,
        }
    }

    pub fn iter(&self) -> QueryIter<'_, D, F>
    where
        D: ReadOnly,
    {
        self.iter_unchecked()
    }

    pub fn iter_mut(&mut self) -> QueryIter<'_, D, F> {
        self.iter_unchecked()
    }

    /// Calls `f` with every item in query order: plain references, the
    /// fast path. A tracked component's row is compared when `f` returns.
    pub fn for_each(&mut self, mut f: impl FnMut(D::Raw<'_>)) {
        for page in self.pages_mut() {
            page.for_each(&mut f);
        }
    }

    /// The pages in query order, each for a write in place: the unit of
    /// SIMD and of parallel work.
    pub fn pages_mut(&mut self) -> impl Iterator<Item = Page<'_, D, F>> {
        let (store, state, stamp, since) = (self.store, &*self.state, self.stamp, self.since);
        state.runs().iter().enumerate().flat_map(move |(i, &t)| {
            let since = state.since_at(store, i, t, since);
            // Filtered before it is opened: a page no row of passes is
            // not copied for a write.
            let read = state.read(store, t);
            (0..read.pages())
                .filter(move |&p| F::page(&state.filter, read, p, since))
                .map(move |p| {
                    let table = state.table(store, t);
                    Page {
                        table,
                        state,
                        // SAFETY: the query's access is granted, and this
                        // borrow of the query is the page's alone.
                        fetch: unsafe { D::fetch(&state.data, table, p, stamp) },
                        p,
                        since,
                    }
                })
        })
    }

    /// The pages [`pages_mut`](Self::pages_mut) yields that hold an entity
    /// placed within `min..=max` (a root by its `Transform`, a child by its
    /// `GlobalTransform`) by the bounds each page caches until it is
    /// written: a page out of the box is neither read nor copied for a
    /// write. A page in it may hold rows outside too.
    pub fn pages_within(&mut self, min: Vec3, max: Vec3) -> impl Iterator<Item = Page<'_, D, F>> {
        let placing = Placing::of(self.store);
        let (store, state, stamp, since) = (self.store, &*self.state, self.stamp, self.since);
        state.runs().iter().enumerate().flat_map(move |(i, &t)| {
            let since = state.since_at(store, i, t, since);
            let read = state.read(store, t);
            let column = placing.and_then(|pl| Some((pl, pl.column(read)?)));
            (0..read.pages())
                .filter(move |&p| {
                    column.is_some_and(|(pl, c)| {
                        pl.page_bounds(read, c, p)
                            .is_some_and(|b| meets(b, min, max))
                    }) && F::page(&state.filter, read, p, since)
                })
                .map(move |p| {
                    let table = state.table(store, t);
                    Page {
                        table,
                        state,
                        // SAFETY: as in `pages_mut`.
                        fetch: unsafe { D::fetch(&state.data, table, p, stamp) },
                        p,
                        since,
                    }
                })
        })
    }

    /// Calls `f` with the item of every entity placed within `min..=max`,
    /// in query order: [`pages_within`](Self::pages_within), then each
    /// row's position.
    pub fn for_each_within(&mut self, min: Vec3, max: Vec3, mut f: impl FnMut(D::Raw<'_>)) {
        let Some(placing) = Placing::of(self.store) else {
            return;
        };
        for page in self.pages_within(min, max) {
            let (table, p) = (page.table, page.p);
            let column = placing.column(table).expect("a placed page");
            page.for_each_where(
                |r| within(placing.at(table, column, p, r), min, max),
                &mut f,
            );
        }
    }

    /// Fetches every kept page, in query order, into the state's buffer:
    /// the one step that may copy a shared page or page table, done before
    /// any worker starts.
    fn fetch_all(&mut self) -> Vec<(u32, u32, Stamp, D::Fetch<'static>)> {
        let mut fetches = core::mem::take(&mut self.state.fetches.0);
        fetches.clear();
        for (i, &t) in self.state.runs().iter().enumerate() {
            let since = self.state.since_at(self.store, i, t, self.since);
            let read = self.state.read(self.store, t);
            for p in 0..read.pages() {
                if F::page(&self.state.filter, read, p, since) {
                    let table = self.state.table(self.store, t);
                    // SAFETY: the access is granted; each page once.
                    let fetch = unsafe { D::fetch(&self.state.data, table, p, self.stamp) };
                    // SAFETY: the same type but for its lifetime, which the
                    // buffer outlives only unread: it is cleared before its
                    // next use.
                    let fetch =
                        unsafe { core::mem::transmute_copy::<_, D::Fetch<'static>>(&fetch) };
                    fetches.push((t, p as u32, since, fetch));
                }
            }
        }
        fetches
    }

    /// Runs `f` on every kept page, side by side on the pool when the
    /// system runs alone in its batch, else in query order here. Pages are
    /// disjoint, so the result is the same on any thread count.
    pub fn par_pages(&mut self, f: impl Fn(Page<'_, D, F>) + Sync) {
        let fetches = self.fetch_all();
        let (store, state) = (self.store, &*self.state);
        let page = |&(t, p, since, fetch): &(u32, u32, Stamp, D::Fetch<'static>)| Page {
            table: state.table(store, t),
            state,
            // SAFETY: back to the lifetime it was fetched for.
            fetch: unsafe { core::mem::transmute_copy::<_, D::Fetch<'_>>(&fetch) },
            p: p as usize,
            since,
        };
        // SAFETY: null, or the schedule's pool, alive for the run.
        let pool = unsafe { self.pool.as_ref() };
        match pool.filter(|_| fetches.len() > 1) {
            None => fetches.iter().for_each(|e| f(page(e))),
            Some(pool) => {
                let jobs = pool.threads().min(fetches.len()).min(MAX_JOBS);
                let all = SendPtr(fetches.as_ptr());
                let (f, page, n) = (&f, &page, fetches.len());
                // Each job a fixed range: across ticks a thread keeps its
                // pages in its core's cache.
                let mut run: [Option<_>; MAX_JOBS] = core::array::from_fn(|_| None);
                for (j, slot) in run.iter_mut().enumerate().take(jobs) {
                    let range = j * n / jobs..(j + 1) * n / jobs;
                    *slot = Some(move || {
                        for i in range.clone() {
                            // SAFETY: `i < n`; each job reads its own range.
                            f(page(unsafe { all.at(i) }));
                        }
                    });
                }
                pool.run_beside(&mut run[..jobs], || ());
            }
        }
        self.state.fetches.0 = fetches;
    }

    /// Folds every kept page into one value: each page from `init`, then
    /// the pages' values combined pairwise in query order, a fixed tree, so
    /// the result is the same on any thread count, floats included.
    pub fn par_fold<T: Send>(
        &mut self,
        init: impl Fn() -> T + Sync,
        fold: impl Fn(T, Page<'_, D, F>) -> T + Sync,
        combine: impl Fn(T, T) -> T,
    ) -> T {
        let fetches = self.fetch_all();
        let n = fetches.len();
        let mut values: Vec<Option<T>> = (0..n).map(|_| None).collect();
        let (store, state) = (self.store, &*self.state);
        let page = |&(t, p, since, fetch): &(u32, u32, Stamp, D::Fetch<'static>)| Page {
            table: state.table(store, t),
            state,
            // SAFETY: back to the lifetime it was fetched for.
            fetch: unsafe { core::mem::transmute_copy::<_, D::Fetch<'_>>(&fetch) },
            p: p as usize,
            since,
        };
        // SAFETY: null, or the schedule's pool, alive for the run.
        let pool = unsafe { self.pool.as_ref() };
        let jobs = pool.map_or(1, |p| p.threads()).min(n).min(MAX_JOBS);
        match pool.filter(|_| jobs > 1) {
            None => {
                for (v, e) in values.iter_mut().zip(&fetches) {
                    *v = Some(fold(init(), page(e)));
                }
            }
            Some(pool) => {
                let (init, fold, page) = (&init, &fold, &page);
                let all = SendPtr(fetches.as_ptr());
                let out = SendMut(values.as_mut_ptr());
                let mut run: [Option<_>; MAX_JOBS] = core::array::from_fn(|_| None);
                for (j, slot) in run.iter_mut().enumerate().take(jobs) {
                    let range = j * n / jobs..(j + 1) * n / jobs;
                    *slot = Some(move || {
                        for i in range.clone() {
                            // SAFETY: `i < n`, in this job's range alone, so
                            // its value is written once, by it.
                            unsafe { out.write(i, Some(fold(init(), page(all.at(i))))) };
                        }
                    });
                }
                pool.run_beside(&mut run[..jobs], || ());
            }
        }
        self.state.fetches.0 = fetches;
        // The fixed tree: neighbours combined level by level.
        let mut level: Vec<T> = values.into_iter().map(|v| v.expect("folded")).collect();
        if level.is_empty() {
            return init();
        }
        while level.len() > 1 {
            let mut next = Vec::with_capacity(level.len().div_ceil(2));
            let mut it = level.into_iter();
            while let Some(a) = it.next() {
                next.push(match it.next() {
                    Some(b) => combine(a, b),
                    None => a,
                });
            }
            level = next;
        }
        level.pop().expect("one value")
    }

    /// The entities it holds.
    pub fn count(&self) -> usize {
        if F::BY_ROW {
            let mut n = 0;
            for (i, &t) in self.state.runs().iter().enumerate() {
                let since = self.state.since_at(self.store, i, t, self.since);
                let table = &self.store.tables[t as usize];
                for p in 0..table.pages() {
                    if F::page(&self.state.filter, table, p, since) {
                        n += (0..table.page_len(p))
                            .filter(|&r| F::row(&self.state.filter, table, p, r, since))
                            .count();
                    }
                }
            }
            return n;
        }
        self.state
            .runs()
            .iter()
            .map(|&t| self.store.tables[t as usize].len() as usize)
            .sum()
    }

    fn locate(&self, id: EntityId) -> Option<(&'w Table, usize, usize)> {
        let (t, row) = self.store.directory.get(id)?;
        let read = self.state.read(self.store, t);
        if !(D::matches(&self.state.data, &read.meta) && F::matches(&self.state.filter, &read.meta))
        {
            return None;
        }
        // A region the run does not yield holds nothing for it.
        let since = if self.state.filtered {
            let i = self.state.runs().iter().position(|&u| u == t)?;
            self.state.since_at(self.store, i, t, self.since)
        } else {
            self.state.since_at(self.store, 0, t, self.since)
        };
        let (p, r) = read.split(row);
        (F::page(&self.state.filter, read, p, since)
            && F::row(&self.state.filter, read, p, r, since))
        .then(|| (self.state.table(self.store, t), p, r))
    }

    /// `id`'s item, if the query holds it.
    pub fn get(&self, id: EntityId) -> Option<D::Item<'_>>
    where
        D: ReadOnly,
    {
        let (table, p, r) = self.locate(id)?;
        // SAFETY: the access is granted; read-only items alias freely.
        unsafe { Some(D::item(D::fetch(&self.state.data, table, p, self.stamp), r)) }
    }

    /// `id`'s item for a write, if the query holds it.
    pub fn get_mut(&mut self, id: EntityId) -> Option<D::Item<'_>> {
        let (table, p, r) = self.locate(id)?;
        // SAFETY: the access is granted, and `&mut self` keeps the item
        // alone.
        unsafe { Some(D::item(D::fetch(&self.state.data, table, p, self.stamp), r)) }
    }
}

/// The most jobs one parallel call posts.
const MAX_JOBS: usize = 64;

/// A pointer jobs share, each reading its own part.
struct SendPtr<T>(*const T);

impl<T> Clone for SendPtr<T> {
    fn clone(&self) -> SendPtr<T> {
        *self
    }
}

impl<T> Copy for SendPtr<T> {}

impl<T> SendPtr<T> {
    /// # Safety
    ///
    /// `i` is in the buffer, which outlives the reference.
    unsafe fn at<'a>(self, i: usize) -> &'a T {
        // SAFETY: the caller's.
        unsafe { &*self.0.add(i) }
    }
}

// SAFETY: the jobs sharing it read disjoint parts, while the call that made
// it waits for them.
unsafe impl<T> Send for SendPtr<T> {}
// SAFETY: as above.
unsafe impl<T> Sync for SendPtr<T> {}

/// A buffer jobs write, each its own claimed slots.
struct SendMut<T>(*mut T);

impl<T> Clone for SendMut<T> {
    fn clone(&self) -> SendMut<T> {
        *self
    }
}

impl<T> Copy for SendMut<T> {}

// SAFETY: each slot is written by the one job that claimed it, while the
// call that made the pointer waits for them.
unsafe impl<T: Send> Send for SendMut<T> {}
// SAFETY: as above.
unsafe impl<T: Send> Sync for SendMut<T> {}

impl<T> SendMut<T> {
    /// # Safety
    ///
    /// Slot `i` is in the buffer and claimed by the caller alone.
    unsafe fn write(self, i: usize, value: T) {
        // SAFETY: the caller's; the slot holds a value to replace.
        unsafe { *self.0.add(i) = value };
    }
}

/// One page of a query, for a write in place.
pub struct Page<'a, D: QueryData, F: QueryFilter> {
    table: &'a Table,
    state: &'a QueryState<D, F>,
    fetch: D::Fetch<'a>,
    p: usize,
    since: Stamp,
}

impl<'a, D: QueryData, F: QueryFilter> Page<'a, D, F> {
    pub fn entities(&self) -> &'a [EntityId] {
        self.table.entities(self.p)
    }

    pub fn len(&self) -> usize {
        self.table.page_len(self.p)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Calls `f` with each kept row's item, in row order: plain references,
    /// a tracked component's row compared when `f` returns.
    pub fn for_each(self, f: impl FnMut(D::Raw<'_>)) {
        self.for_each_where(|_| true, f);
    }

    /// [`for_each`](Self::for_each) over the kept rows `keep` keeps too.
    fn for_each_where(self, keep: impl Fn(usize) -> bool, mut f: impl FnMut(D::Raw<'_>)) {
        let len = self.len();
        for r in 0..len {
            if F::BY_ROW && !F::row(&self.state.filter, self.table, self.p, r, self.since) {
                continue;
            }
            if !keep(r) {
                continue;
            }
            // SAFETY: each row once; its item is gone when `f` returns.
            unsafe {
                let saved = D::save(self.fetch, r);
                f(D::raw(self.fetch, r));
                D::settle(self.fetch, r, saved);
            }
        }
    }

    /// Its kept rows' items, in row order.
    pub fn iter_mut(self) -> impl Iterator<Item = D::Item<'a>> + 'a
    where
        D::Fetch<'a>: 'a,
    {
        let Page {
            table,
            state,
            fetch,
            p,
            since,
        } = self;
        (0..table.page_len(p))
            .filter(move |&r| !F::BY_ROW || F::row(&state.filter, table, p, r, since))
            // SAFETY: each row once, the page given up for them.
            .map(move |r| unsafe { D::item(fetch, r) })
    }
}

/// A page's fetch, out of line: once per page, and inlined its parts'
/// alike paths merge into stores through a phi of their fields, which
/// keeps the iterator in memory.
///
/// # Safety
///
/// As for [`QueryData::fetch`].
#[inline(never)]
unsafe fn fetch_page<'w, D: QueryData>(
    state: &D::State,
    table: &'w Table,
    p: usize,
    stamp: Stamp,
) -> D::Fetch<'w> {
    // SAFETY: the caller's.
    unsafe { D::fetch(state, table, p, stamp) }
}

/// Iterates a query's items in query order.
pub struct QueryIter<'a, D: QueryData, F: QueryFilter> {
    store: &'a Store,
    state: &'a QueryState<D, F>,
    /// The state's tables to run, taken once: read through the state each
    /// page, the branch spills the iterator out of its registers.
    runs: &'a [u32],
    stamp: Stamp,
    /// The current table's `since`, and the run's.
    since: Stamp,
    base: Stamp,
    /// The next table (index into the state's) and page.
    t: usize,
    p: usize,
    /// The current page's next row and length.
    r: usize,
    len: usize,
    /// The current page, once a page is fetched. Not `MaybeUninit`: a
    /// union is kept in memory, an enum in registers across rows.
    fetch: Option<D::Fetch<'a>>,
    table: Option<&'a Table>,
    page: usize,
}

impl<'a, D: QueryData, F: QueryFilter> QueryIter<'a, D, F> {
    /// Moves to the next page holding a kept row; false at the end.
    /// Inlined, so the iterator stays in registers across rows.
    #[inline]
    fn advance(&mut self) -> bool {
        loop {
            let Some(&t) = self.runs.get(self.t) else {
                return false;
            };
            let read = self.state.read(self.store, t);
            if self.p >= read.pages() {
                self.t += 1;
                self.p = 0;
                continue;
            }
            let p = self.p;
            self.p += 1;
            if F::SINCE && p == 0 {
                self.since = self.state.since_at(self.store, self.t, t, self.base);
            }
            // Filtered before it is opened: a page no row of passes is not
            // copied for a write.
            if !F::page(&self.state.filter, read, p, self.since) {
                continue;
            }
            let table = self.state.table(self.store, t);
            self.len = table.page_len(p);
            self.r = 0;
            self.table = Some(table);
            self.page = p;
            // SAFETY: the access is granted for the iterator's borrow.
            self.fetch = Some(unsafe { fetch_page::<D>(&self.state.data, table, p, self.stamp) });
            return true;
        }
    }
}

impl<'a, D: QueryData, F: QueryFilter> Iterator for QueryIter<'a, D, F> {
    type Item = D::Item<'a>;

    #[inline]
    fn next(&mut self) -> Option<D::Item<'a>> {
        // The item is made in one place: two returning `Some` would merge
        // through memory, keeping the iterator out of registers.
        let r = loop {
            if self.r < self.len {
                let r = self.r;
                self.r += 1;
                if F::BY_ROW {
                    let table = self.table.expect("a page");
                    if !F::row(&self.state.filter, table, self.page, r, self.since) {
                        continue;
                    }
                }
                break r;
            }
            if !self.advance() {
                return None;
            }
        };
        // SAFETY: a page is fetched while `r < len`; each row once.
        Some(unsafe { D::item(self.fetch.unwrap_unchecked(), r) })
    }
}
