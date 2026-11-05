//! The schedule: each phase's systems, put in order and batches, run over
//! a store, their commands committed at the phase's commit point.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use super::access::Access;
use super::param::Run;
use super::plan::{Plan, Wait, order, plan};
use super::system::{IntoConfig, LabelId, System, SystemConfig, SystemError};
use crate::storage::{Stamp, Store};

/// A phase of a tick, by its place in the tick.
pub trait PhaseLabel: 'static {
    const PHASE: u8;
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
    /// The stamp of its last run.
    last: Stamp,
    /// Its place in registration order.
    seq: usize,
}

#[derive(Default)]
struct PhaseSystems {
    /// In `system_order` once planned.
    entries: Vec<Entry>,
    /// Batches of positions in `system_order`.
    plan: Plan,
    planned: bool,
}

/// Each phase's systems.
#[derive(Default)]
pub struct Schedule {
    phases: Vec<PhaseSystems>,
    faults: Vec<Fault>,
}

impl Schedule {
    pub fn new() -> Schedule {
        Schedule::default()
    }

    /// Adds a system to phase `P`. It is set up, ordered and planned when
    /// the phase next runs.
    pub fn add_systems<P: PhaseLabel, M>(&mut self, _phase: P, config: impl IntoConfig<M>) {
        let SystemConfig {
            system,
            after,
            before,
            sets,
        } = config.into_config();
        let phase = P::PHASE as usize;
        if self.phases.len() <= phase {
            self.phases.resize_with(phase + 1, PhaseSystems::default);
        }
        let p = &mut self.phases[phase];
        let seq = p.entries.len();
        p.entries.push(Entry {
            seq,
            label: system.label(),
            system,
            after,
            before,
            sets,
            access: None,
            last: Run::NEVER,
        });
        p.planned = false;
    }

    /// The faults reported since the last call.
    pub fn take_faults(&mut self) -> Vec<Fault> {
        core::mem::take(&mut self.faults)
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
        let p = &mut self.phases[phase];
        if p.planned {
            return Ok(());
        }
        p.entries.sort_by_key(|e| e.seq);
        for e in &mut p.entries {
            if e.access.is_none() {
                e.access = Some(e.system.init(store));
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
        Ok(())
    }

    /// Runs phase `P` of `tick`: its systems batch by batch, each at its
    /// stamp, then their commands at the commit point in `system_order`.
    pub fn run<P: PhaseLabel>(
        &mut self,
        store: &mut Store,
        tick: u64,
    ) -> Result<(), ScheduleError> {
        let phase = P::PHASE as usize;
        if phase >= self.phases.len() {
            return Ok(());
        }
        self.prepare(phase, store)?;
        let p = &mut self.phases[phase];
        let shared: &Store = store;
        for batch in &p.plan.batches {
            for &k in batch {
                let e = &mut p.entries[k];
                let run = Run {
                    tick,
                    stamp: Stamp::at(tick, P::PHASE, k as u16),
                    since: e.last,
                };
                let system = &mut e.system;
                // SAFETY: systems run one at a time here, so every access
                // is granted.
                let result = std::panic::catch_unwind(core::panic::AssertUnwindSafe(|| unsafe {
                    system.run(shared, &run)
                }))
                .map_err(|_| ScheduleError::Panicked(system.name()))?;
                e.last = run.stamp;
                if let Err(error) = result {
                    self.faults.push(Fault {
                        system: e.system.name(),
                        tick,
                        phase: P::PHASE,
                        error,
                    });
                }
            }
        }
        store.set_stamp(Stamp::commit(tick, P::PHASE).max(store.stamp()));
        // The entries are in `system_order`.
        store.commit(p.entries.iter_mut().filter_map(|e| e.system.commands()));
        Ok(())
    }
}
