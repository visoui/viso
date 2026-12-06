//! A game split across threads: the simulation side publishes each tick it
//! runs as a [`Published`] — the world's revision, every system's
//! Simulation states encoded, the tick's Presentation commands encoded — and
//! a presentation side, a scheduler that runs no tick, shows it and runs the
//! `FrameUpdate` hooks over it.
//!
//! A published tick holds no VM value: the revision shares its pages, and a
//! system's states are encoded again only in a tick that changed one of
//! them, so an unchanged system costs one reference per tick and the
//! presentation side decodes nothing for it.

use alloc::boxed::Box;
use alloc::string::ToString;
use alloc::sync::Arc;
use alloc::vec::Vec;

use viso_behavior::codec::{read_value, write_value};
use viso_behavior::{Deferred, Fault, FaultKind, Value};
use viso_ende::{Decoder, Encoder};

use super::{GameCounters, Scheduler, SystemFault};
use crate::level::StaticCell;
use crate::physics::Arcade;
use crate::storage::Store;
use crate::{DEFAULT_SEED, EntityId};

/// The service a VM carries into [`Scheduler`]'s start to make it publish:
/// its Presentation commands are encoded into the tick's [`Published`]
/// instead of delivered.
#[derive(Debug, Default)]
pub struct Publishing;

/// One tick a simulation side ran, as a presentation side shows it
/// ([`Scheduler::show`]). It holds no VM value, so it crosses threads.
pub struct Published {
    build: u64,
    tick: u64,
    rng: u64,
    /// The revision, the one the tick started from, the tick's breaks.
    world: (Store, Store, Vec<EntityId>),
    /// Each system's Simulation states, encoded, by system.
    states: Vec<Arc<[u8]>>,
    /// The tick's Presentation commands, encoded, in delivery order.
    commands: Vec<u8>,
    faults: Vec<SystemFault>,
    counters: GameCounters,
    /// The data of every resident static cell, by content hash, when the
    /// resident set changed since the last publish: what the presentation
    /// side's world then holds, and draws the cells from.
    statics: Vec<(u64, Arc<StaticCell>)>,
    statics_changed: bool,
}

const _: fn() = || {
    fn send<T: Send>() {}
    send::<Published>();
};

impl core::fmt::Debug for Published {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Published")
            .field("build", &self.build)
            .field("tick", &self.tick)
            .field("entities", &self.world.0.len())
            .field("faults", &self.faults.len())
            .finish_non_exhaustive()
    }
}

impl Published {
    /// One to [`publish_into`](Scheduler::publish_into), holding nothing.
    pub fn empty() -> Published {
        Published {
            build: 0,
            tick: 0,
            rng: 0,
            world: Default::default(),
            states: Vec::new(),
            commands: Vec::new(),
            faults: Vec::new(),
            counters: GameCounters::default(),
            statics: Vec::new(),
            statics_changed: false,
        }
    }

    /// The build that ran it.
    pub fn build(&self) -> u64 {
        self.build
    }

    /// The ticks run once it ended: the clock's tick.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// The world's revision at its end.
    pub fn store(&self) -> &Store {
        &self.world.0
    }

    /// The faults its hooks raised.
    pub fn faults(&self) -> &[SystemFault] {
        &self.faults
    }

    /// The simulation's counters after it.
    pub fn counters(&self) -> GameCounters {
        self.counters
    }
}

/// What a publishing scheduler keeps between ticks.
#[derive(Default)]
pub(crate) struct Outbox {
    commands: Encoder,
    /// Each system's states as last encoded.
    last: Vec<Option<Arc<[u8]>>>,
    /// The resident static cells' hashes as last published; `None` sends
    /// them again.
    statics: Option<Vec<u64>>,
}

impl Outbox {
    /// Forgets what was encoded: the states were set from outside a
    /// transaction (a restore, a reload, a rebuild).
    pub(super) fn forget_states(&mut self) {
        self.last.clear();
        self.statics = None;
    }

    pub(super) fn push_command(&mut self, system: usize, command: &Deferred) {
        write_command(&mut self.commands, system, command);
    }
}

/// Encodes `command`, which system `system` issued, as
/// [`Scheduler::read_command`] reads it back: a session handle by its type.
pub(super) fn write_command(enc: &mut Encoder, system: usize, command: &Deferred) {
    enc.write_varint(system as u64);
    enc.write_varint(u64::from(command.import));
    enc.write_varint(command.args.len() as u64);
    for arg in command.args.iter() {
        match arg {
            // A session handle: the presentation side's own of its type.
            Value::Handle(handle) => {
                enc.write_u8(1);
                enc.write_str(handle.path());
            }
            value => {
                enc.write_u8(0);
                write_value(enc, value);
            }
        }
    }
}

/// What a presentation side showed last.
#[derive(Default)]
pub(crate) struct Shown {
    states: Vec<Option<Arc<[u8]>>>,
}

impl Scheduler {
    /// The tick just run (or the start, before any), published for a
    /// presentation side: the world's revision, which shares its pages,
    /// every system's Simulation states (encoded again only for a system
    /// whose states a committed write changed since the last publish), and,
    /// when the
    /// scheduler started [`Publishing`], the tick's Presentation commands.
    /// The faults raised since the last publish move into it.
    pub fn publish(&mut self) -> Published {
        let mut out = Published::empty();
        self.publish_into(&mut out);
        out
    }

    /// [`publish`](Self::publish) into `out`, a tick published before that
    /// the presentation side is done with: its revisions, buffers and
    /// vectors are reused, so a warm publish allocates only the states of
    /// the systems that changed, and the revisions `out` held are let go of
    /// here, on the simulation's thread.
    pub fn publish_into(&mut self, out: &mut Published) {
        let module = self.vm.module().clone();
        let systems = module.systems();
        let outbox = self.outbox.get_or_insert_with(Box::default);
        outbox.last.resize_with(systems.len(), || None);
        let states = &mut out.states;
        states.clear();
        for ((system, instance), last) in systems
            .iter()
            .zip(&mut self.instances)
            .zip(&mut outbox.last)
        {
            // A committed write marks its slot dirty; a restore forgets what
            // was encoded.
            let written = instance
                .dirty()
                .any(|slot| system.snapshot.iter().any(|s| s.slot as usize == slot));
            if written || last.is_none() {
                let mut enc = Encoder::new();
                enc.write_varint(system.snapshot.len() as u64);
                for s in system.snapshot.iter() {
                    write_value(&mut enc, &instance.states()[s.slot as usize]);
                }
                *last = Some(Arc::from(enc.into_bytes()));
            }
            instance.clear_dirty();
            states.push(last.clone().unwrap_or_default());
        }
        self.world.published(&mut out.world);
        // The two command buffers trade places, each keeping its capacity.
        let commands = core::mem::take(&mut outbox.commands).into_bytes();
        outbox.commands = Encoder::from_vec(core::mem::replace(&mut out.commands, commands));
        out.build = self.build;
        out.tick = self.clock.tick();
        out.rng = self.world.rng();
        out.faults.clear();
        out.faults.append(&mut self.faults);
        out.counters = self.counters();
        let outbox = self.outbox.get_or_insert_with(Box::default);
        let changed = outbox
            .statics
            .as_ref()
            .is_none_or(|last| self.world.resident_hashes_differ(last));
        out.statics_changed = changed;
        out.statics.clear();
        if changed {
            let hashes = outbox.statics.get_or_insert_with(Vec::new);
            self.world.resident_data_into(hashes, &mut out.statics);
        }
    }

    /// A presentation side for `vm`'s module: the systems' instances over a
    /// world that only shows what a simulation side
    /// [publishes](Self::publish). It runs no start and no tick; each
    /// frame [`show`](Self::show)s the ticks published since the last and
    /// [`present`](Self::present)s. Its `@local` states are its own.
    ///
    /// # Errors
    ///
    /// The fault of a system whose instance could not be created.
    pub fn presenter(vm: viso_behavior::Vm) -> Result<Scheduler, SystemFault> {
        let mut presenter = Scheduler::assemble(vm, DEFAULT_SEED, Box::new(Arcade::default()))?;
        presenter.persist = None;
        presenter.outbox = None;
        presenter.shown = Some(Box::default());
        presenter.bind_records()?;
        presenter.name_vs_systems();
        Ok(presenter)
    }

    /// Takes the build a simulation side runs as this presentation side's,
    /// so it shows that side's ticks: the build counts the plugins' systems,
    /// which this side, building none, cannot. Only a simulation thread's
    /// presentation side does.
    #[cfg(all(
        feature = "std",
        any(not(target_arch = "wasm32"), target_feature = "atomics")
    ))]
    pub(crate) fn adopt_build(&mut self, build: u64) {
        self.build = build;
    }

    /// The plugins a presentation side presents with, built into nothing.
    #[cfg(all(
        feature = "std",
        any(not(target_arch = "wasm32"), target_feature = "atomics")
    ))]
    pub(crate) fn set_presenting(&mut self, plugins: Vec<Box<dyn crate::Plugin>>) {
        self.plugins = plugins;
    }

    /// Shows `published`, a tick of this build a simulation side ran: the
    /// clock goes to its tick, the world to its revision (the frame
    /// interpolating from the poses the tick started at), each system whose
    /// states changed takes them, its Presentation commands are delivered,
    /// and its faults are recorded. Show every tick published, in order:
    /// each delivers its own commands. A tick of another build (one
    /// published before a reload took effect) is not shown: `false`.
    pub fn show(&mut self, published: &Published) -> bool {
        if published.build != self.build {
            return false;
        }
        let module = self.vm.module().clone();
        let shown = self.shown.get_or_insert_with(Box::default);
        shown.states.resize_with(module.systems().len(), || None);
        for ((system, instance), (seen, bytes)) in module
            .systems()
            .iter()
            .zip(&mut self.instances)
            .zip(shown.states.iter_mut().zip(published.states.iter()))
        {
            if seen.as_ref().is_some_and(|s| Arc::ptr_eq(s, bytes)) {
                continue;
            }
            let mut dec = Decoder::new(bytes);
            let fits = dec
                .read_varint()
                .is_ok_and(|n| n == system.snapshot.len() as u64);
            if fits {
                for state in system.snapshot.iter() {
                    let Ok(value) = read_value(&mut dec) else {
                        break;
                    };
                    instance.set_state(state.slot as usize, value);
                }
            }
            *seen = Some(bytes.clone());
        }
        if self
            .world
            .present(&published.world, published.rng, published.tick)
        {
            let _ = self.bind_records();
        }
        if published.statics_changed {
            self.world.hold_statics_only(&published.statics);
        }
        self.clock.rewind(published.tick);
        self.stage.borrow_mut().begin_tick();
        self.deliver_published(&published.commands, published.tick);
        self.faults.extend(published.faults.iter().cloned());
        true
    }

    /// Forgets what was shown, so the next [`show`](Self::show) sets every
    /// system's states: after the instances were replaced.
    #[cfg_attr(any(target_arch = "wasm32", not(feature = "std")), allow(dead_code))]
    pub(crate) fn forget_shown(&mut self) {
        if let Some(shown) = &mut self.shown {
            shown.states.clear();
        }
    }

    /// Delivers the encoded commands of `tick`, each session handle replaced
    /// by this side's own of its type.
    fn deliver_published(&mut self, bytes: &[u8], tick: u64) {
        let mut dec = Decoder::new(bytes);
        while dec.remaining() > 0 {
            let Some((system, command)) = self.read_command(&mut dec) else {
                let kind = FaultKind::Internal;
                self.faults.push(SystemFault {
                    system: 0,
                    tick,
                    code: kind.code(),
                    fault: Fault {
                        kind,
                        at: None,
                        message: "a published command did not decode".to_string(),
                    },
                });
                return;
            };
            self.delivered_commands += 1;
            if let Err(fault) = self.vm.deliver(&command) {
                self.faults.push(SystemFault {
                    system,
                    tick,
                    code: fault.kind.code(),
                    fault,
                });
            }
        }
    }

    pub(super) fn read_command(&self, dec: &mut Decoder<'_>) -> Option<(usize, Deferred)> {
        let system = dec.read_varint().ok()? as usize;
        let import = u32::try_from(dec.read_varint().ok()?).ok()?;
        let n = dec.read_varint().ok()?;
        let mut args = Vec::with_capacity(n.min(64) as usize);
        for _ in 0..n {
            args.push(match dec.read_u8().ok()? {
                0 => read_value(dec).ok()?,
                1 => {
                    let path = dec.read_str().ok()?;
                    self.cx
                        .handles
                        .iter()
                        .find(|h| matches!(h, Value::Handle(h) if h.path() == path))?
                        .clone()
                }
                _ => return None,
            });
        }
        Some((
            system,
            Deferred {
                import,
                args: args.into(),
            },
        ))
    }
}
