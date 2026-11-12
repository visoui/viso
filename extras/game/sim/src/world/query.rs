//! `.vs` queries over component records:
//!
//! ```viso
//! world.query::<(Pos, Vel)>().update(|(p, v)| Pos { x: p.x + v.x * dt, y: p.y + v.y * dt })
//! for (id, h) in world.query::<Health>().changed() { .. }
//! ```
//!
//! `world.query::<T>()` takes a record deriving `Component` or a tuple of up
//! to eight distinct ones; `.with::<C>()` and `.without::<C>()` keep the
//! tables holding `C` or not, `.tagged(tag)` the rows carrying the tag, and
//! `.changed()` the rows one of whose `T` components changed value since the
//! system's hook ran on the tick before (the components become tracked).
//! `for (id, t) in query` walks the rows in query order; `query.count()`
//! counts them; `query.update(f)` writes what the pure closure `f` returns
//! for each row, `f` compiled to a column kernel that runs a page at a time,
//! costing its operations' count in fuel per row.

use alloc::format;
use alloc::rc::Rc;
use alloc::vec::Vec;
use core::marker::PhantomData;

use viso_behavior::kernel::{BoundKernel, KernelFault, KernelScratch, Rows, Scalar, Side};
use viso_behavior::native::{
    Applied, Generic, KernelFn, NativeCx, NativeError, NativeFunction, NativeObject, Obj, TypeArg,
    TypeKey, TypeKeys, TypeParam, Vec3,
};
use viso_behavior::{FaultKind, Value};

use super::records::{COMPONENT_DERIVE, RecordLayout};
use super::{EntityId, GameWorld, Tag, world, world_view};
use super::{Tags, components};
use crate::storage::undo::UpdatePage;
use crate::storage::{Activities, ComponentId, FieldKind, Stamp, Store, TableId};

/// A query of `.vs` component records: the records each row holds, in the
/// query's order, and the filters.
pub struct GameQuery {
    pub(super) world: Obj<GameWorld>,
    /// Shared by the queries filtered from it: a filter copies none.
    pub(super) reads: Rc<[(ComponentId, Rc<RecordLayout>)]>,
    with: Rc<[ComponentId]>,
    without: Rc<[ComponentId]>,
    /// The tag bits a kept row carries all of.
    tag: Option<u64>,
    pub(super) changed: bool,
    /// Whether it yields the rows of every region, active or not.
    all_regions: bool,
    /// The box a kept row is placed within.
    within: Option<(Vec3, Vec3)>,
}

impl NativeObject for GameQuery {
    const PATH: &'static str = "viso::game::Query";
}

impl GameQuery {
    fn filtered(&self, f: impl FnOnce(&mut GameQuery)) -> GameQuery {
        let mut q = GameQuery {
            world: self.world.clone(),
            reads: self.reads.clone(),
            with: self.with.clone(),
            without: self.without.clone(),
            tag: self.tag,
            changed: self.changed,
            all_regions: self.all_regions,
            within: self.within,
        };
        f(&mut q);
        q
    }

    /// The components a matched table holds every one of.
    fn components(&self) -> impl Iterator<Item = ComponentId> + Clone + '_ {
        let tags = self.tag.map(|_| self.world.ids.tags);
        self.reads
            .iter()
            .map(|(c, _)| *c)
            .chain(self.with.iter().copied())
            .chain(tags)
    }

    /// The tables it matches, in query order, from the world's cache.
    fn matched(&self, store: &Store) -> Rc<[TableId]> {
        self.world
            .query_tables
            .borrow_mut()
            .get(store, self.components(), &self.without)
    }

    /// Calls `f` with each table the running hook's query yields, in query
    /// order, and where its rows are new from for `changed`: `None` when
    /// all of them are, as on the hook's first run, or for a region it last
    /// yielded longer ago than the activities tell.
    pub(super) fn each_table(&self, store: &Store, mut f: impl FnMut(TableId, Option<Stamp>)) {
        let tables = self.matched(store);
        let now = self.world.now();
        let (every, offset) = self.world.hook_rate.get();
        let tick = now.tick();
        let stamp = |t: u64| Stamp::at(t, now.phase(), now.order());
        let activity = (!self.all_regions)
            .then(|| store.resource::<Activities>())
            .flatten();
        let Some(a) = activity else {
            let since = due_before(tick, every, offset).map(stamp);
            for &t in tables.iter() {
                f(t, store.table(t).new_since(since));
            }
            return;
        };
        for &t in tables.iter() {
            let region = store.table(t).region();
            if !a.yields(region, tick, every, offset) {
                continue;
            }
            let since = match self.changed {
                true => a.yielded_before(region, tick, every, offset, 0).map(stamp),
                false => None,
            };
            f(t, store.table(t).new_since(since));
        }
    }

    /// Whether a row of page `p` of `t` may be kept: the page's cached
    /// bounds meet the box, if the query has one; an unplaced table's
    /// rows are never within it.
    pub(super) fn keeps_page(&self, store: &Store, t: TableId, p: usize) -> bool {
        let Some((min, max)) = self.within else {
            return true;
        };
        let placing = self.world.ids.placing();
        let table = &store.tables[t.0 as usize];
        placing.column(table).is_some_and(|column| {
            placing
                .page_bounds(table, column, p)
                .is_some_and(|b| components::meets(b, min, max))
        })
    }

    /// Whether row `r` of page `p` of `t` is kept by the row filters,
    /// `since` where `t`'s rows are new from.
    pub(super) fn keeps(
        &self,
        store: &Store,
        t: TableId,
        p: usize,
        r: usize,
        since: Option<Stamp>,
    ) -> bool {
        if let Some((min, max)) = self.within {
            let placing = self.world.ids.placing();
            let raw = &store.tables[t.0 as usize];
            let placed = placing
                .column(raw)
                .is_some_and(|c| components::within(placing.at(raw, c, p, r), min, max));
            if !placed {
                return false;
            }
        }
        let table = store.table(t);
        if let Some(bits) = self.tag {
            let tags = table.column::<Tags>(p).unwrap_or_default();
            if tags.get(r).is_none_or(|t| t.bits & bits != bits) {
                return false;
            }
        }
        if self.changed
            && let Some(since) = since
        {
            return self.reads.iter().any(|(c, _)| {
                table
                    .row_stamps(*c, p)
                    .is_none_or(|s| s.get(r).is_some_and(|&s| s > since))
            });
        }
        true
    }

    /// Makes the components `changed` compares tracked.
    pub(super) fn track(&self) {
        let mut store = self.world.store.borrow_mut();
        for (c, _) in self.reads.iter() {
            store.track(*c);
        }
    }

    fn count(&self) -> i64 {
        if self.changed {
            self.track();
        }
        let store = self.world.store.borrow();
        let mut n = 0;
        self.each_table(&store, |t, since| {
            let table = store.table(t);
            for p in 0..table.pages() {
                if !self.keeps_page(&store, t, p) {
                    continue;
                }
                if self.tag.is_none() && self.within.is_none() && (!self.changed || since.is_none())
                {
                    n += table.page_len(p) as i64;
                    continue;
                }
                n += (0..table.page_len(p))
                    .filter(|&r| self.keeps(&store, t, p, r, since))
                    .count() as i64;
            }
        });
        n
    }

    /// Each kept row's entity and its records, a tuple of them when the
    /// query names several.
    fn rows(&self) -> Vec<(EntityId, TypeArg<0>)> {
        if self.changed {
            self.track();
        }
        let store = self.world.store.borrow();
        let mut out = Vec::new();
        let mut bytes = Vec::new();
        self.each_table(&store, |t, since| {
            let table = store.table(t);
            for p in 0..table.pages() {
                if !self.keeps_page(&store, t, p) {
                    continue;
                }
                for (r, &id) in table.entities(p).iter().enumerate() {
                    if !self.keeps(&store, t, p, r, since) {
                        continue;
                    }
                    let mut read = |(c, layout): &(ComponentId, Rc<RecordLayout>)| {
                        bytes.clear();
                        bytes.resize(layout.layout.size as usize, 0);
                        match table.read_record(*c, p, r, &mut bytes) {
                            true => layout.read(&bytes),
                            false => Value::Nil,
                        }
                    };
                    let value = match &self.reads[..] {
                        [one] => read(one),
                        many => Value::record(
                            many.iter()
                                .map(&mut read)
                                .collect::<viso_behavior::Fields>(),
                        ),
                    };
                    out.push((id, TypeArg(value)));
                }
            }
        });
        out
    }

    /// Writes what the kernel of the closure `f` returns for each kept row
    /// into the records `outs` names.
    fn update(
        &self,
        cx: &mut NativeCx<'_>,
        outs: TypeKeys<0>,
        f: &Value,
    ) -> Result<(), NativeError> {
        let world = &*self.world;
        world.writer()?;
        let Value::Closure(closure) = f else {
            return Err(NativeError::new("`update` takes a closure"));
        };
        let mut writes = Vec::with_capacity(8);
        for key in outs.keys() {
            let (c, _) = world.component_of(key)?;
            let at = self
                .reads
                .iter()
                .position(|(r, _)| *r == c)
                .ok_or_else(|| {
                    NativeError::new("`update` writes a component its query does not read")
                })?;
            writes.push(at);
        }
        let kernel = world.bound_kernel(closure.func, &self.reads, &writes)?;
        // A result record the kernel writes every byte of needs no copy of
        // the old page under it.
        let mut whole = [false; 8];
        for (o, &w) in writes.iter().enumerate().take(8) {
            whole[o] = kernel.writes_whole(o as u8, self.reads[w].1.layout.size);
        }
        if self.changed {
            self.track();
        }
        // A scratch for each job, the first holding the captures.
        let mut scratches = world.kernel_scratches.borrow_mut();
        if scratches.len() < MAX_JOBS {
            scratches.resize_with(MAX_JOBS, KernelScratch::default);
        }
        kernel
            .capture(&mut scratches[0], &closure.captures)
            .map_err(NativeError::new)?;
        let reads: Vec<ComponentId> = self.reads.iter().map(|(c, _)| *c).collect();
        let sizes: Vec<usize> = self
            .reads
            .iter()
            .map(|(_, l)| l.layout.size as usize)
            .collect();
        // The tables and, by table, where its rows are new from.
        let mut tables = core::mem::take(&mut *world.update_tables.borrow_mut());
        tables.clear();
        let mut sinces = core::mem::take(&mut *world.update_sinces.borrow_mut());
        sinces.clear();
        self.each_table(&world.store.borrow(), |t, since| {
            tables.push(t.0);
            sinces.push(since);
        });
        let tags = world.ids.tags;
        let placing = world.ids.placing();
        let within = self.within;
        // What the rows run spent, by the arms each took, billed once the
        // update is done: a run past the budget faults the hook, whose
        // writes go with it.
        for s in scratches.iter_mut() {
            s.take_spent();
        }
        // The kernel compiled to Rust when the build installed its code.
        let code = cx.kernel_code(closure.func);
        let (tag, changed) = (self.tag, self.changed);
        let kernel: &BoundKernel = &kernel;
        let mut store = world.store.borrow_mut();
        let mut log = world.log.borrow_mut();
        let mut txn = store.resume(&mut log, world.now());
        let mut fault: Option<(EntityId, KernelFault)> = None;
        // SAFETY: null, or the schedule's pool, alive while this hook runs.
        let workers = unsafe { world.workers.get().as_ref() };
        // SAFETY: each page's records are the bound layouts', the kernel's
        // loads and stores within them; the fresh pages are distinct from
        // the old, and every row a filter drops gets its old record back; a
        // result `whole` marks gets every byte of each row from the kernel's
        // stores, made every row, or from that old record.
        let done = unsafe {
            txn.update_columns(
                &tables,
                &reads,
                &writes,
                &whole[..writes.len()],
                |table, p| {
                    // A page out of the box is not run, nor copied.
                    let kept = within.is_none_or(|(min, max)| {
                        placing.column(table).is_some_and(|c| {
                            placing
                                .page_bounds(table, c, p)
                                .is_some_and(|b| components::meets(b, min, max))
                        })
                    });
                    Ok(kept)
                },
                |pages| {
                    // One page's run: the kernel, then the rows a filter
                    // drops given their old records back.
                    let run_page = |scratch: &mut KernelScratch, page: &UpdatePage| {
                        // SAFETY: a table of the store, unchanged for the update.
                        let table = &*page.table;
                        let (p, rows) = (page.p, page.rows);
                        let inputs: [Rows<*const u8>; 8] = core::array::from_fn(|i| Rows {
                            at: page.ins[i],
                            stride: sizes.get(i).copied().unwrap_or(0),
                        });
                        let outputs: [Rows<*mut u8>; 8] = core::array::from_fn(|o| Rows {
                            at: page.outs[o],
                            stride: writes.get(o).map_or(0, |&w| sizes[w]),
                        });
                        match code {
                            Some(code) => kernel.run_code(code, scratch, rows, &inputs, &outputs),
                            None => kernel.run(scratch, rows, &inputs, &outputs),
                        }?;
                        let since = sinces[page.of];
                        if tag.is_some() || within.is_some() || (changed && since.is_some()) {
                            let placed = within.map(|(min, max)| (min, max, placing));
                            for r in 0..rows {
                                if keeps_raw(table, p, r, tags, tag, &reads, since, changed, placed)
                                {
                                    continue;
                                }
                                for (o, &w) in writes.iter().enumerate() {
                                    let size = sizes[w];
                                    core::ptr::copy_nonoverlapping(
                                        page.ins[w].add(r * size),
                                        page.outs[o].add(r * size),
                                        size,
                                    );
                                }
                            }
                        }
                        Ok::<(), KernelFault>(())
                    };
                    // Pages side by side on the workers when there are
                    // enough to pay the wake: each job a range of pages in
                    // order, so the first fault in row order is the first
                    // job's.
                    if pages.len() / PAGES_PER_JOB >= 2 {
                        world.spread.set(true);
                    }
                    let jobs = workers
                        .map_or(1, |w| w.threads())
                        .min(pages.len() / PAGES_PER_JOB)
                        .clamp(1, MAX_JOBS);
                    let first = if jobs == 1 {
                        let scratch = &mut scratches[0];
                        pages
                            .iter()
                            .enumerate()
                            .find_map(|(i, page)| run_page(scratch, page).err().map(|e| (i, e)))
                    } else {
                        let (head, rest) = scratches.split_at_mut(1);
                        for s in rest.iter_mut().take(jobs - 1) {
                            s.share_captures(&head[0]);
                        }
                        let mut found: [Option<(usize, KernelFault)>; MAX_JOBS] =
                            core::array::from_fn(|_| None);
                        let n = pages.len();
                        let run_page = &run_page;
                        let mut run: [Option<_>; MAX_JOBS] = core::array::from_fn(|_| None);
                        for ((j, (slot, found)), scratch) in run
                            .iter_mut()
                            .zip(found.iter_mut())
                            .enumerate()
                            .take(jobs)
                            .zip(head.iter_mut().chain(rest.iter_mut()))
                        {
                            let range = j * n / jobs..(j + 1) * n / jobs;
                            *slot = Some(move || {
                                *found = pages[range.clone()].iter().enumerate().find_map(
                                    |(i, page)| {
                                        run_page(scratch, page).err().map(|e| (range.start + i, e))
                                    },
                                );
                            });
                        }
                        workers
                            .expect("more than one job runs on the workers")
                            .run_beside(&mut run[..jobs], || ());
                        found.into_iter().flatten().next()
                    };
                    match first {
                        None => Ok(()),
                        Some((i, e)) => {
                            let page = &pages[i];
                            fault = Some(((*page.table).entities(page.p)[e.row], e));
                            Err(NativeError::new("fault"))
                        }
                    }
                },
            )
        };
        *world.update_tables.borrow_mut() = tables;
        *world.update_sinces.borrow_mut() = sinces;
        let spent: u64 = scratches.iter_mut().map(KernelScratch::take_spent).sum();
        match (done, fault) {
            (Ok(()), _) => cx.spend(spent),
            (Err(_), Some((id, e))) => Err(NativeError::new(format!(
                "`update` faulted at entity {}v{}: {}",
                id.index(),
                id.generation(),
                fault_text(e.kind)
            ))),
            (Err(e), None) => Err(e),
        }
    }
}

/// The most jobs an update's pages run in.
const MAX_JOBS: usize = 8;

/// The fewest pages a job of an update runs: fewer and the wake costs more
/// than the pages.
const PAGES_PER_JOB: usize = 4;

/// The last tick before `tick` a hook running one tick in `every`, spread
/// by `offset`, ran on.
pub(super) fn due_before(tick: u64, every: u32, offset: u32) -> Option<u64> {
    let every = u64::from(every.max(1));
    let t = tick.checked_sub(1)?;
    t.checked_sub((t + u64::from(offset)) % every)
}

/// By components and exclusions, the tables `.vs` queries matched, for the
/// store's tables as they were: found again when a table is added, or the
/// tables are dropped or taken again.
#[derive(Default)]
pub(crate) struct Matched {
    key: (u64, usize, u64),
    sets: Vec<MatchedSet>,
}

/// The components a query's tables hold, those they do not, and its tables.
type MatchedSet = (Vec<ComponentId>, Vec<ComponentId>, Rc<[TableId]>);

impl Matched {
    fn get(
        &mut self,
        store: &Store,
        all: impl Iterator<Item = ComponentId> + Clone,
        none: &[ComponentId],
    ) -> Rc<[TableId]> {
        let key = (
            store.layout_epoch(),
            store.tables(),
            store.last_table_uid(store.tables()),
        );
        if self.key != key {
            self.key = key;
            self.sets.clear();
        }
        let found = self
            .sets
            .iter()
            .find(|(a, n, _)| a.iter().copied().eq(all.clone()) && n[..] == *none);
        if let Some((.., tables)) = found {
            return tables.clone();
        }
        let all: Vec<ComponentId> = all.collect();
        let tables: Rc<[TableId]> = store.matching(&all, none).collect();
        self.sets.push((all, none.to_vec(), tables.clone()));
        tables
    }
}

/// [`GameQuery::keeps`] over a raw table, for `update`'s pages.
#[allow(clippy::too_many_arguments)]
fn keeps_raw(
    table: &crate::storage::table::Table,
    p: usize,
    r: usize,
    tags: ComponentId,
    tag: Option<u64>,
    reads: &[ComponentId],
    since: Option<Stamp>,
    changed: bool,
    within: Option<(Vec3, Vec3, components::Placing)>,
) -> bool {
    if let Some((min, max, placing)) = within {
        let placed = placing
            .column(table)
            .is_some_and(|c| components::within(placing.at(table, c, p, r), min, max));
        if !placed {
            return false;
        }
    }
    if let Some(bits) = tag {
        let Some(column) = table.meta.column(tags) else {
            return false;
        };
        // SAFETY: the column holds `Tags`, a row per entity of the page.
        let row = unsafe { &*table.column_page(column, p).ptr().cast::<Tags>().add(r) };
        if row.bits & bits != bits {
            return false;
        }
    }
    if changed && let Some(since) = since {
        return reads.iter().any(|&c| {
            table.meta.column(c).is_none_or(|column| {
                table
                    .row_stamps(column, p)
                    .is_none_or(|s| s.get(r).is_some_and(|&s| s > since))
            })
        });
    }
    true
}

fn fault_text(kind: FaultKind) -> &'static str {
    match kind {
        FaultKind::Overflow => "an integer overflowed",
        FaultKind::DivideByZero => "an integer was divided by zero",
        FaultKind::ShiftRange => "a shift amount was out of range",
        _ => "the kernel broke an invariant",
    }
}

/// How a component field's lane is stored, and where in the record.
fn lane_at(layout: &RecordLayout, field: u8, lane: u8) -> Option<(u32, Scalar)> {
    let f = layout.layout.fields.get(usize::from(field))?;
    let (scalar, lanes) = match f.kind {
        FieldKind::Bool => (Scalar::Bool, 1),
        FieldKind::I32 => (Scalar::I32, 1),
        FieldKind::U32 => (Scalar::U32, 1),
        FieldKind::I64 => (Scalar::I64, 1),
        FieldKind::U64 => (Scalar::U64, 1),
        FieldKind::F32 => (Scalar::F32, 1),
        FieldKind::F64 => (Scalar::F64, 1),
        FieldKind::Vec2 => (Scalar::F32, 2),
        FieldKind::Vec3 => (Scalar::F32, 3),
        FieldKind::Vec4 | FieldKind::Quat => (Scalar::F32, 4),
        _ => return None,
    };
    (lane < lanes).then(|| (f.offset + 4 * u32::from(lane), scalar))
}

/// A kernel bound to the records of a query and its result.
pub(super) struct BoundAt {
    chunk: u32,
    reads: Vec<ComponentId>,
    writes: Vec<usize>,
    kernel: Rc<BoundKernel>,
}

impl GameWorld {
    /// The kernel closure chunk `chunk` compiles to, bound to the records
    /// `reads` and the result's records, `writes` indexing `reads`.
    fn bound_kernel(
        &self,
        chunk: u32,
        reads: &[(ComponentId, Rc<RecordLayout>)],
        writes: &[usize],
    ) -> Result<Rc<BoundKernel>, NativeError> {
        let mut cache = self.kernels.borrow_mut();
        if let Some(k) = cache.iter().find(|k| {
            k.chunk == chunk
                && k.writes == writes
                && k.reads.iter().eq(reads.iter().map(|(c, _)| c))
        }) {
            return Ok(Rc::clone(&k.kernel));
        }
        let records = self.records.borrow();
        let kernel = records
            .kernels
            .iter()
            .find(|k| k.chunk == chunk)
            .ok_or_else(|| NativeError::new("`update`'s closure has no column kernel"))?;
        if usize::from(kernel.inputs) != reads.len() || usize::from(kernel.outputs) != writes.len()
        {
            return Err(NativeError::new(
                "`update`'s kernel does not match its query",
            ));
        }
        let bound = kernel
            .bind(|side, field, lane| match side {
                Side::Input(i) => lane_at(&reads.get(usize::from(i))?.1, field, lane),
                Side::Output(o) => {
                    lane_at(&reads.get(*writes.get(usize::from(o))?)?.1, field, lane)
                }
            })
            .map_err(|e| NativeError::new(format!("`update`'s kernel does not bind: {e}")))?;
        let bound = Rc::new(bound);
        cache.push(BoundAt {
            chunk,
            reads: reads.iter().map(|(c, _)| *c).collect(),
            writes: writes.to_vec(),
            kernel: Rc::clone(&bound),
        });
        Ok(bound)
    }
}

const SET: &[TypeParam] = &[TypeParam::set("T", COMPONENT_DERIVE)];
const RESULT: &[TypeParam] = &[TypeParam::set("U", COMPONENT_DERIVE)];
const COMPONENT: &[TypeParam] = &[TypeParam::new("C", COMPONENT_DERIVE)];

/// `world.query::<T>()`.
pub(super) const QUERY: NativeFunction = world(
    viso_behavior::native!(fn "query" |_cx, this: Obj<GameWorld>, key: TypeKeys<0>| -> Applied<GameQuery, Generic<0>> {
        let mut reads = Vec::new();
        for k in key.keys() {
            reads.push(this.component_of(k)?);
        }
        Ok(Applied(
            Obj::new(GameQuery {
                world: this.clone(),
                reads: reads.into(),
                with: Rc::from([]),
                without: Rc::from([]),
                tag: None,
                changed: false,
                all_regions: false,
                within: None,
            }),
            PhantomData,
        ))
    })
    .generic(SET).reads(0),
);

/// A query's methods.
pub(crate) static QUERY_METHODS: [NativeFunction; 10] = [
    world(
        viso_behavior::native!(fn "with" |_cx, this: Obj<GameQuery>, key: TypeKey<0>| -> Applied<GameQuery, TypeArg<0>> {
            let (c, _) = this.world.component_of(key.0)?;
            Ok(Applied(Obj::new(this.filtered(|q| q.with = q.with.iter().copied().chain([c]).collect())), PhantomData))
        })
        .generic(COMPONENT).reads(0),
    ),
    world(
        viso_behavior::native!(fn "without" |_cx, this: Obj<GameQuery>, key: TypeKey<0>| -> Applied<GameQuery, TypeArg<0>> {
            let (c, _) = this.world.component_of(key.0)?;
            Ok(Applied(Obj::new(this.filtered(|q| q.without = q.without.iter().copied().chain([c]).collect())), PhantomData))
        })
        .generic(COMPONENT).reads(0),
    ),
    world_view(
        viso_behavior::native!(fn "tagged" |_cx, this: Obj<GameQuery>, tag: Tag| -> Applied<GameQuery, TypeArg<0>> {
            Ok(Applied(
                Obj::new(this.filtered(|q| q.tag = Some(q.tag.unwrap_or(0) | tag.bit()))),
                PhantomData,
            ))
        }),
    ),
    world_view(
        viso_behavior::native!(fn "changed" |_cx, this: Obj<GameQuery>| -> Applied<GameQuery, TypeArg<0>> {
            Ok(Applied(Obj::new(this.filtered(|q| q.changed = true)), PhantomData))
        }),
    ),
    world_view(
        viso_behavior::native!(fn "within" |_cx, this: Obj<GameQuery>, min: Vec3, max: Vec3| -> Applied<GameQuery, TypeArg<0>> {
            Ok(Applied(Obj::new(this.filtered(|q| q.within = Some((min, max)))), PhantomData))
        }),
    ),
    world_view(
        viso_behavior::native!(fn "all_regions" |_cx, this: Obj<GameQuery>| -> Applied<GameQuery, TypeArg<0>> {
            Ok(Applied(Obj::new(this.filtered(|q| q.all_regions = true)), PhantomData))
        }),
    ),
    world_view(viso_behavior::native!(fn "count" |_cx, this: Obj<GameQuery>| -> i64 { Ok(this.count()) })),
    world_view(
        viso_behavior::native!(fn "rows" |_cx, this: Obj<GameQuery>| -> Vec<(EntityId, TypeArg<0>)> {
            Ok(this.rows())
        }),
    ),
    world(
        viso_behavior::native!(action "update" |cx, this: Obj<GameQuery>, key: TypeKeys<0>, f: KernelFn<TypeArg<0>, Generic<0>>| -> () {
            this.update(cx, key, &f.0)
        })
        .generic(RESULT).writes(0),
    ),
    super::cursor::CURSOR,
];
