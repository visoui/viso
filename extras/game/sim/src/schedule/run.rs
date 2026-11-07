//! The schedule: each phase's systems, put in order and batches, run over
//! a store, their commands committed at the phase's commit point.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt;

use super::access::{Access, Conflict};
use super::param::Run;
use super::plan::{Plan, Wait, order, plan};
use super::system::{IntoConfig, LabelId, System, SystemConfig, SystemError};
use crate::pool::{Pool, worker_index};
use crate::profile::{Epoch, SpanKind, TICK_THREAD};
use crate::storage::registry::Registry;
use crate::storage::{Stamp, Store};

/// The most jobs a batch posts at once.
const MAX_JOBS: usize = 64;

/// A phase of a tick, by its place in the tick.
pub trait PhaseLabel: 'static {
    const PHASE: u8;
}

/// What a timing is named by: a system's name, or a batch's place.
#[derive(Debug, Clone, Copy)]
pub(crate) enum SpanName<'a> {
    System(&'a str),
    /// Batch `at` of phase `phase`.
    Batch(u8, u32),
}

macro_rules! phases {
    ($($(#[$doc:meta])* $name:ident = $n:literal;)*) => {
        $(
            $(#[$doc])*
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
            pub struct $name;
            impl PhaseLabel for $name {
                const PHASE: u8 = $n;
            }
        )*
    };
}

phases! {
    /// Before the first tick.
    Startup = 0;
    /// The tick's gameplay.
    FixedUpdate = 1;
    /// After `FixedUpdate`, before the physics step.
    PrePhysics = 2;
    /// The physics plugin's systems.
    Physics = 3;
    /// The collision listeners.
    Collision = 4;
    /// After the physics step.
    PostPhysics = 5;
}

/// A system's reported fault.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fault {
    pub system: &'static str,
    /// The system's place in registration order, over every phase.
    pub index: usize,
    pub tick: u64,
    pub phase: u8,
    pub error: SystemError,
}

/// Why a phase cannot be planned or run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleError {
    /// Order constraints loop through these systems.
    Cycle(Vec<&'static str>),
    /// A constraint names what the phase does not hold.
    UnknownLabel { system: &'static str, label: String },
    /// More systems than a phase orders.
    TooMany(usize),
    /// A system panicked: a bug, which stops the session.
    Panicked(&'static str),
    /// Two parameters of one system, or two parts of one query, alias.
    Aliasing {
        system: &'static str,
        conflict: Conflict,
    },
    /// A Rust system is ordered before a `.vs` system, which runs first.
    BeforeVs { system: &'static str, label: String },
}

impl fmt::Display for ScheduleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ScheduleError::Cycle(s) => write!(f, "order constraints loop through {s:?}"),
            ScheduleError::UnknownLabel { system, label } => {
                write!(
                    f,
                    "`{system}` is ordered against `{label}`, which the phase does not hold"
                )
            }
            ScheduleError::TooMany(n) => write!(f, "{n} systems in one phase"),
            ScheduleError::Panicked(s) => write!(f, "system `{s}` panicked"),
            ScheduleError::Aliasing { system, conflict } => {
                write!(
                    f,
                    "`{system}` asks for {conflict:?} twice, once to write it"
                )
            }
            ScheduleError::BeforeVs { system, label } => write!(
                f,
                "`{system}` is ordered before `{label}`, but a phase's `.vs` systems run \
                 before its Rust systems"
            ),
        }
    }
}

impl core::error::Error for ScheduleError {}

struct Entry {
    system: alloc::boxed::Box<dyn System>,
    label: LabelId,
    after: Vec<LabelId>,
    before: Vec<LabelId>,
    sets: Vec<LabelId>,
    access: Option<Access>,
    /// The tick of its first run, since it was set up: before it,
    /// everything is new to it.
    first: Option<u64>,
    /// Its place in registration order in its phase.
    seq: usize,
    /// Its place in registration order over every phase.
    index: usize,
    /// What spreads its reduced ticks and those it runs on: from its name.
    offset: u32,
    /// The ticks apart it runs.
    every: u32,
    /// What its last run in a parallel batch returned; `Err` if it
    /// panicked.
    outcome: Option<Result<Result<(), SystemError>, ()>>,
    /// Its last run's start, length and thread, while timed.
    timing: Option<Timing>,
}

impl Entry {
    /// Whether it runs on tick `tick`.
    fn due(&self, tick: u64) -> bool {
        self.every <= 1
            || tick
                .wrapping_add(u64::from(self.offset))
                .is_multiple_of(u64::from(self.every))
    }

    /// Notes a run at `tick`: a tick run again after a rollback may come
    /// before the first.
    fn ran(&mut self, tick: u64) {
        self.first = Some(self.first.map_or(tick, |f| f.min(tick)));
    }
}

/// A run's start since profiling began, its length in nanoseconds, and the
/// thread it ran on.
type Timing = (u64, u64, u32);

#[derive(Default)]
struct PhaseSystems {
    /// In `system_order` once planned.
    entries: Vec<Entry>,
    /// Batches of positions in `system_order`.
    plan: Plan,
    planned: bool,
    /// Its last run's batches whose systems ran side by side: place,
    /// start and nanoseconds, while timed.
    batch_timings: Vec<(usize, u64, u64)>,
}

/// Each phase's systems.
#[derive(Default)]
pub struct Schedule {
    phases: Vec<PhaseSystems>,
    faults: Vec<Fault>,
    /// Worker threads besides the caller's, if more than one thread runs.
    pool: Option<Pool>,
    /// The workers are held spinning between phases.
    held: bool,
    /// The systems added, over every phase.
    added: usize,
    /// The `.vs` systems' full names, which `after` may name: they run
    /// before every Rust system of their phase.
    vs: Vec<String>,
    /// The clock each run is timed by, while profiling.
    epoch: Option<Epoch>,
    /// The registry the systems' component, event and resource ids are
    /// of, once set up.
    bound: Option<Arc<Registry>>,
}

impl Schedule {
    pub fn new() -> Schedule {
        Schedule::default()
    }

    /// Runs on `threads` threads, the caller's among them: a batch's
    /// systems side by side, a system alone in its batch spreading its
    /// `par_pages` over them. The results are those of one thread.
    pub fn set_threads(&mut self, threads: usize) {
        let held = self.held;
        self.hold_awake(false);
        self.pool = (threads > 1).then(|| Pool::new(threads - 1));
        self.hold_awake(held);
    }

    /// The worker pool, when more than one thread runs.
    pub(crate) fn pool(&self) -> Option<&Pool> {
        self.pool.as_ref()
    }

    /// Keeps the idle workers spinning between phases, as a tick's phases
    /// run back to back; off, the default, they sleep after each phase.
    /// A tick's driver holds them for the tick and lets them sleep between
    /// ticks.
    pub fn hold_awake(&mut self, on: bool) {
        if on == self.held {
            return;
        }
        self.held = on;
        if let Some(pool) = &self.pool {
            match on {
                true => pool.hold(),
                false => pool.release(),
            }
        }
    }

    /// The most ticks apart a system reading events runs (one not set up
    /// yet counts): the ticks of events kept for it to read them all.
    pub fn event_reader_every(&self) -> u32 {
        self.phases
            .iter()
            .flat_map(|p| &p.entries)
            .filter(|e| e.access.as_ref().is_none_or(Access::reads_events))
            .map(|e| e.every.max(1))
            .max()
            .unwrap_or(1)
    }

    pub fn threads(&self) -> usize {
        self.pool.as_ref().map_or(1, Pool::threads)
    }

    /// Adds a system to phase `P`. It is set up, ordered and planned when
    /// the phase next runs.
    pub fn add_systems<P: PhaseLabel, M>(&mut self, _phase: P, config: impl IntoConfig<M>) {
        let SystemConfig {
            system,
            after,
            before,
            sets,
            every,
        } = config.into_config();
        let phase = P::PHASE as usize;
        if self.phases.len() <= phase {
            self.phases.resize_with(phase + 1, PhaseSystems::default);
        }
        let p = &mut self.phases[phase];
        let seq = p.entries.len();
        let index = self.added;
        self.added += 1;
        let label = system.label();
        let offset = {
            let mut h = crate::storage::Hasher::new(0x6f66_6673_6574);
            h.bytes(label.name().as_bytes());
            h.finish() as u32
        };
        p.entries.push(Entry {
            seq,
            index,
            offset,
            every,
            label,
            system,
            after,
            before,
            sets,
            access: None,
            first: None,
            outcome: None,
            timing: None,
        });
        p.planned = false;
    }

    /// Names the `.vs` systems an `after` constraint may name.
    pub fn set_vs_systems(&mut self, names: Vec<String>) {
        if names != self.vs {
            self.vs = names;
            for p in &mut self.phases {
                p.planned = false;
            }
        }
    }

    /// Sets every system up again on the next run, as over a store of
    /// another lineage, whose ids may differ.
    pub fn reset(&mut self) {
        for p in &mut self.phases {
            p.planned = false;
            for e in &mut p.entries {
                e.access = None;
                e.first = None;
            }
        }
    }

    /// A schedule of fresh systems of the same functions, constraints and
    /// threads, none set up: what a shadow game runs.
    pub fn fork(&self) -> Schedule {
        let phases = self
            .phases
            .iter()
            .map(|p| {
                let mut entries: Vec<Entry> = p
                    .entries
                    .iter()
                    .map(|e| Entry {
                        system: e.system.fork(),
                        label: e.label.clone(),
                        after: e.after.clone(),
                        before: e.before.clone(),
                        sets: e.sets.clone(),
                        access: None,
                        first: None,
                        seq: e.seq,
                        index: e.index,
                        offset: e.offset,
                        every: e.every,
                        outcome: None,
                        timing: None,
                    })
                    .collect();
                entries.sort_by_key(|e| e.seq);
                PhaseSystems {
                    entries,
                    plan: Plan::default(),
                    planned: false,
                    batch_timings: Vec::new(),
                }
            })
            .collect();
        let mut fork = Schedule {
            phases,
            faults: Vec::new(),
            pool: None,
            held: false,
            added: self.added,
            vs: self.vs.clone(),
            epoch: None,
            bound: None,
        };
        fork.set_threads(self.threads());
        fork
    }

    /// Every system's name, in registration order.
    pub fn names(&self) -> Vec<&'static str> {
        let mut all: Vec<(usize, &'static str)> = self
            .phases
            .iter()
            .flat_map(|p| p.entries.iter().map(|e| (e.index, e.system.name())))
            .collect();
        all.sort_unstable();
        all.into_iter().map(|(_, n)| n).collect()
    }

    /// Whether phase `phase` holds a system.
    pub fn runs(&self, phase: u8) -> bool {
        self.phases
            .get(phase as usize)
            .is_some_and(|p| !p.entries.is_empty())
    }

    /// Whether no phase holds a system.
    pub fn is_empty(&self) -> bool {
        self.added == 0
    }

    /// The faults reported since the last call.
    pub fn take_faults(&mut self) -> Vec<Fault> {
        core::mem::take(&mut self.faults)
    }

    /// The batches of every phase together (`game.batches`): what a tick
    /// runs one after another, each batch's systems in parallel.
    pub fn batch_count(&self) -> usize {
        self.phases.iter().map(|p| p.plan.batches.len()).sum()
    }

    /// Phase `P`'s batches, as system names in `system_order`, and why each
    /// system waits for the one it waits for.
    pub fn batches<P: PhaseLabel>(&self) -> Vec<Vec<&'static str>> {
        let Some(p) = self.phases.get(P::PHASE as usize) else {
            return Vec::new();
        };
        p.plan
            .batches
            .iter()
            .map(|b| b.iter().map(|&i| p.entries[i].system.name()).collect())
            .collect()
    }

    /// Why phase `P`'s systems wait: each system's name, the one it waits
    /// for, and the reason.
    pub fn waits<P: PhaseLabel>(&self) -> Vec<(&'static str, &'static str, Wait)> {
        let Some(p) = self.phases.get(P::PHASE as usize) else {
            return Vec::new();
        };
        let name = |i: usize| p.entries[i].system.name();
        p.plan
            .waits
            .iter()
            .enumerate()
            .filter_map(|(i, w)| w.map(|(j, why)| (name(i), name(j), why)))
            .collect()
    }

    fn prepare(&mut self, phase: usize, store: &mut Store) -> Result<(), ScheduleError> {
        if let Some(bound) = &self.bound
            && !Arc::ptr_eq(bound, &store.registry)
        {
            if store.take_ids(bound) {
                self.bound = Some(store.registry.clone());
            } else {
                // The store's ids mean other things than the systems'
                // (a revision of another branch): set them all up again.
                for p in &mut self.phases {
                    p.planned = false;
                    for e in &mut p.entries {
                        e.access = None;
                    }
                }
                self.bound = None;
            }
        }
        let p = &mut self.phases[phase];
        if p.planned {
            return Ok(());
        }
        p.entries.sort_by_key(|e| e.seq);
        for e in &mut p.entries {
            if e.access.is_none() {
                let access = e.system.init(store);
                if let Some(conflict) = access.clash() {
                    return Err(ScheduleError::Aliasing {
                        system: e.system.name(),
                        conflict,
                    });
                }
                e.access = Some(access);
            }
        }
        let n = p.entries.len();
        if n > Stamp::SYSTEMS as usize {
            return Err(ScheduleError::TooMany(n));
        }
        // A label names the systems of that label or set.
        let named = |label: &LabelId| -> Vec<usize> {
            (0..n)
                .filter(|&i| p.entries[i].label == *label || p.entries[i].sets.contains(label))
                .collect()
        };
        let mut edges = Vec::new();
        for (i, e) in p.entries.iter().enumerate() {
            for (labels, after) in [(&e.after, true), (&e.before, false)] {
                for label in labels {
                    let others = named(label);
                    if let LabelId::Vs(name) = label
                        && others.is_empty()
                        && self.vs.iter().any(|v| v == name)
                    {
                        if !after {
                            return Err(ScheduleError::BeforeVs {
                                system: e.system.name(),
                                label: name.clone(),
                            });
                        }
                        continue;
                    }
                    if others.is_empty() {
                        return Err(ScheduleError::UnknownLabel {
                            system: e.system.name(),
                            label: String::from(label.name()),
                        });
                    }
                    for j in others {
                        edges.push(if after { (j, i) } else { (i, j) });
                    }
                }
            }
        }
        let order = order(n, &edges).map_err(|c| {
            ScheduleError::Cycle(
                c.systems
                    .iter()
                    .map(|&i| p.entries[i].system.name())
                    .collect(),
            )
        })?;
        let mut position = alloc::vec![0; n];
        for (k, &i) in order.iter().enumerate() {
            position[i] = k;
        }
        let mut after: Vec<Vec<usize>> = (0..n).map(|_| Vec::new()).collect();
        for &(a, b) in &edges {
            after[position[b]].push(position[a]);
        }
        // The entries in `system_order`.
        let mut slots: Vec<Option<Entry>> = p.entries.drain(..).map(Some).collect();
        p.entries.extend(
            order
                .iter()
                .map(|&i| slots[i].take().expect("a permutation")),
        );
        let access: Vec<Access> = p
            .entries
            .iter()
            .map(|e| e.access.clone().expect("initialized"))
            .collect();
        p.plan = plan(&access, &after);
        for (k, e) in p.entries.iter_mut().enumerate() {
            if let Some(c) = e.system.commands() {
                c.writer = k as u32;
            }
        }
        p.planned = true;
        self.bound = Some(store.registry.clone());
        Ok(())
    }

    /// Times each system's and batch's run by `epoch`, or none.
    pub(crate) fn set_timing(&mut self, epoch: Option<Epoch>) {
        self.epoch = epoch;
        if epoch.is_none() {
            for p in &mut self.phases {
                p.batch_timings.clear();
                for e in &mut p.entries {
                    e.timing = None;
                }
            }
        }
    }

    /// Hands each timing of phase `phase`'s last run to `f` — name, kind,
    /// start, nanoseconds, thread: the batches run side by side (named by
    /// their place, [`SpanName::Batch`]), then the systems in
    /// `system_order` — and forgets them.
    pub(crate) fn take_timings(
        &mut self,
        phase: u8,
        mut f: impl FnMut(SpanName<'_>, SpanKind, u64, u64, u32),
    ) {
        let Some(p) = self.phases.get_mut(phase as usize) else {
            return;
        };
        for (at, start, nanos) in p.batch_timings.drain(..) {
            let name = SpanName::Batch(phase, at as u32);
            f(name, SpanKind::Batch, start, nanos, TICK_THREAD);
        }
        for e in &mut p.entries {
            if let Some((start, nanos, thread)) = e.timing.take() {
                f(
                    SpanName::System(e.system.name()),
                    SpanKind::Rust,
                    start,
                    nanos,
                    thread,
                );
            }
        }
    }

    /// Runs phase `P` of `tick`: its systems batch by batch, each at its
    /// stamp, then their commands at the commit point in `system_order`.
    pub fn run<P: PhaseLabel>(
        &mut self,
        store: &mut Store,
        tick: u64,
    ) -> Result<(), ScheduleError> {
        self.run_at(P::PHASE, store, tick, 0, |_| {})
    }

    /// Runs phase `phase` of `tick` as [`run`](Self::run) does, its systems'
    /// stamps `offset` places on, after the `.vs` systems of the phase; at
    /// the commit point `before` commits what comes before them in
    /// `system_order`.
    pub fn run_at(
        &mut self,
        phase: u8,
        store: &mut Store,
        tick: u64,
        offset: u16,
        before: impl FnOnce(&mut Store),
    ) -> Result<(), ScheduleError> {
        let phase_label = phase;
        let phase = phase as usize;
        if phase >= self.phases.len() || self.phases[phase].entries.is_empty() {
            store.set_stamp(Stamp::commit(tick, phase_label).max(store.stamp()));
            before(store);
            return Ok(());
        }
        if let Err(e) = self.prepare(phase, store) {
            store.set_stamp(Stamp::commit(tick, phase_label).max(store.stamp()));
            before(store);
            return Err(e);
        }
        let p = &mut self.phases[phase];
        let shared: &Store = store;
        let pool = self.pool.as_ref();
        let epoch = self.epoch;
        // The workers spin between the phase's batches, and sleep after
        // unless held.
        let _awake = pool.map(Pool::awake);
        let mut panicked = None;
        for (at, batch) in p.plan.batches.iter().enumerate() {
            if panicked.is_some() {
                break;
            }
            let batch_start = epoch
                .filter(|_| batch.len() > 1 && pool.is_some())
                .map(|c| c.now());
            // What a run looks from is a function of the tick, so a tick
            // run again after a rollback looks from where it did the first
            // time.
            let run = |k: usize, e: &Entry, pool: Option<&Pool>| {
                let order = offset.saturating_add(k as u16);
                let mut run = Run {
                    tick,
                    stamp: Stamp::at(tick, phase_label, order).max(shared.stamp()),
                    since: Run::NEVER,
                    pool: pool.map_or(core::ptr::null(), |p| p as *const Pool),
                    phase: phase_label,
                    order,
                    every: e.every.max(1),
                    offset: e.offset,
                    first: e.first,
                };
                run.since = run.due_before(tick).map_or(Run::NEVER, |t| run.stamp_at(t));
                run
            };
            match pool.filter(|_| batch.len() > 1) {
                None => {
                    for &k in batch {
                        let e = &mut p.entries[k];
                        if !e.due(tick) {
                            continue;
                        }
                        let run = run(k, e, if batch.len() == 1 { pool } else { None });
                        let system = &mut e.system;
                        let start = epoch.map(|c| c.now());
                        // SAFETY: the batch's systems conflict with none of
                        // the others, and run one at a time here.
                        let outcome =
                            std::panic::catch_unwind(core::panic::AssertUnwindSafe(|| unsafe {
                                system.run(shared, &run)
                            }))
                            .map_err(|_| ());
                        e.timing = timed(epoch, start, TICK_THREAD);
                        e.outcome = Some(outcome);
                        e.ran(tick);
                    }
                }
                Some(pool) => {
                    // The batch's entries, each lent to one job.
                    let mut next = batch.iter().copied().peekable();
                    let mut mine = p
                        .entries
                        .iter_mut()
                        .enumerate()
                        .filter(|(i, _)| {
                            let take = next.peek() == Some(i);
                            if take {
                                next.next();
                            }
                            take
                        })
                        .filter(|(_, e)| e.due(tick));
                    loop {
                        let mut jobs: [Option<_>; MAX_JOBS] = core::array::from_fn(|_| None);
                        let mut n = 0;
                        for slot in jobs.iter_mut() {
                            let Some((k, e)) = mine.next() else { break };
                            let run = run(k, e, None);
                            *slot = Some(move || {
                                let system = &mut e.system;
                                let start = epoch.map(|c| c.now());
                                // SAFETY: the batch's systems conflict with
                                // none of the others.
                                let outcome =
                                    std::panic::catch_unwind(core::panic::AssertUnwindSafe(
                                        || unsafe { system.run(shared, &run) },
                                    ))
                                    .map_err(|_| ());
                                e.timing = timed(epoch, start, worker_index());
                                e.outcome = Some(outcome);
                                e.ran(tick);
                            });
                            n += 1;
                        }
                        if n == 0 {
                            break;
                        }
                        pool.run_beside(&mut jobs[..n], || ());
                    }
                }
            }
            // SAFETY: the batch is done: no query of it runs.
            unsafe { shared.settle_writes() };
            if let (Some(clock), Some(start)) = (epoch, batch_start) {
                p.batch_timings
                    .push((at, start, clock.now().saturating_sub(start)));
            }
            // Faults in `system_order`.
            for &k in batch {
                let e = &mut p.entries[k];
                match e.outcome.take() {
                    Some(Ok(Ok(()))) | None => {}
                    Some(Ok(Err(error))) => self.faults.push(Fault {
                        system: e.system.name(),
                        index: e.index,
                        tick,
                        phase: phase_label,
                        error,
                    }),
                    Some(Err(())) => panicked = panicked.or(Some(e.system.name())),
                }
            }
        }
        // The nodes the systems opened for writes close.
        store.close_writes();
        store.set_stamp(Stamp::commit(tick, phase_label).max(store.stamp()));
        before(store);
        // The entries are in `system_order`.
        store.commit(p.entries.iter_mut().filter_map(|e| e.system.commands()));
        match panicked {
            Some(name) => Err(ScheduleError::Panicked(name)),
            None => Ok(()),
        }
    }
}

/// A run from `start` to now on `thread`, while timed.
fn timed(epoch: Option<Epoch>, start: Option<u64>, thread: u32) -> Option<Timing> {
    let (clock, start) = (epoch?, start?);
    Some((start, clock.now().saturating_sub(start), thread))
}
