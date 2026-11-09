//! The `.vs` systems' fixed hooks run in batches on the Rust systems'
//! worker threads: a run of consecutive hooks of different systems whose
//! access sets do not meet — none writes what another reads or writes —
//! runs at once, each hook on its system's side, a scheduler of its own
//! over a sibling of the game's VM and a fork of its world. The game then
//! takes back what each wrote: the columns and event queues, the commands,
//! the states, the faults, the fuel, the Presentation commands and, while
//! it profiles, each hook's span, in hook order.
//!
//! A batch takes a hook past others it does not meet, which then run after
//! it: none of them reads what it writes or writes what it reads, so the
//! order between them changes nothing. Every write keeps the stamp of its
//! system's place, the faults are kept in hook order, and the world comes
//! out the same on any number of threads.

use alloc::boxed::Box;
use alloc::vec::Vec;

use viso_behavior::codec::{read_value, write_value};
use viso_behavior::{HookAccess, Instance, Module, Text};
use viso_ende::{Decoder, Encoder};

use super::publish::write_command;
use super::{CommandKey, FixedFrame, Hook, Phase, Scheduler, SystemFault, object};
use crate::physics::Arcade;
use crate::pool::worker_index;
use crate::profile::{Epoch, SpanKind};
use crate::storage::{ComponentId, EventId};
use crate::world::{COMPONENT_DERIVE, EVENT_DERIVE};

/// A scheduler running some systems' hooks beside the game's, on one
/// worker at a time.
struct Side {
    scheduler: Box<Scheduler>,
    /// The batch's hooks it runs: each one's place in the batch.
    hooks: Vec<(usize, Hook)>,
    /// What each of them left, by place in `hooks`.
    outs: Vec<HookOut>,
    /// The components and events they write, and the systems they are of.
    components: Vec<ComponentId>,
    events: Vec<EventId>,
    writers: Vec<usize>,
    /// The game's profiling clock, while it profiles.
    epoch: Option<Epoch>,
}

// SAFETY: every `Rc` a side holds is of its own graph: its VM is a sibling
// decoded from the module's encoding, its instances and contexts are that
// VM's and its own, and its world is a fork of the game's store (`Send`)
// with its records copied. The game reaches into a side only between
// batches, while no worker runs it, and moves values across only encoded
// or detached (`Value::detached`): fresh, each count held once, by the
// value moved.
unsafe impl Send for Side {}

/// What one hook run on a side left for the game.
#[derive(Default)]
struct HookOut {
    faults: Vec<SystemFault>,
    /// Its Presentation commands, encoded.
    commands: Vec<u8>,
    fuel: u64,
    /// The states it wrote, by slot, [detached](viso_behavior::Value::detached)
    /// on the side: the game's instance takes them as they are.
    states: Vec<(usize, viso_behavior::Value)>,
    /// Whether an `update` of it would have run its pages on the workers.
    spread: bool,
    /// When it began and how long it took, and the worker it ran on, while
    /// the game profiles.
    span: Option<(u64, u64, u32)>,
}

/// A system's side.
#[derive(Clone, Copy)]
struct Home {
    side: usize,
    /// The game's instance's changes the side's was last given, `None` when
    /// it has not been or the game's was set from outside since.
    synced: Option<u64>,
}

/// The sides of a game running its fixed hooks in batches.
pub(super) struct Sides {
    /// The build the sides run; `None` when they could not be made.
    build: u64,
    sides: Vec<Side>,
    /// By system: its side, once given one.
    homes: Vec<Option<Home>>,
    /// The side the next system is given.
    next: usize,
    /// By fixed hook: its access, when it may run on a side.
    access: Box<[Option<HookAccess>]>,
    /// The batch being formed: by place, the hook's index, side and place
    /// on it.
    batch: Vec<(usize, usize, usize)>,
    reads: Vec<(Text, u32)>,
    writes: Vec<(Text, u32)>,
    /// What the hooks a batch passes over reach: a later hook joins only
    /// when it meets none of them either.
    passed_reads: Vec<(Text, u32)>,
    passed_writes: Vec<(Text, u32)>,
    /// The bytes states cross in.
    bytes: Encoder,
}

impl Sides {
    /// Forgets what each side's instances were given: the game's were set
    /// from outside a transaction.
    pub(super) fn forget_states(&mut self) {
        for home in self.homes.iter_mut().flatten() {
            home.synced = None;
        }
    }
}

/// The access of fixed hook `hook` of `module`, when it may run on a side:
/// not a quick hook, of a system with no other fixed hook, no `@local`
/// state and no state its snapshot lacks, reaching only components and
/// events.
fn side_access(module: &Module, hook: &Hook, fixed: &[Hook], states: usize) -> Option<HookAccess> {
    let system = &module.systems()[hook.system];
    let alone = fixed.iter().filter(|h| h.system == hook.system).count() == 1;
    if hook.quick || !alone || !system.locals.is_empty() || system.snapshot.len() != states {
        return None;
    }
    let at = system.hooks.iter().position(|&(_, c)| c == hook.chunk)?;
    let access = system.access.get(at)?;
    let known = |(d, _): &(Text, u32)| &**d == COMPONENT_DERIVE || &**d == EVENT_DERIVE;
    (!access.all && access.reads.iter().all(known) && access.writes.iter().all(known))
        .then(|| access.clone())
}

/// Whether the sorted `a` and `b` share a key.
fn meet(a: &[(Text, u32)], b: &[(Text, u32)]) -> bool {
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            core::cmp::Ordering::Less => i += 1,
            core::cmp::Ordering::Greater => j += 1,
            core::cmp::Ordering::Equal => return true,
        }
    }
    false
}

/// Merges the sorted `add` into the sorted `into`.
fn merge(into: &mut Vec<(Text, u32)>, add: &[(Text, u32)]) {
    for k in add {
        if let Err(at) = into.binary_search(k) {
            into.insert(at, k.clone());
        }
    }
}

/// Copies the states of `snapshot` from `from` into `to`, through `bytes`:
/// each instance keeps its own graph's values.
fn copy_states(
    bytes: &mut Encoder,
    from: &Instance,
    slots: impl Iterator<Item = usize> + Clone,
    mut set: impl FnMut(usize, viso_behavior::Value),
) {
    bytes.clear();
    for slot in slots.clone() {
        write_value(bytes, &from.states()[slot]);
    }
    let mut dec = Decoder::new(bytes.as_bytes());
    for slot in slots {
        match read_value(&mut dec) {
            Ok(value) => set(slot, value),
            Err(_) => break,
        }
    }
}

impl Scheduler {
    /// Whether the fixed hooks may run in batches: on more than one thread,
    /// in a game that runs its ticks.
    fn batches_hooks(&self) -> bool {
        self.shown.is_none() && self.systems.pool().is_some_and(|p| p.threads() > 1)
    }

    /// The sides for this build, made when it has none yet.
    fn sides_for_build(&mut self) -> Option<Box<Sides>> {
        let threads = self.systems.pool().map_or(1, |p| p.threads());
        if let Some(sides) = self.sides.take() {
            let made = sides.sides.len() == threads || sides.sides.is_empty();
            if sides.build == self.build && made {
                return Some(sides);
            }
        }
        let module = self.vm.module().clone();
        let access: Box<[Option<HookAccess>]> = (self.hooks.fixed.iter())
            .map(|h| {
                let states = self.instances[h.system].states().len();
                side_access(&module, h, &self.hooks.fixed, states)
            })
            .collect();
        // A build whose hooks never batch, or whose sides could not be
        // made, runs them here.
        let mut sides = Vec::with_capacity(threads);
        if access.iter().flatten().count() >= 2 {
            for _ in 0..threads {
                let Some(side) = self.side() else {
                    sides.clear();
                    break;
                };
                sides.push(side);
            }
        }
        Some(Box::new(Sides {
            build: self.build,
            sides,
            homes: vec![None; module.systems().len()],
            next: 0,
            access,
            batch: Vec::new(),
            reads: Vec::new(),
            writes: Vec::new(),
            passed_reads: Vec::new(),
            passed_writes: Vec::new(),
            bytes: Encoder::new(),
        }))
    }

    /// A side for this build's systems.
    fn side(&self) -> Option<Side> {
        let vm = self.vm.sibling().ok()?;
        let mut scheduler = Scheduler::assemble(vm, self.seed, Box::new(Arcade::default())).ok()?;
        scheduler.persist = None;
        scheduler.outbox = None;
        scheduler.vm.defer_presentation(true);
        Some(Side {
            scheduler: Box::new(scheduler),
            hooks: Vec::new(),
            outs: Vec::new(),
            components: Vec::new(),
            events: Vec::new(),
            writers: Vec::new(),
            epoch: None,
        })
    }

    /// Runs the tick's fixed hooks: in batches on the sides where they may,
    /// one after another on this thread where not.
    pub(super) fn run_fixed_hooks(&mut self) {
        self.hooks_beside = 0;
        let mut sides = self
            .batches_hooks()
            .then(|| self.sides_for_build())
            .flatten();
        let first_fault = self.faults.len();
        // By fault from `first_fault`, the hook that left it.
        let mut fault_hooks: Vec<usize> = Vec::new();
        let mut done = core::mem::take(&mut self.hooks_done);
        done.clear();
        done.resize(self.hooks.fixed.len(), false);
        for i in 0..self.hooks.fixed.len() {
            if done[i] {
                continue;
            }
            if let Some(s) = &mut sides {
                self.run_batch(s, i, &mut done, first_fault, &mut fault_hooks);
                if done[i] {
                    continue;
                }
            }
            let hook = self.hooks.fixed[i];
            let arg = if hook.quick {
                self.cx.quick_frame.clone()
            } else {
                self.cx.fixed_frame.clone()
            };
            self.world.spread.set(false);
            self.run_hook(hook, arg, Phase::Tick);
            let left = self.faults.len() - first_fault - fault_hooks.len();
            fault_hooks.extend(core::iter::repeat_n(i, left));
            if self.world.spread.get()
                && let Some(s) = &mut sides
            {
                s.access[i] = None;
            }
            done[i] = true;
        }
        self.hooks_done = done;
        // A batch ran hooks past others: the faults go back in hook order.
        if !fault_hooks.is_sorted() {
            let mut faults: Vec<_> = self.faults.drain(first_fault..).zip(fault_hooks).collect();
            faults.sort_by_key(|&(_, i)| i);
            self.faults.extend(faults.into_iter().map(|(f, _)| f));
        }
        if sides.is_some() {
            self.sides = sides;
        }
    }

    /// Runs a batch of the fixed hooks not `done` from `start`, when at
    /// least two of them may run at once, marking them done; nothing when
    /// they may not. A hook another meets, or one with commands waiting,
    /// stays for this thread, and the batch goes on past it with the hooks
    /// that meet neither the batch nor any it passed; one that may not run
    /// on a side ends it. The faults left are each tagged with its hook.
    fn run_batch(
        &mut self,
        sides: &mut Sides,
        start: usize,
        done: &mut [bool],
        first_fault: usize,
        fault_hooks: &mut Vec<usize>,
    ) {
        if sides.sides.is_empty() {
            return;
        }
        let module = self.vm.module().clone();
        let tick = self.clock.tick();
        sides.batch.clear();
        sides.reads.clear();
        sides.writes.clear();
        sides.passed_reads.clear();
        sides.passed_writes.clear();
        for (at, &was) in done.iter().enumerate().skip(start) {
            if was {
                continue;
            }
            let hook = self.hooks.fixed[at];
            let Some(access) = &sides.access[at] else {
                break;
            };
            if !module.systems()[hook.system].runs_on(tick) {
                continue;
            }
            let meets = |reads: &[(Text, u32)], writes: &[(Text, u32)]| {
                meet(&access.writes, reads)
                    || meet(&access.writes, writes)
                    || meet(&access.reads, writes)
            };
            if !self.world.commands_empty(hook.system)
                || meets(&sides.reads, &sides.writes)
                || meets(&sides.passed_reads, &sides.passed_writes)
            {
                merge(&mut sides.passed_reads, &access.reads);
                merge(&mut sides.passed_writes, &access.writes);
                continue;
            }
            merge(&mut sides.reads, &access.reads);
            merge(&mut sides.writes, &access.writes);
            sides.batch.push((at, 0, 0));
        }
        if sides.batch.len() < 2 {
            return;
        }
        for side in &mut sides.sides {
            side.hooks.clear();
            side.components.clear();
            side.events.clear();
            side.writers.clear();
        }
        // Each hook to its system's side, its written records by store id.
        for b in 0..sides.batch.len() {
            let hook = self.hooks.fixed[sides.batch[b].0];
            let home = *sides.homes[hook.system].get_or_insert_with(|| {
                let side = sides.next % sides.sides.len();
                sides.next += 1;
                Home { side, synced: None }
            });
            let side = &mut sides.sides[home.side];
            sides.batch[b].1 = home.side;
            sides.batch[b].2 = side.hooks.len();
            side.hooks.push((b, hook));
            side.writers.push(hook.system);
            let access = sides.access[sides.batch[b].0]
                .as_ref()
                .expect("a batch's hook");
            if !self
                .world
                .record_ids(&access.writes, &mut side.components, &mut side.events)
            {
                return;
            }
        }
        // On one side, a batch would only cost the fork.
        if sides.sides.iter().filter(|s| !s.hooks.is_empty()).count() < 2 {
            return;
        }
        // The sides fork the world and take the states their systems'
        // instances lack, here, while no worker runs.
        let frame = object::<FixedFrame>(&self.cx.fixed_frame);
        let epoch = self.profiler.as_ref().map(|p| p.epoch);
        for (s, side) in sides.sides.iter_mut().enumerate() {
            if side.hooks.is_empty() {
                continue;
            }
            side.epoch = epoch;
            let at = &mut side.scheduler;
            at.world.fork_from(&self.world);
            at.clock.rewind(tick);
            at.budget = self.budget;
            at.fuel = 0;
            object::<FixedFrame>(&at.cx.fixed_frame).copy_from(frame);
            side.outs.resize_with(side.hooks.len(), HookOut::default);
            for &(_, hook) in &side.hooks {
                let home = sides.homes[hook.system].as_mut().expect("a home");
                debug_assert_eq!(home.side, s);
                let main = &self.instances[hook.system];
                if home.synced == Some(main.changes()) {
                    continue;
                }
                let theirs = &mut at.instances[hook.system];
                let slots = module.systems()[hook.system]
                    .snapshot
                    .iter()
                    .map(|s| s.slot as usize);
                // Copied here, while the side is idle: detached where they
                // can be, else encoded.
                let detached: Option<Vec<_>> = (slots.clone())
                    .map(|slot| main.states()[slot].detached().map(|v| (slot, v)))
                    .collect();
                match detached {
                    Some(values) => {
                        for (slot, value) in values {
                            theirs.set_state(slot, value);
                        }
                    }
                    None => copy_states(&mut sides.bytes, main, slots, |slot, v| {
                        theirs.set_state(slot, v)
                    }),
                }
                theirs.clear_dirty();
                home.synced = Some(main.changes());
            }
        }
        let pool = self.systems.pool().expect("batches run on the workers");
        let mut jobs: Vec<Option<_>> = (sides.sides.iter_mut())
            .filter(|side| !side.hooks.is_empty())
            .map(|side| Some(move || side.run()))
            .collect();
        pool.run_beside(&mut jobs, || ());
        drop(jobs);
        self.hooks_beside += sides.batch.len() as u64;
        // What each hook left, in hook order.
        let mut dec_bytes = Vec::new();
        for b in 0..sides.batch.len() {
            let (at, s, j) = sides.batch[b];
            let system = sides.sides[s].hooks[j].1.system;
            let out = &mut sides.sides[s].outs[j];
            // A hook whose `update` has the pages to spread runs here from
            // now on, its pages on every worker.
            if out.spread {
                sides.access[at] = None;
            }
            self.fuel = self.fuel.saturating_add(out.fuel);
            fault_hooks.extend(core::iter::repeat_n(at, out.faults.len()));
            self.faults.append(&mut out.faults);
            done[at] = true;
            if let (Some(profiler), Some((start, nanos, thread))) = (&mut self.profiler, out.span) {
                let name = &*module.layout(module.systems()[system].component).name;
                let id = profiler.intern(name);
                profiler.span_at(id, SpanKind::System, start, nanos, thread);
            }
            dec_bytes.clear();
            dec_bytes.append(&mut out.commands);
            let mut dec = Decoder::new(&dec_bytes);
            while dec.remaining() > 0 {
                let Some((_, command)) = self.read_command(&mut dec) else {
                    break;
                };
                let sequence = &mut self.sequences[system];
                let key = CommandKey {
                    tick,
                    system,
                    sequence: *sequence,
                };
                *sequence += 1;
                self.commands.push((key, command));
            }
            out.commands = core::mem::take(&mut dec_bytes);
            out.commands.clear();
        }
        for side in &mut sides.sides {
            if side.hooks.is_empty() {
                continue;
            }
            let at = &mut side.scheduler;
            self.world
                .take_from(&at.world, &side.components, &side.events, &side.writers);
            for (j, &(_, hook)) in side.hooks.iter().enumerate() {
                let theirs = &mut at.instances[hook.system];
                let main = &mut self.instances[hook.system];
                for (slot, value) in side.outs[j].states.drain(..) {
                    main.take_state(slot, value);
                }
                if theirs.dirty().next().is_some() {
                    let dirty: Vec<usize> = theirs.dirty().collect();
                    copy_states(&mut sides.bytes, theirs, dirty.into_iter(), |slot, v| {
                        main.take_state(slot, v)
                    });
                    theirs.clear_dirty();
                }
                if let Some(home) = &mut sides.homes[hook.system] {
                    home.synced = Some(main.changes());
                }
            }
        }
        debug_assert_eq!(self.faults.len() - first_fault, fault_hooks.len());
    }
}

impl Side {
    /// Runs its hooks of the batch, keeping what each left.
    fn run(&mut self) {
        let at = &mut *self.scheduler;
        for (j, &(_, hook)) in self.hooks.iter().enumerate() {
            let fuel = at.fuel;
            at.sequences.fill(0);
            let arg = at.cx.fixed_frame.clone();
            at.world.spread.set(false);
            let start = self.epoch.map(|e| e.now());
            at.run_hook(hook, arg, Phase::Tick);
            let out = &mut self.outs[j];
            out.span = self
                .epoch
                .zip(start)
                .map(|(e, start)| (start, e.now().saturating_sub(start), worker_index()));
            out.spread = at.world.spread.get();
            out.fuel = at.fuel - fuel;
            out.faults.append(&mut at.faults);
            let mut enc = Encoder::from_vec(core::mem::take(&mut out.commands));
            for (_, command) in at.commands.drain(..) {
                write_command(&mut enc, hook.system, &command);
            }
            out.commands = enc.into_bytes();
            // The states it wrote, copied here, on this thread; one holding
            // a closure or a handle crosses encoded instead.
            let instance = &mut at.instances[hook.system];
            out.states.clear();
            let mut whole = true;
            for slot in instance.dirty() {
                match instance.states()[slot].detached() {
                    Some(value) => out.states.push((slot, value)),
                    None => {
                        whole = false;
                        break;
                    }
                }
            }
            match whole {
                true => instance.clear_dirty(),
                false => out.states.clear(),
            }
        }
    }
}
