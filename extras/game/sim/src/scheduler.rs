//! The fixed-step scheduler over a module's systems.

use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::string::ToString;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Ref, RefCell, RefMut};
use core::mem;

pub use viso_schema::game::Rebuild;

use super::audio::AUDIO_EVENT;
#[cfg(feature = "std")]
use super::audio::AudioLink;
use super::ecs::{Access, Buffer, ComponentStore, Lent, Mark, Propagation, Writer};
use super::history::{History, ReplayError, Replayed};
use super::input::InputLatch;
use super::kit::{Kit, Stage};
use super::physics::{Kinematic, Physics, PhysicsTier};
use super::quick::{QUICK_FIXED, QUICK_START, QuickFrame, QuickStart};
use super::snapshot::{GameSnapshot, Restored, SystemState};
use super::system::{
    COLLISION_POINT, RustSystem, START_POINT, SystemCx, SystemPhase, build_with, stream_seed,
};
use super::tape::{InputTape, Playback, Recorder, TapeError, TapePatch};
use super::world::{self, Bodies};
use super::{
    COLLISION, Clock, CollisionDelivery, CollisionEvent, EntityId, FIXED_UPDATE, FRAME_UPDATE,
    FixedFrame, GameStart, GameWorld, InputSnapshot, MAX_PLAYERS, POST_PHYSICS, PRE_PHYSICS,
    RenderFrame, STARTUP, TickInput,
};
use viso_behavior::aot::build_hash;
use viso_behavior::input::Action;
use viso_behavior::input::{InputSchema, Key, PadButton, PadStick, TouchButton};
use viso_behavior::native::{NativeObject, NativeValue, Obj, Services};
use viso_behavior::persist::{PERSIST_CAPABILITY, Persist, PersistReport, Persistence, carry};
use viso_behavior::{Budget, Deferred, Fault, FaultKind, Instance, Module, Value, Vm};

/// A fault a system hook raised: its state changes were discarded. A fault
/// creating a system or starting the game leaves no scheduler.
#[derive(Debug, Clone)]
pub struct SystemFault {
    /// The system, an index into [`Module::systems`](viso_behavior::Module::systems).
    pub system: usize,
    /// The tick it ran in, the tick the frame ended at for a `FrameUpdate`,
    /// or the tick the game starts at for a `Startup`.
    pub tick: u64,
    /// The stable diagnostic code: `E9102` when the tick's shared budget ran
    /// out, otherwise the fault's own.
    pub code: &'static str,
    /// The fault.
    pub fault: Fault,
}

/// Why a game did not start, reload or rebuild.
#[derive(Debug, Clone)]
pub enum GameError {
    /// A system faulted creating its instance or starting the game.
    Fault(SystemFault),
    /// The physics engine does not reach the module's determinism tier.
    Physics(PhysicsTier),
}

impl GameError {
    /// The stable diagnostic code.
    pub fn code(&self) -> &'static str {
        match self {
            GameError::Fault(fault) => fault.code,
            GameError::Physics(tier) => tier.code(),
        }
    }
}

impl core::fmt::Display for GameError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            GameError::Fault(fault) => write!(f, "{}: {}", fault.code, fault.fault),
            GameError::Physics(tier) => write!(f, "{}: {tier}", tier.code()),
        }
    }
}

impl core::error::Error for GameError {}

impl From<SystemFault> for GameError {
    fn from(fault: SystemFault) -> GameError {
        GameError::Fault(fault)
    }
}

impl From<PhysicsTier> for GameError {
    fn from(tier: PhysicsTier) -> GameError {
        GameError::Physics(tier)
    }
}

/// The identity of a Presentation command a Simulation hook issued.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommandKey {
    /// The tick it was issued in.
    pub tick: u64,
    /// The issuing system, an index into
    /// [`Module::systems`](viso_behavior::Module::systems).
    pub system: usize,
    /// Its place among that system's commands of that tick.
    pub sequence: u32,
}

#[derive(Debug, Clone, Copy)]
struct Hook {
    system: usize,
    chunk: u32,
    /// Whether it is a `QuickGame` hook, which takes the quick context.
    quick: bool,
}

/// The seed [`Scheduler::new`] gives the world's random source.
pub const DEFAULT_SEED: u64 = 0x5eed_5eed_5eed_5eed;

/// Which budget a phase draws on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Start,
    Tick,
    Frame,
}

/// A swap a game prepared and proved: the new build ran its start or smoke
/// tick clean. The game it was prepared on commits or aborts it before it
/// advances, so the parts of one revision commit together or not at all.
#[must_use = "a prepared swap is committed or aborted"]
pub struct PreparedSwap(Prepared);

impl core::fmt::Debug for PreparedSwap {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self.0 {
            Prepared::Reload { .. } => "PreparedSwap::Reload",
            Prepared::Rebuild { .. } => "PreparedSwap::Rebuild",
        })
    }
}

enum Prepared {
    /// The new build runs in the game's place; the old one waits.
    Reload {
        old: Box<OldBuild>,
        restored: Restored,
        incoming: Option<Persistence>,
        rate_changed: bool,
    },
    /// The shadow game waits to replace the running one.
    Rebuild {
        shadow: Box<Scheduler>,
        incoming: Option<Persistence>,
        characters: u32,
        /// The persist reports the game had before the shadow's carry.
        reports: usize,
    },
}

/// What a reload displaced, until it commits.
struct OldBuild {
    vm: Vm,
    instances: Vec<Instance>,
    sequences: Box<[u32]>,
    budget: Budget,
    build: u64,
    hooks: Hooks,
    cx: Contexts,
    input: InputLatch,
    clock: Clock,
    reports: usize,
}

/// What a committed swap carried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Committed {
    /// A reload over the running World, and the states it carried.
    Reloaded(Restored),
    /// A World Rebuild, and the characters it carried by stable key.
    Rebuilt { characters: u32 },
}

/// Runs a module's systems on a fixed-step [`Clock`].
///
/// Each system is one [`Instance`] created when the scheduler is, which then
/// runs every `Startup` hook (a `QuickGame.start` among them) once before the
/// first tick, on one shared budget; a fault there fails the whole start, and
/// the commands the start issued are delivered only once it succeeded,
/// before the first tick's. A `QuickGame.fixed` runs as a `FixedUpdate`.
/// Hooks run in [`Module::systems`](viso_behavior::Module::systems) order, which the
/// compiler sorts by `@after`/`@before`. Every hook call is its own transaction: a fault
/// discards that call's state writes, is recorded as a [`SystemFault`], and the
/// next system still runs, except when the shared budget ran out, which skips
/// the rest of the tick (`E9102`) or frame.
///
/// The systems share one [`GameWorld`], which their Simulation hooks reach as
/// `frame.world`, `cx.world` or `event.world` and write through commands. One
/// tick freezes the input, runs every `FixedUpdate` and commits their
/// commands, runs every `PrePhysics` and commits theirs, steps the world with
/// its [`Physics`] engine, delivers the contacts that began (after those the
/// host queued) to every `CollisionListener` in the module's
/// [`CollisionDelivery`] order and commits theirs, then runs every
/// `PostPhysics`, which sees the stepped world, and commits theirs; the
/// start's commands commit before the first tick. A `FrameUpdate` reads the
/// world and cannot write it.
///
/// The host reports device input between frames ([`key`](Self::key),
/// [`pad`](Self::pad), [`stick`](Self::stick), [`touch`](Self::touch)); each
/// tick reads it frozen through `frame.input`, mapped by the module's input
/// schema or the default `InputAction` set.
///
/// A Presentation native a Simulation hook calls does not run then: it is a
/// command keyed `(tick, source system, sequence)`, delivered after its tick
/// in key order unless that tick was delivered before, so a replayed or
/// rolled-back tick ([`rewind_to`](Self::rewind_to)) issues nothing twice. A
/// faulting hook's commands are discarded with its state writes.
///
/// The clock steps the module's compile-time tick rate. A
/// [`snapshot`](Self::snapshot) captures the world, its random state and
/// every system's Simulation states at a tick boundary;
/// [`restore`](Self::restore) puts them back, recomputes what derives from
/// them and keeps `@local` states, and the game then runs tick for tick as if
/// it had never left that tick. [`rebuild_world`](Self::rebuild_world) starts
/// the game over; [`reload`](Self::reload) swaps in a new build and keeps
/// the game running.
pub struct Scheduler {
    vm: Vm,
    /// A hash of the module, identifying the build a snapshot came from.
    build: u64,
    clock: Clock,
    budget: Budget,
    instances: Vec<Instance>,
    hooks: Hooks,
    cx: Contexts,
    input: InputLatch,
    world: Obj<GameWorld>,
    /// What the Kit's Presentation commands produce.
    stage: Rc<RefCell<Stage>>,
    /// The seed a World Rebuild reseeds the world with.
    seed: u64,
    collisions: Vec<(EntityId, EntityId)>,
    delivering: Vec<(EntityId, EntityId)>,
    faults: Vec<SystemFault>,
    commands: Vec<(CommandKey, Deferred)>,
    sequences: Box<[u32]>,
    /// The first tick whose commands have not been delivered.
    delivered: u64,
    delivered_commands: u64,
    replayed_commands: u64,
    playback: Option<Playback>,
    recorder: Option<Recorder>,
    /// The recent past a dev host can replay, when kept.
    history: Option<History>,
    /// The store `@persist` states load from and are written to.
    persist: Option<Persistence>,
    persist_reports: Vec<PersistReport>,
    /// The players in the game, `frame.players()`.
    players: u32,
    /// What links a module a replayed tape swaps in, as the host links the
    /// game's own.
    linker: Option<Linker>,
    /// The Rust systems, in registration order, each writing after the
    /// module's systems.
    rust: Vec<Arc<dyn RustSystem>>,
    /// What the hierarchy propagates through, not state.
    propagation: Propagation,
    /// The threads a phase's Rust systems may run on.
    threads: usize,
    /// What a phase's Rust systems run through, not state.
    rust_run: Vec<usize>,
    rust_inputs: Vec<TickInput>,
    rust_results: Vec<Result<(), String>>,
    rust_run_batch: Vec<usize>,
    rust_batch_results: Vec<Result<(), String>>,
    /// Each Rust system's access, asked again when `None`.
    access: Option<Vec<Access>>,
    /// Each Rust system's lent columns, and its batch in a run.
    lent: Vec<Lent>,
    /// Each Rust system's body commands of a run.
    rust_bodies: Vec<Vec<world::Command>>,
    /// The worker threads beside the caller's, with more than one thread.
    pool: Option<Workers>,
    /// Each Rust system's command buffer while it runs.
    rust_buffers: Vec<Buffer>,
    /// Which systems of a run run beside the hooks.
    rust_beside: Vec<bool>,
    /// Whether each phase's hooks may read a record component, asked again
    /// when `None`.
    vs_reads: Option<[bool; 3]>,
    /// The instructions every hook run spent, and each phase's hooks the
    /// last time they ran: whether running Rust systems beside them pays.
    hook_fuel: u64,
    phase_fuel: [u64; 3],
    batch: Vec<usize>,
}

/// Links a module into a VM the way the host linked the game's own: its
/// natives, grants and services.
pub type Linker = Rc<dyn Fn(Rc<Module>) -> Result<Vm, String>>;

impl Scheduler {
    /// A scheduler running `vm`'s module on a clock at its tick rate over an
    /// empty world seeded with [`DEFAULT_SEED`], creating one instance of
    /// every system and starting the game. The `vm`'s budget becomes the
    /// budget the start's hooks share, each tick's, and each frame's: memory
    /// and depth stay per call.
    ///
    /// # Errors
    ///
    /// The fault of a system whose instance could not be created, or of the
    /// first `Startup` hook that faulted: the start's state writes and
    /// commands are discarded with the scheduler.
    pub fn new(vm: Vm) -> Result<Scheduler, SystemFault> {
        Scheduler::with_seed(vm, DEFAULT_SEED)
    }

    /// [`Scheduler::new`] with the world's random source seeded with `seed`.
    ///
    /// # Errors
    ///
    /// As [`Scheduler::new`].
    pub fn with_seed(vm: Vm, seed: u64) -> Result<Scheduler, SystemFault> {
        Scheduler::start(vm, seed, Box::new(Kinematic::default()))
    }

    /// [`Scheduler::with_seed`] with the world stepped by `physics` instead of
    /// the built-in [`Kinematic`] engine.
    ///
    /// # Errors
    ///
    /// [`GameError::Physics`] (`E9104`) when the engine's determinism tier is
    /// below the module's (`[simulation] determinism`); otherwise as
    /// [`Scheduler::new`].
    pub fn with_physics(
        vm: Vm,
        seed: u64,
        physics: Box<dyn Physics>,
    ) -> Result<Scheduler, GameError> {
        PhysicsTier::check(&*physics, vm.module().determinism())?;
        Ok(Scheduler::start(vm, seed, physics)?)
    }

    fn start(vm: Vm, seed: u64, physics: Box<dyn Physics>) -> Result<Scheduler, SystemFault> {
        let mut scheduler = Scheduler::assemble(vm, seed, physics)?;
        scheduler.load_persisted();
        if let Err(fault) = scheduler.run_start() {
            // A game that never started stores nothing.
            scheduler.persist = None;
            return Err(fault);
        }
        scheduler.deliver_queued(0);
        Ok(scheduler)
    }

    /// A scheduler over `vm` with fresh instances and an empty world seeded
    /// with `seed` and stepped by `physics`, before its start.
    fn assemble(
        mut vm: Vm,
        seed: u64,
        physics: Box<dyn Physics>,
    ) -> Result<Scheduler, SystemFault> {
        let module = vm.module().clone();
        let clock = Clock::at_rate(module.tick_rate());
        let instances = instantiate(&mut vm, clock.tick())?;
        let schema = input_schema(&module);
        let world = Obj::new(GameWorld::with_physics(seed, physics));
        let stage = Rc::default();
        let persist = vm
            .services_mut()
            .remove::<Persist>()
            .map(|p| Persistence::new(p, u64::from(module.tick_rate())));
        Ok(Scheduler {
            budget: vm.budget(),
            build: build_hash(&module),
            vm,
            hooks: Hooks::of(&module),
            cx: Contexts::new(&world, &stage, schema.actions.len(), clock.fixed_dt()),
            clock,
            input: InputLatch::new(&schema),
            world,
            stage,
            seed,
            collisions: Vec::new(),
            delivering: Vec::new(),
            faults: Vec::new(),
            commands: Vec::new(),
            sequences: vec![0; module.systems().len()].into(),
            delivered: 0,
            delivered_commands: 0,
            replayed_commands: 0,
            playback: None,
            recorder: None,
            history: None,
            persist,
            persist_reports: Vec::new(),
            players: 1,
            linker: None,
            rust: Vec::new(),
            propagation: Propagation::default(),
            threads: 1,
            rust_run: Vec::new(),
            rust_inputs: Vec::new(),
            rust_results: Vec::new(),
            rust_run_batch: Vec::new(),
            rust_batch_results: Vec::new(),
            access: None,
            lent: Vec::new(),
            rust_bodies: Vec::new(),
            pool: None,
            rust_buffers: Vec::new(),
            rust_beside: Vec::new(),
            hook_fuel: 0,
            phase_fuel: [0; 3],
            vs_reads: None,
            batch: Vec::new(),
            instances,
        })
    }

    /// Rebuilds the world, as a change to the start or the world's
    /// construction needs: every system gets a fresh instance, the world
    /// empties and takes its seed again, the clock returns to tick 0, and the
    /// start runs again; with [`Rebuild::KeepCharacters`] the characters it
    /// spawns take the place and motion of the old ones of their stable key.
    /// One smoke tick then runs on a copy, its commands discarded: the
    /// rebuild commits only when neither it nor the start faulted. Commands of
    /// the new run deliver from tick 0 on. Returns the characters carried.
    ///
    /// # Errors
    ///
    /// The fault of a system whose instance could not be created, of the
    /// first start hook that faulted, or of the smoke tick: the game is left
    /// as it was.
    pub fn rebuild_world(&mut self, keep: Rebuild) -> Result<u32, SystemFault> {
        let instances = instantiate(&mut self.vm, 0)?;
        let instances = mem::replace(&mut self.instances, instances);
        if self.persist.is_some() {
            let module = self.vm.module().clone();
            carry_persisted(
                (&module, &instances),
                &mut self.vm,
                &mut self.instances,
                &mut self.persist_reports,
            );
        }
        let (bodies, rng) = (self.world.bodies(), self.world.rng());
        let components = self.world.component_store();
        let physics = self.world.save_physics();
        let (tick, delivered) = (self.clock.tick(), self.delivered);
        let collisions = mem::take(&mut self.collisions);
        // A fresh world: the engine starts afresh too.
        let _ = self.world.restore(Rc::default(), self.seed, None);
        self.world.reset_components();
        self.clock.rewind(0);
        self.delivered = 0;
        match self.prove_start(&bodies, keep) {
            Ok(carried) => {
                self.restart_tapes();
                self.stage.borrow_mut().reset();
                self.deliver_queued(0);
                Ok(carried)
            }
            Err(fault) => {
                self.instances = instances;
                let _ = self.world.restore(bodies, rng, physics.as_deref());
                self.put_components(components);
                self.clock.rewind(tick);
                self.delivered = delivered;
                self.collisions = collisions;
                Err(fault)
            }
        }
    }

    /// Swaps in `vm`'s build with a World Rebuild: the new build starts in a
    /// shadow game, as [`rebuild_world`](Self::rebuild_world) describes, over
    /// this game's clock, input and recorded faults, and replaces this one
    /// only once its start and smoke tick ran clean. Returns the characters
    /// carried.
    ///
    /// # Errors
    ///
    /// As [`rebuild_world`](Self::rebuild_world), and
    /// [`GameError::Physics`] when this game's physics engine does not reach
    /// the new build's determinism tier: this game, its build among it, is
    /// left as it was. The shadow steps with a fresh engine of this game's
    /// kind.
    pub fn rebuild(&mut self, vm: Vm, keep: Rebuild) -> Result<u32, GameError> {
        let prepared = self.prepare_rebuild(vm, keep)?;
        match self.commit_swap(prepared, 0) {
            Committed::Rebuilt { characters } => Ok(characters),
            Committed::Reloaded(_) => unreachable!("a rebuild commits a rebuild"),
        }
    }

    /// The first half of [`rebuild`](Self::rebuild): builds the shadow game
    /// and proves its start and smoke tick, leaving this game running its
    /// own build until [`commit_swap`](Self::commit_swap) replaces it, or
    /// [`abort_swap`](Self::abort_swap) drops the shadow.
    ///
    /// # Errors
    ///
    /// As [`rebuild`](Self::rebuild): this game is left as it was.
    pub fn prepare_rebuild(&mut self, vm: Vm, keep: Rebuild) -> Result<PreparedSwap, GameError> {
        let physics = self.world.fork_physics();
        PhysicsTier::check(&*physics, vm.module().determinism())?;
        let mut shadow = Scheduler::assemble(vm, self.seed, physics)?;
        // The shadow stores nothing until it replaces this game.
        let incoming = shadow.persist.take();
        let reports = self.persist_reports.len();
        if incoming.is_some() || self.persist.is_some() {
            carry_persisted(
                (self.vm.module(), &self.instances),
                &mut shadow.vm,
                &mut shadow.instances,
                &mut self.persist_reports,
            );
        }
        let module = shadow.vm.module().clone();
        shadow.clock = self.clock.clone();
        shadow.clock.set_rate(module.tick_rate());
        shadow.clock.rewind(0);
        shadow.cx = Contexts::new(
            &shadow.world,
            &shadow.stage,
            input_schema(&module).actions.len(),
            shadow.clock.fixed_dt(),
        );
        shadow.set_players(self.players);
        shadow.linker = self.linker.clone();
        shadow.rust = self.rust.clone();
        shadow.build = build_with(shadow.build, &shadow.rust);
        shadow.input = self.input.clone();
        shadow.input.remap(&input_schema(&module));
        match shadow.prove_start(&self.world.bodies(), keep) {
            Ok(characters) => Ok(PreparedSwap(Prepared::Rebuild {
                shadow: Box::new(shadow),
                incoming,
                characters,
                reports,
            })),
            Err(fault) => {
                self.persist_reports.truncate(reports);
                Err(GameError::Fault(fault))
            }
        }
    }

    /// Replaces this game's build with the one `prepared` proved, which this
    /// game prepared and has not advanced since: what the swap carried.
    pub fn commit_swap(&mut self, prepared: PreparedSwap, revision: u64) -> Committed {
        match prepared.0 {
            Prepared::Reload {
                mut old,
                restored,
                incoming,
                rate_changed,
            } => {
                if let Some(persistence) = incoming {
                    self.persist = Some(persistence);
                }
                if rate_changed && let Some(history) = &mut self.history {
                    // The past ran at another rate, so it does not replay.
                    let schema = input_schema(self.vm.module());
                    history.restart(Recorder::new(
                        self.seed,
                        self.vm.module().tick_rate(),
                        &schema.actions,
                    ));
                }
                carry_audio(old.vm.services_mut(), self.vm.services_mut());
                if let Some(recorder) = &mut self.recorder {
                    let patch = TapePatch {
                        tick: self.clock.tick(),
                        revision,
                        build: self.build,
                        module: self.vm.module().encode(),
                        resets: restored.mismatched + restored.missing,
                    };
                    recorder.patch(patch, || old.vm.module().encode());
                }
                self.rebind_tapes();
                Committed::Reloaded(restored)
            }
            Prepared::Rebuild {
                shadow,
                incoming,
                characters,
                ..
            } => {
                let mut shadow = *shadow;
                shadow.faults = mem::take(&mut self.faults);
                shadow.playback = self.playback.take();
                shadow.recorder = self.recorder.take();
                shadow.restart_tapes();
                shadow.delivered_commands = self.delivered_commands;
                shadow.replayed_commands = self.replayed_commands;
                shadow.persist = incoming.or_else(|| self.persist.take());
                shadow.persist_reports = mem::take(&mut self.persist_reports);
                shadow.deliver_queued(0);
                carry_audio(self.vm.services_mut(), shadow.vm.services_mut());
                *self = shadow;
                Committed::Rebuilt { characters }
            }
        }
    }

    /// Puts back the build `prepared` displaced, as if it was never
    /// prepared: another part of the same revision failed.
    pub fn abort_swap(&mut self, prepared: PreparedSwap) {
        match prepared.0 {
            Prepared::Reload { old, .. } => self.put_back(*old),
            Prepared::Rebuild { reports, .. } => self.persist_reports.truncate(reports),
        }
    }

    /// Runs the start of a rebuilt world at tick 0, carries the characters
    /// of `old` when `keep` says so, and runs one smoke tick on a copy whose
    /// state, input and commands are then put back; the start's commands
    /// stay queued.
    fn prove_start(&mut self, old: &Bodies, keep: Rebuild) -> Result<u32, SystemFault> {
        self.run_start()?;
        let carried = match keep {
            Rebuild::Fresh => 0,
            Rebuild::KeepCharacters => self.world.carry_characters(old),
        };
        self.smoke_tick().map_or(Ok(carried), Err)
    }

    /// Runs one tick on a copy of the game whose state, world, clock, input
    /// and commands are then put back, its Presentation commands dropped and
    /// its tapes and store untouched: the fault it raised, if any.
    fn smoke_tick(&mut self) -> Option<SystemFault> {
        let started = self.snapshot();
        let held = mem::take(&mut self.commands);
        let input = self.input.clone();
        let collisions = mem::take(&mut self.collisions);
        let (delivered, replayed) = (self.delivered, self.replayed_commands);
        let faults = self.faults.len();
        let tapes = (self.playback.take(), self.recorder.take());
        let persist = self.persist.take();
        // A tick already delivered drops the commands it issues again.
        self.delivered = u64::MAX;
        self.run_tick();
        (self.playback, self.recorder) = tapes;
        self.persist = persist;
        let fault = self.faults.drain(faults..).next();
        self.restore_states(&started);
        let _ = self.world.restore(
            started.world.clone(),
            started.rng,
            started.physics.as_deref(),
        );
        self.put_components(started.components.clone());
        self.clock.rewind(started.tick);
        self.commands = held;
        self.input = input;
        self.collisions = collisions;
        self.delivered = delivered;
        self.replayed_commands = replayed;
        fault
    }

    /// Reloads the logic: `vm`'s build runs from the next tick on, over the
    /// same world, random state, clock and input, once one smoke tick of it
    /// on a copy of the game ran clean. Every Simulation state it
    /// shares with this one by stable identity and schema keeps its value, and
    /// so does every `@local` state whose value holds no closure (a closure
    /// names code of the old build); the rest take their initializers. The
    /// start does not run again. `vm` brings its own budget, hooks, input map
    /// and tick rate. Between frames this is also the swap of a
    /// Presentation-only change, which leaves the Simulation as it was.
    ///
    /// # Errors
    ///
    /// The fault of a system whose instance could not be created or of the
    /// smoke tick, or [`GameError::Physics`] when the physics engine does not
    /// reach the new build's determinism tier: the game, its build among it,
    /// is left as it was.
    pub fn reload(&mut self, vm: Vm) -> Result<Restored, GameError> {
        let prepared = self.prepare_reload(vm)?;
        match self.commit_swap(prepared, 0) {
            Committed::Reloaded(restored) => Ok(restored),
            Committed::Rebuilt { .. } => unreachable!("a reload commits a reload"),
        }
    }

    /// The first half of [`reload`](Self::reload): `vm`'s build takes this
    /// game's place and runs its smoke tick, the displaced build held until
    /// [`commit_swap`](Self::commit_swap) drops it, or
    /// [`abort_swap`](Self::abort_swap) puts it back.
    ///
    /// # Errors
    ///
    /// As [`reload`](Self::reload): the game is left as it was.
    pub fn prepare_reload(&mut self, mut vm: Vm) -> Result<PreparedSwap, GameError> {
        PhysicsTier::check(&*self.world.fork_physics(), vm.module().determinism())?;
        let snapshot = self.snapshot();
        let mut instances = instantiate(&mut vm, self.clock.tick())?;
        let module = vm.module().clone();
        let locals = carry_locals(self.vm.module(), &self.instances, &module, &mut instances);
        let incoming = vm
            .services_mut()
            .remove::<Persist>()
            .map(|persist| Persistence::new(persist, u64::from(module.tick_rate())));
        let reports = self.persist_reports.len();
        if incoming.is_some() || self.persist.is_some() {
            carry_persisted(
                (self.vm.module(), &self.instances),
                &mut vm,
                &mut instances,
                &mut self.persist_reports,
            );
        }
        let schema = input_schema(&module);
        let rate_changed = module.tick_rate() != self.vm.module().tick_rate();
        // The candidate's logic takes this one's place for its smoke tick;
        // this one's is put back if it faults.
        let clock = self.clock.clone();
        let input = self.input.clone();
        if rate_changed {
            self.clock.set_rate(module.tick_rate());
        }
        let cx = mem::replace(
            &mut self.cx,
            Contexts::new(
                &self.world,
                &self.stage,
                schema.actions.len(),
                self.clock.fixed_dt(),
            ),
        );
        self.set_players(self.players);
        self.input.remap(&schema);
        let old = Box::new(OldBuild {
            hooks: mem::replace(&mut self.hooks, Hooks::of(&module)),
            build: mem::replace(&mut self.build, build_with(build_hash(&module), &self.rust)),
            budget: mem::replace(&mut self.budget, vm.budget()),
            sequences: mem::replace(&mut self.sequences, vec![0; module.systems().len()].into()),
            instances: mem::replace(&mut self.instances, instances),
            vm: mem::replace(&mut self.vm, vm),
            cx,
            input,
            clock,
            reports,
        });
        let restored = self.restore_states(&snapshot);
        if let Err(fault) = self.bind_records() {
            self.put_back(*old);
            return Err(GameError::Fault(fault));
        }
        if let Some(fault) = self.smoke_tick() {
            self.put_back(*old);
            return Err(GameError::Fault(fault));
        }
        Ok(PreparedSwap(Prepared::Reload {
            old,
            restored: Restored { locals, ..restored },
            incoming,
            rate_changed,
        }))
    }

    /// Puts the build a reload displaced back in its place.
    fn put_back(&mut self, old: OldBuild) {
        self.vm = old.vm;
        self.instances = old.instances;
        self.sequences = old.sequences;
        self.budget = old.budget;
        self.build = old.build;
        self.hooks = old.hooks;
        self.cx = old.cx;
        self.set_players(self.players);
        self.input = old.input;
        self.clock = old.clock;
        self.persist_reports.truncate(old.reports);
        // The store keeps what the other build registered; this one's
        // records are in it still.
        let _ = self.world.bind_records(self.vm.module());
    }

    /// Runs every start hook in system order on one shared budget, then
    /// commits their world commands, leaving the Presentation commands they
    /// issued queued; the first fault ends the start and discards both.
    fn run_start(&mut self) -> Result<(), SystemFault> {
        self.bind_records()?;
        for k in 0..self.rust.len() {
            self.init_rust(k)?;
        }
        self.access = None;
        self.vs_reads = None;
        if self.hooks.start.is_empty() && self.rust.is_empty() {
            return Ok(());
        }
        let tick = self.clock.tick();
        let mark = self.world.mark();
        self.world.stamp(tick, START_POINT);
        self.sequences.fill(0);
        object::<GameStart>(&self.cx.game_start).tick.set(tick);
        let mut left = self.budget;
        self.vm.defer_presentation(true);
        let faults = self.faults.len();
        for i in 0..self.hooks.start.len() {
            let hook = self.hooks.start[i];
            let arg = if hook.quick {
                self.cx.quick_start.clone()
            } else {
                self.cx.game_start.clone()
            };
            if !self.run_hook(hook, arg, &mut left, Phase::Start) || self.faults.len() > faults {
                break;
            }
        }
        if self.faults.len() == faults {
            self.run_rust_systems(Which::Start(None));
        }
        self.vm.defer_presentation(false);
        if let Some(fault) = self.faults.drain(faults..).next() {
            self.commands.clear();
            self.world.rollback(mark);
            return Err(fault);
        }
        self.world.commit();
        self.world.propagate(&mut self.propagation);
        Ok(())
    }

    /// Replays `tape` from the next tick on: each tick reads the input the
    /// tape gives it, its actions mapped to the build's by name, and device
    /// input moves nothing. Changes of ticks already run are skipped, so a
    /// tape replays exactly from tick 0 on a game started with its seed.
    ///
    /// # Errors
    ///
    /// When the tape names an action the build lacks, or steps another tick
    /// rate: the game reads its devices as before.
    pub fn play(&mut self, tape: InputTape) -> Result<(), TapeError> {
        let module = self.vm.module().clone();
        if tape.tick_rate != module.tick_rate() {
            return Err(TapeError {
                line: None,
                message: format!(
                    "the tape steps {} ticks a second, the build {}",
                    tape.tick_rate,
                    module.tick_rate()
                ),
            });
        }
        if let Some(start) = &tape.start
            && Module::decode(start).map(|m| build_hash(&m)) != Ok(self.build)
        {
            return Err(TapeError {
                line: None,
                message: "the tape's run started on another build than the game runs".into(),
            });
        }
        if !tape.patches.is_empty() {
            let Some(linker) = &self.linker else {
                return Err(TapeError {
                    line: None,
                    message:
                        "the tape takes live patches, and the game has no linker to swap them in"
                            .into(),
                });
            };
            for patch in &tape.patches {
                let refused = |why: String| TapeError {
                    line: None,
                    message: format!("the patch before tick {}: {why}", patch.tick),
                };
                let module = Module::decode(&patch.module).map_err(|e| refused(e.to_string()))?;
                linker(Rc::new(module)).map_err(refused)?;
            }
        }
        let mut playback = Playback::new(tape, &input_schema(&module).actions)?;
        if let Some(last) = self.clock.tick().checked_sub(1) {
            playback.changes(last);
        }
        for change in playback.current() {
            self.input.apply(change);
        }
        self.playback = Some(playback);
        Ok(())
    }

    /// The ticks the replayed tape covers, if one plays.
    pub fn tape_ticks(&self) -> Option<u64> {
        self.playback.as_ref().map(Playback::ticks)
    }

    /// Whether a replayed tape still feeds the ticks: the run is
    /// deterministic replay, which a live patch would change.
    pub fn replaying(&self) -> bool {
        self.playback
            .as_ref()
            .is_some_and(|p| self.clock.tick() < p.ticks())
    }

    /// Sets what links the modules a replayed tape's patches swap in.
    pub fn set_linker(&mut self, linker: Linker) {
        self.linker = Some(linker);
    }

    /// Swaps in the build a replayed tape's patch applies before tick
    /// `tick`, as the recorded run did; a swap that faults is recorded as
    /// the fault and the running build kept.
    fn apply_tape_patch(&mut self, tick: u64) {
        let Some(playback) = &mut self.playback else {
            return;
        };
        let Some(patch) = playback.patch_before(tick) else {
            return;
        };
        if patch.build == self.build {
            return;
        }
        let (Some(linker), Ok(module)) = (&self.linker, Module::decode(&patch.module)) else {
            return;
        };
        let revision = patch.revision;
        let Ok(vm) = linker(Rc::new(module)) else {
            return;
        };
        match self.prepare_reload(vm) {
            Ok(prepared) => {
                self.commit_swap(prepared, revision);
            }
            Err(GameError::Fault(fault)) => self.faults.push(fault),
            Err(GameError::Physics(_)) => {}
        }
    }

    /// Starts recording the input every tick reads into a tape, replacing
    /// one being recorded. A tape recorded from tick 0 replays the run.
    pub fn record(&mut self) {
        let module = self.vm.module();
        self.recorder = Some(Recorder::new(
            self.seed,
            module.tick_rate(),
            &input_schema(module).actions,
        ));
    }

    /// Whether the input is being recorded.
    pub fn recording(&self) -> bool {
        self.recorder.is_some()
    }

    /// Stops recording and returns the tape, of this build and seed, through
    /// the last tick run; `None` when not recording.
    pub fn stop_recording(&mut self) -> Option<InputTape> {
        Some(self.recorder.take()?.finish(self.build))
    }

    /// The hash identifying the running build, as a snapshot and a tape
    /// record it.
    pub fn build(&self) -> u64 {
        self.build
    }

    /// Maps a replayed or recorded tape onto the running build's actions,
    /// and puts the latch where a replayed tape has the input.
    fn rebind_tapes(&mut self) {
        let module = self.vm.module().clone();
        let actions = &input_schema(&module).actions;
        if let Some(recorder) = &mut self.recorder {
            recorder.rebind(actions);
        }
        if let Some(history) = &mut self.history {
            history.input_mut().rebind(actions);
        }
        if let Some(playback) = &mut self.playback {
            playback.rebind(actions);
            for change in playback.current() {
                self.input.apply(change);
            }
        }
    }

    /// Starts a replayed tape over from tick 0 and a recording afresh, as a
    /// rebuilt world starts a new run.
    fn restart_tapes(&mut self) {
        let module = self.vm.module().clone();
        let schema = input_schema(&module);
        if self.recorder.is_some() {
            self.recorder = Some(Recorder::new(
                self.seed,
                module.tick_rate(),
                &schema.actions,
            ));
        }
        if let Some(history) = &mut self.history {
            history.restart(Recorder::new(
                self.seed,
                module.tick_rate(),
                &schema.actions,
            ));
        }
        if let Some(playback) = &mut self.playback {
            playback.restart(&schema.actions);
            self.input.remap(&schema);
            for change in playback.current() {
                self.input.apply(change);
            }
        }
    }

    /// The clock.
    pub fn clock(&self) -> &Clock {
        &self.clock
    }

    /// The clock, to pause, scale, cap catch-up or change its overrun policy.
    pub fn clock_mut(&mut self) -> &mut Clock {
        &mut self.clock
    }

    /// The world, to extract what the frame draws.
    pub fn world(&self) -> &GameWorld {
        &self.world
    }

    /// What the Kit's Presentation commands produced: the camera's view,
    /// the particles, the sound cues and the debug shapes.
    pub fn stage(&self) -> Ref<'_, Stage> {
        self.stage.borrow()
    }

    /// The stage, to drain its sound cues and take its rumble.
    pub fn stage_mut(&mut self) -> RefMut<'_, Stage> {
        self.stage.borrow_mut()
    }

    /// The interpreter.
    pub fn vm(&self) -> &Vm {
        &self.vm
    }

    /// The host services the systems' natives use.
    pub fn services_mut(&mut self) -> &mut Services {
        self.vm.services_mut()
    }

    /// The budget each tick's hooks share, and each frame's.
    pub fn budget(&self) -> Budget {
        self.budget
    }

    /// Replaces the shared budget.
    pub fn set_budget(&mut self, budget: Budget) {
        self.budget = budget;
    }

    /// The instance of system `system`.
    ///
    /// # Panics
    ///
    /// If `system` is out of range.
    pub fn instance(&self, system: usize) -> &Instance {
        &self.instances[system]
    }

    /// Calls the `fn` chunk `chunk` of system `system` for a reader outside
    /// the game, a HUD's query: against the committed World and the system's
    /// committed state, with no World open, under one frame's budget.
    /// Whatever it defers is dropped; the game itself does not change.
    ///
    /// # Errors
    ///
    /// The fault the call raised.
    ///
    /// # Panics
    ///
    /// If `system` is out of range.
    pub fn query(&mut self, system: usize, chunk: u32) -> Result<Value, Fault> {
        self.vm.set_budget(self.budget);
        let result = self.vm.call(&mut self.instances[system], chunk, &[]);
        self.vm.deferred_mut().clear();
        result.map(|outcome| outcome.value)
    }

    /// The faults recorded since the last [`take_faults`](Self::take_faults).
    pub fn faults(&self) -> &[SystemFault] {
        &self.faults
    }

    /// Takes the recorded faults.
    pub fn take_faults(&mut self) -> Vec<SystemFault> {
        mem::take(&mut self.faults)
    }

    /// Reports key `key` going down or up.
    pub fn key(&mut self, key: Key, down: bool) {
        self.input.key(key, down);
    }

    /// Whether the game's input map uses `key`: a key it does not is left
    /// for the rest of the app.
    pub fn binds_key(&self, key: Key) -> bool {
        self.input.binds_key(key)
    }

    /// Reports gamepad button `button` going down or up.
    pub fn pad(&mut self, button: PadButton, down: bool) {
        self.input.pad(button, down);
    }

    /// Reports the gamepad buttons held, one [`PadButton::bit`] each: the
    /// buttons that changed go down or up at once.
    pub fn pads(&mut self, held: u32) {
        self.input.pads(held);
    }

    /// Reports the position of gamepad stick `stick`, each axis in `[-1, 1]`
    /// with `y` up.
    pub fn stick(&mut self, stick: PadStick, x: f64, y: f64) {
        self.input.stick(stick, x, y);
    }

    /// Reports touch button `button` going down or up.
    pub fn touch(&mut self, button: TouchButton, down: bool) {
        self.input.touch(button, down);
    }

    /// Releases every key, button and stick, as when the game view loses
    /// input focus: each held action is released on the next tick.
    pub fn release_input(&mut self) {
        self.input.release_all();
    }

    /// Keeps the last `seconds` of the game, as a dev host does
    /// ([`DEFAULT_HISTORY_SECONDS`]): a snapshot at every quarter second's
    /// tick boundary and the input every tick reads, from the next tick on,
    /// for [`replay_from`](Self::replay_from). Replaces a history kept
    /// before.
    pub fn keep_history(&mut self, seconds: u32) {
        let module = self.vm.module();
        let rate = u64::from(module.tick_rate());
        let input = Recorder::new(self.seed, module.tick_rate(), &input_schema(module).actions);
        self.history = Some(History::new(u64::from(seconds) * rate, rate / 4, input));
    }

    /// Whether the scheduler keeps a history.
    pub fn keeps_history(&self) -> bool {
        self.history.is_some()
    }

    /// Stops keeping a history and frees it.
    pub fn drop_history(&mut self) {
        self.history = None;
    }

    /// The earliest tick [`replay_from`](Self::replay_from) can go back to
    /// and the snapshots kept; `None` without a history or before its first
    /// snapshot.
    pub fn history(&self) -> Option<(u64, usize)> {
        let history = self.history.as_ref()?;
        Some((history.oldest()?, history.len()))
    }

    /// Goes back to the latest snapshot kept at or before `tick` and runs the
    /// ticks since again, each reading the input it read before, up to the
    /// tick the game was at: after a logic reload this shows what the new
    /// code makes of the last seconds of play. A replayed tape keeps feeding
    /// the ticks; otherwise the recorded input does, and device input
    /// reported meanwhile is kept for the next tick. Presentation commands of
    /// ticks already delivered are not delivered again, and `@local` states
    /// keep their values.
    ///
    /// # Errors
    ///
    /// Without a history, for a tick before its oldest snapshot, or for a
    /// tick not run yet: the game is left as it was.
    pub fn replay_from(&mut self, tick: u64) -> Result<Replayed, ReplayError> {
        let now = self.clock.tick();
        let history = self.history.as_ref().ok_or(ReplayError::NoHistory)?;
        if tick > now {
            return Err(ReplayError::Ahead);
        }
        let snapshot = history
            .before(tick)
            .ok_or(ReplayError::Forgotten {
                oldest: history.oldest(),
            })?
            .clone();
        let devices = self.input.clone();
        let fed = self.playback.is_none();
        if fed {
            let module = self.vm.module().clone();
            let actions = &input_schema(&module).actions;
            self.playback = Some(Playback::lenient(history.tape(self.build), actions));
        }
        let restored = self.restore(&snapshot);
        let ticks = now - snapshot.tick;
        for _ in 0..ticks {
            self.run_tick();
        }
        if fed {
            self.playback = None;
            self.input = devices;
        }
        Ok(Replayed {
            from: snapshot.tick,
            ticks,
            restored,
        })
    }

    /// Rewinds the clock to `tick`, to replay or roll back from there; the
    /// caller restores the systems' state. Commands of ticks already
    /// delivered are not delivered again; a replayed tape resumes at `tick`
    /// and a recording forgets the ticks from it on.
    pub fn rewind_to(&mut self, tick: u64) {
        self.clock.rewind(tick);
        self.seek_tapes(tick);
    }

    /// Puts a replayed tape and the input it feeds where they are before
    /// tick `tick`, and cuts a recording back to it.
    fn seek_tapes(&mut self, tick: u64) {
        if let Some(recorder) = &mut self.recorder {
            recorder.rewind(tick);
        }
        if let Some(history) = &mut self.history {
            history.rewind(tick);
        }
        if let Some(playback) = &mut self.playback {
            let module = self.vm.module().clone();
            let schema = input_schema(&module);
            playback.seek(tick, &schema.actions);
            self.input.remap(&schema);
            for change in playback.current() {
                self.input.apply(change);
            }
        }
    }

    /// The world, its random state and the Simulation state of every system
    /// now, at a tick boundary.
    pub fn snapshot(&self) -> GameSnapshot {
        let module = self.vm.module();
        let mut systems: Vec<SystemState> = module
            .systems()
            .iter()
            .zip(&self.instances)
            .map(|(system, instance)| SystemState {
                id: system.id,
                states: system
                    .snapshot
                    .iter()
                    .map(|s| (s.id, s.schema, instance.states()[s.slot as usize].clone()))
                    .collect(),
            })
            .collect();
        systems.sort_by_key(|s| s.id);
        GameSnapshot {
            build: self.build,
            tick: self.clock.tick(),
            rng: self.world.rng(),
            world: self.world.bodies(),
            physics: self.world.save_physics(),
            systems: systems.into(),
            components: self.world.component_store(),
        }
    }

    /// Restores `snapshot`: the clock goes to its tick, a replayed tape and a
    /// recording with it, the world and its
    /// random state become the snapshot's, and every Simulation state it
    /// holds under the same identity and schema takes its value;
    /// computeds reading them recompute and `@local` states keep theirs.
    /// Commands of ticks already delivered are not delivered again when they
    /// rerun. A snapshot of another build restores the states it shares with
    /// this one. A degraded snapshot, or engine state that does not load,
    /// starts the physics engine afresh over the restored bodies and says so
    /// in [`Restored::degraded`].
    pub fn restore(&mut self, snapshot: &GameSnapshot) -> Restored {
        let mut restored = self.restore_states(snapshot);
        let loaded = self.world.restore(
            snapshot.world.clone(),
            snapshot.rng,
            snapshot.physics.as_deref(),
        );
        self.put_components(snapshot.components.clone());
        self.access = None;
        self.vs_reads = None;
        restored.degraded = snapshot.physics.is_none() || loaded.is_err();
        self.rewind_to(snapshot.tick);
        restored
    }

    /// Sets every Simulation state `snapshot` holds under the same identity
    /// and schema.
    fn restore_states(&mut self, snapshot: &GameSnapshot) -> Restored {
        let mut restored = Restored::default();
        let module = self.vm.module().clone();
        for (system, instance) in module.systems().iter().zip(&mut self.instances) {
            let saved = snapshot
                .systems
                .binary_search_by_key(&system.id, |s| s.id)
                .ok()
                .map(|i| &snapshot.systems[i].states[..]);
            for state in system.snapshot.iter() {
                let found = saved.and_then(|states| {
                    let i = states.binary_search_by_key(&state.id, |s| s.0).ok()?;
                    Some(&states[i])
                });
                match found {
                    Some((_, schema, value)) if *schema == state.schema => {
                        instance.set_state(state.slot as usize, value.clone());
                        restored.states += 1;
                    }
                    Some(_) => restored.mismatched += 1,
                    None => restored.missing += 1,
                }
            }
        }
        restored
    }

    /// Presentation commands delivered so far.
    pub fn delivered_commands(&self) -> u64 {
        self.delivered_commands
    }

    /// Presentation commands a replayed tick issued again and that were not
    /// delivered.
    pub fn replayed_commands(&self) -> u64 {
        self.replayed_commands
    }

    /// Queues a contact between `first` and `second` that a host-side
    /// simulation found, for the `CollisionListener`s of the next tick, ahead
    /// of the world's own.
    pub fn push_collision(&mut self, first: EntityId, second: EntityId) {
        self.collisions.push((first, second));
    }

    /// Puts `players` players in the game, 1 to [`MAX_PLAYERS`]: each tick
    /// reads player `p`'s input through `frame.input_of(p)`, player 0's also
    /// through `frame.input`. The device input the host reports is player
    /// 0's; [`step_with`](Self::step_with) gives every player's.
    ///
    /// # Panics
    ///
    /// If `players` is 0 or above [`MAX_PLAYERS`].
    pub fn set_players(&mut self, players: u32) {
        assert!(
            (1..=MAX_PLAYERS).contains(&players),
            "a game has 1 to {MAX_PLAYERS} players, not {players}"
        );
        self.players = players;
        object::<FixedFrame>(&self.cx.fixed_frame)
            .count
            .set(players);
    }

    /// The players in the game.
    pub fn players(&self) -> u32 {
        self.players
    }

    /// Runs one tick on the path frames run them on, every player's input
    /// given: `inputs[p]` is player `p`'s, and the device input waits for a
    /// later tick.
    ///
    /// # Panics
    ///
    /// If `inputs` does not hold one input per player.
    pub fn step_with(&mut self, inputs: &[TickInput]) {
        assert_eq!(inputs.len(), self.players as usize, "one input per player");
        self.run_tick_with(Some(inputs));
    }

    /// The device input the host reported, frozen for one tick as player
    /// 0's [`TickInput`]: the edges since the last sample or tick go to it.
    pub fn sample_input(&mut self) -> TickInput {
        self.input.take()
    }

    /// Runs one frame of `wall_dt` seconds: every tick the clock owes, then
    /// every `FrameUpdate`, which runs while paused too. Returns the ticks
    /// run.
    pub fn frame(&mut self, wall_dt: f64) -> u32 {
        let ticks = self.clock.advance(wall_dt);
        for _ in 0..ticks {
            self.run_tick();
        }
        self.present(wall_dt);
        ticks
    }

    /// The presentation half of a [`frame`](Self::frame): the audio events
    /// and every `FrameUpdate`, at the clock's time and interpolation, with
    /// no tick run.
    pub fn present(&mut self, wall_dt: f64) {
        let frame = object::<RenderFrame>(&self.cx.render_frame);
        frame.dt.set(if wall_dt.is_finite() && wall_dt > 0.0 {
            wall_dt
        } else {
            0.0
        });
        frame.time.set(self.clock.time());
        frame.alpha.set(self.clock.alpha());
        let (dt, alpha) = (frame.dt.get() as f32, frame.alpha.get());
        self.stage.borrow_mut().begin_frame();
        let mut left = self.budget;
        if !self.deliver_audio_events(&mut left) {
            self.stage.borrow_mut().end_frame(dt, &self.world, alpha);
            return;
        }
        for i in 0..self.hooks.frame.len() {
            let arg = self.cx.render_frame.clone();
            if !self.run_hook(self.hooks.frame[i], arg, &mut left, Phase::Frame) {
                break;
            }
        }
        self.stage.borrow_mut().end_frame(dt, &self.world, alpha);
    }

    /// Lets the game's systems talk to the audio systems `link` reaches:
    /// `send_audio` queues for them, and each frame hands the events they
    /// sent to every `AudioListener`, before the `FrameUpdate`s. Replaces
    /// the link attached before; a World Rebuild and a Logic Reload keep it.
    #[cfg(feature = "std")]
    pub fn attach_audio(&mut self, link: AudioLink) {
        self.vm.services_mut().insert(link);
    }

    /// The link [`attach_audio`](Self::attach_audio) attached.
    #[cfg(feature = "std")]
    pub fn audio(&mut self) -> Option<&AudioLink> {
        self.vm
            .services_mut()
            .get_mut::<AudioLink>()
            .map(|link| &*link)
    }

    /// Hands every event the audio thread sent to the `AudioListener`s, in
    /// the order sent and then system order; false when the frame's budget
    /// ran out.
    fn deliver_audio_events(&mut self, left: &mut Budget) -> bool {
        if self.hooks.listen.is_empty() {
            return true;
        }
        loop {
            let Some(event) = next_audio_event(self.vm.services_mut()) else {
                return true;
            };
            for i in 0..self.hooks.listen.len() {
                if !self.run_hook(self.hooks.listen[i], Value::Int(event), left, Phase::Frame) {
                    return false;
                }
            }
        }
    }

    /// Runs `ticks` ticks now, paused or not, on the path frames run them on.
    pub fn step(&mut self, ticks: u32) {
        for _ in 0..ticks {
            self.run_tick();
        }
    }

    fn run_tick(&mut self) {
        self.run_tick_with(None);
    }

    /// Runs one tick, each player's input `inputs` gives or, without, player
    /// 0's from the device or a replayed tape and nothing from the rest.
    fn run_tick_with(&mut self, inputs: Option<&[TickInput]>) {
        let tick = self.clock.tick();
        if self.playback.is_some() {
            self.apply_tape_patch(tick);
        }
        if self.history.as_ref().is_some_and(|h| h.due(tick)) {
            let snapshot = self.snapshot();
            if let Some(history) = &mut self.history {
                history.push(snapshot);
            }
        }
        let frame = object::<FixedFrame>(&self.cx.fixed_frame);
        frame.tick.set(tick);
        match inputs {
            Some(inputs) => {
                for (player, input) in frame.players.iter().zip(inputs) {
                    player.set(input);
                }
            }
            None => {
                if let Some(playback) = &mut self.playback {
                    for change in playback.changes(tick) {
                        self.input.apply(change);
                    }
                }
                self.input.deliver(&frame.input);
                for player in &frame.players[1..self.players as usize] {
                    player.set(&TickInput::default());
                }
            }
        }
        if let Some(recorder) = &mut self.recorder {
            let input = &frame.input;
            let bits = |a| {
                let a = Action(a);
                (input.held(a), input.pressed(a), input.released(a))
            };
            recorder.observe(tick, bits, input.move_axes());
        }
        if let Some(history) = &mut self.history {
            let input = &frame.input;
            let bits = |a| {
                let a = Action(a);
                (input.held(a), input.pressed(a), input.released(a))
            };
            history.input_mut().observe(tick, bits, input.move_axes());
        }
        self.world.begin_tick(tick, SystemPhase::Fixed.point());
        mem::swap(&mut self.collisions, &mut self.delivering);
        let mut left = self.budget;
        self.sequences.fill(0);
        self.vm.defer_presentation(true);
        let mut running = self.run_phase_systems(SystemPhase::Fixed, |this| {
            for i in 0..this.hooks.fixed.len() {
                let hook = this.hooks.fixed[i];
                let arg = if hook.quick {
                    this.cx.quick_frame.clone()
                } else {
                    this.cx.fixed_frame.clone()
                };
                if !this.run_hook(hook, arg, &mut left, Phase::Tick) {
                    return false;
                }
            }
            true
        });
        self.world.commit();
        if running && (!self.hooks.pre.is_empty() || self.runs_rust(SystemPhase::PrePhysics)) {
            self.world.enter(SystemPhase::PrePhysics.point());
            running = self.run_phase_systems(SystemPhase::PrePhysics, |this| {
                this.run_phase(Around::Pre, &mut left)
            });
            self.world.commit();
        }
        self.world
            .step(self.clock.fixed_dt() as f32, &mut self.delivering);
        if running && !self.hooks.collision.is_empty() {
            self.world.enter(COLLISION_POINT);
            running = self.deliver_collisions(tick, &mut left);
            self.world.commit();
        }
        if running && (!self.hooks.post.is_empty() || self.runs_rust(SystemPhase::PostPhysics)) {
            self.world.enter(SystemPhase::PostPhysics.point());
            self.run_phase_systems(SystemPhase::PostPhysics, |this| {
                this.run_phase(Around::Post, &mut left)
            });
            self.world.commit();
        }
        self.vm.defer_presentation(false);
        self.world.propagate(&mut self.propagation);
        self.delivering.clear();
        self.deliver_commands(tick);
        self.clock.finish_tick();
        self.write_persisted(false);
    }

    /// Adds the Rust system `system`, before the first tick: it registers its
    /// component types and runs its start over the world as it is, which
    /// commits; it then runs every tick in its phase, after the module's
    /// systems and the Rust systems added before it. The build hash takes
    /// its name, so a tape records the systems it ran with.
    ///
    /// # Errors
    ///
    /// Its registration or start failed: it is not added and the world is
    /// as it was.
    pub fn add_system(&mut self, system: Arc<dyn RustSystem>) -> Result<(), SystemFault> {
        let components = self.world.component_store();
        let mark = self.world.mark();
        self.rust.push(system);
        let k = self.rust.len() - 1;
        let faults = self.faults.len();
        self.access = None;
        self.vs_reads = None;
        let started = self.init_rust(k).and_then(|()| {
            self.world.stamp(self.clock.tick(), START_POINT);
            self.run_rust_systems(Which::Start(Some(k)));
            self.faults.drain(faults..).next().map_or(Ok(()), Err)
        });
        if let Err(fault) = started {
            self.rust.pop();
            self.world.rollback(mark);
            self.put_components(components);
            return Err(fault);
        }
        self.world.commit();
        self.world.propagate(&mut self.propagation);
        self.build = build_with(build_hash(self.vm.module()), &self.rust);
        Ok(())
    }

    /// The Rust systems, in registration order.
    pub fn rust_systems(&self) -> &[Arc<dyn RustSystem>] {
        &self.rust
    }

    /// The writer index of Rust system `k`: after every module system.
    fn rust_writer(&self, k: usize) -> usize {
        self.vm.module().systems().len() + k
    }

    fn rust_fault(&self, k: usize, message: String) -> SystemFault {
        let kind = FaultKind::NativeFailure;
        SystemFault {
            system: self.rust_writer(k),
            tick: self.clock.tick(),
            code: kind.code(),
            fault: Fault {
                kind,
                at: None,
                message: format!("`{}`: {message}", self.rust[k].name()),
            },
        }
    }

    /// Binds the module's component and event records to the world's
    /// store, registering the ones it lacks.
    fn bind_records(&self) -> Result<(), SystemFault> {
        self.world
            .bind_records(self.vm.module())
            .map_err(|message| {
                let kind = FaultKind::NativeFailure;
                SystemFault {
                    system: 0,
                    tick: self.clock.tick(),
                    code: kind.code(),
                    fault: Fault {
                        kind,
                        at: None,
                        message,
                    },
                }
            })
    }

    /// Puts `components` in the world's place, its records bound again.
    fn put_components(&self, components: Rc<ComponentStore>) {
        self.world.restore_components(components);
        // A store of an earlier build gets the records it lacks registered.
        let _ = self.world.bind_records(self.vm.module());
    }

    /// Registers Rust system `k`'s component types.
    fn init_rust(&mut self, k: usize) -> Result<(), SystemFault> {
        let system = self.rust[k].clone();
        self.world
            .with_components_mut(|store| system.init(store))
            .map_err(|message| self.rust_fault(k, message))
    }

    fn runs_rust(&self, phase: SystemPhase) -> bool {
        self.rust.iter().any(|s| s.phase() == phase)
    }

    /// The threads a phase's Rust systems may run on; one by default.
    pub fn threads(&self) -> usize {
        self.threads
    }

    /// Sets the threads a phase's Rust systems may run on, at most
    /// [`MAX_THREADS`]; one runs them in turn, and so does a target without
    /// threads. Either way the result is the same, bit for bit. More than one
    /// starts that many worker threads less the caller's, kept until the
    /// count changes: a batch wakes them rather than spawning threads.
    pub fn set_threads(&mut self, threads: usize) {
        let threads = threads.clamp(1, MAX_THREADS);
        if threads == self.threads {
            return;
        }
        self.threads = threads;
        #[cfg(all(feature = "std", not(target_arch = "wasm32")))]
        {
            self.pool = (threads > 1).then(|| Workers::new(threads - 1));
        }
    }

    /// Runs the Rust systems `which` names, side by side when there are
    /// threads to; a fault discards what its system wrote and is recorded,
    /// in registration order.
    fn run_rust_systems(&mut self, which: Which) {
        self.run_rust(which, None::<fn(&mut Scheduler) -> bool>);
    }

    /// Runs `hooks`, then the phase's Rust systems, and returns what `hooks`
    /// returned: whether the tick's budget lasted. The Rust systems read the
    /// committed world and write their own commands, and their random
    /// streams are seeded before the hooks draw, so with threads to spare
    /// they run beside the hooks, on the workers: unless one writes in place
    /// a record component the hooks may read, or two of them conflict.
    fn run_phase_systems(
        &mut self,
        phase: SystemPhase,
        hooks: impl FnOnce(&mut Self) -> bool,
    ) -> bool {
        let fuel = self.hook_fuel;
        let running = self.run_rust(Which::Phase(phase), Some(hooks));
        self.phase_fuel[phase.point() as usize / 2] = self.hook_fuel.wrapping_sub(fuel);
        running
    }

    /// Whether the hooks of `phase` may read a record component: one reaches
    /// `get`, `has` or `each`, or calls a closure value, whose callee is not
    /// known.
    fn hooks_read_records(&mut self, phase: SystemPhase) -> bool {
        let at = phase.point() as usize / 2;
        if let Some(reads) = self.vs_reads {
            return reads[at];
        }
        let module = self.vm.module();
        let readers: Vec<bool> = module
            .natives()
            .iter()
            .map(|n| {
                n.path
                    .strip_prefix(GameWorld::PATH)
                    .is_some_and(|m| matches!(m, "::get" | "::has" | "::each"))
            })
            .collect();
        let reads = |hooks: &[Hook]| {
            hooks.iter().any(|h| {
                let r = self.vm.reads(h.chunk);
                r.opaque || r.natives.iter().any(|&i| readers[i as usize])
            })
        };
        let all = [
            reads(&self.hooks.fixed),
            reads(&self.hooks.pre),
            reads(&self.hooks.post),
        ];
        self.vs_reads = Some(all);
        all[at]
    }

    /// Runs `hooks`, if any, and the Rust systems `which` names; see
    /// [`run_phase_systems`](Self::run_phase_systems).
    fn run_rust<F: FnOnce(&mut Self) -> bool>(&mut self, which: Which, hooks: Option<F>) -> bool {
        let rng = self.world.rng();
        let mut ks = mem::take(&mut self.rust_run);
        ks.clear();
        let start = !matches!(which, Which::Phase(_));
        ks.extend((0..self.rust.len()).filter(|&k| match which {
            Which::Phase(phase) => self.rust[k].phase() == phase,
            Which::Start(only) => only.is_none_or(|o| o == k),
        }));
        if ks.is_empty() {
            self.rust_run = ks;
            return hooks.is_none_or(|h| h(self));
        }
        let frame = object::<FixedFrame>(&self.cx.fixed_frame);
        self.rust_inputs.clear();
        self.rust_inputs.extend(
            frame.players[..self.players as usize]
                .iter()
                .map(|p| p.read()),
        );
        if self.access.is_none() {
            let store = self.world.components();
            self.access = Some(self.rust.iter().map(|r| r.access(&store)).collect());
        }
        let n = self.rust.len();
        self.lent.resize_with(n, Lent::default);
        self.rust_bodies.resize_with(n, Vec::new);
        // Each system's batch: one past the last earlier one it conflicts with.
        let mut batch = mem::take(&mut self.batch);
        batch.clear();
        {
            let access = self.access.as_deref().unwrap_or_default();
            for (i, &k) in ks.iter().enumerate() {
                let after = ks[..i]
                    .iter()
                    .zip(&batch)
                    .filter(|&(&j, _)| access[j].conflicts(&access[k]))
                    .map(|(_, &b)| b + 1)
                    .max()
                    .unwrap_or(0);
                batch.push(after);
            }
        }
        let batches = batch.iter().max().map_or(0, |&b| b + 1);
        // The systems of the first batch that may run beside the hooks: all
        // but those writing in place a record component the hooks may read.
        let mut beside = mem::take(&mut self.rust_beside);
        beside.clear();
        beside.resize(ks.len(), false);
        if let Which::Phase(phase) = which
            && hooks.is_some()
            && self.pool.is_some()
            && self.phase_fuel[phase.point() as usize / 2] >= BESIDE_FUEL
        {
            // `true` first marks a system writing a record component.
            let records = self.world.record_components();
            let access = self.access.as_deref().unwrap_or_default();
            for (i, &k) in ks.iter().enumerate() {
                beside[i] = access[k].writes.iter().any(|c| records.contains(c));
            }
            let read = beside.contains(&true) && self.hooks_read_records(phase);
            for (i, by) in beside.iter_mut().enumerate() {
                *by = batch[i] == 0 && !(*by && read);
            }
        }
        let rounds = usize::from(beside.contains(&true)) + batches;
        let base = self.vm.module().systems().len();
        let tick = self.clock.tick();
        let mut results = mem::take(&mut self.rust_results);
        results.clear();
        results.resize(ks.len(), Ok(()));
        // What the systems run with leaves `self` while they run, so the
        // hooks may run beside them.
        let rust = mem::take(&mut self.rust);
        let inputs = mem::take(&mut self.rust_inputs);
        let access = self.access.take().unwrap_or_default();
        let mut lent = mem::take(&mut self.lent);
        let mut rust_bodies = mem::take(&mut self.rust_bodies);
        let mut buffers = mem::take(&mut self.rust_buffers);
        let pool = self.pool.take();
        let run = RustRun {
            tick,
            point: self.world.moment().point,
            dt: self.clock.fixed_dt(),
            rng,
            base,
            start,
            inputs: &inputs,
            rust: &rust,
        };
        let mut running = true;
        let mut hooks = hooks;
        let besides = rounds > batches;
        if !besides && let Some(hooks) = hooks.take() {
            running = hooks(self);
        }
        let bodies = self.world.bodies();
        buffers.resize_with(n, Buffer::default);
        let mut in_batch = mem::take(&mut self.rust_run_batch);
        let mut batch_results = mem::take(&mut self.rust_batch_results);
        for round in 0..rounds {
            // A round beside the hooks first, if any, then each batch's rest.
            let (first, b) = (
                besides && round == 0,
                round.saturating_sub(usize::from(besides)),
            );
            in_batch.clear();
            in_batch.extend(
                ks.iter()
                    .zip(&batch)
                    .zip(&beside)
                    .filter(|&((_, &kb), &by)| if first { by } else { kb == b && !by })
                    .map(|((&k, _), _)| k),
            );
            if in_batch.is_empty() {
                continue;
            }
            let lends = in_batch.iter().any(|&k| !access[k].writes.is_empty());
            if lends {
                self.world.with_components_mut(|store| {
                    for &k in &in_batch {
                        store.lend(&access[k].writes, &mut lent[k], tick as u32);
                    }
                });
            }
            batch_results.clear();
            batch_results.resize(in_batch.len(), Ok(()));
            // The systems' buffers come out of the world's commands while
            // they run, so the hooks beside them write their own.
            self.world.with_commands(|_, commands| {
                commands.reserve(base + n);
                for &k in &in_batch {
                    mem::swap(&mut commands.buffers[base + k], &mut buffers[k]);
                }
            });
            let store = self.world.component_store();
            let pool = pool.as_ref().filter(|_| first || in_batch.len() > 1);
            let own = Own {
                lent: &mut lent,
                bodies: &mut rust_bodies,
            };
            let beside_hooks = hooks.take();
            let ran = run.all(
                &store,
                &bodies,
                &mut buffers,
                own,
                &in_batch,
                &mut batch_results,
                pool,
                || beside_hooks.map(|h| h(self)),
            );
            if let Some(ran) = ran {
                running = ran;
            }
            drop(store);
            self.world.with_commands(|_, commands| {
                for &k in &in_batch {
                    mem::swap(&mut commands.buffers[base + k], &mut buffers[k]);
                }
            });
            if lends {
                self.world.with_components_mut(|store| {
                    for &k in &in_batch {
                        store.take_back(&mut lent[k]);
                    }
                });
            }
            for (&k, result) in in_batch.iter().zip(batch_results.drain(..)) {
                let at = ks.iter().position(|&j| j == k).expect("in the run");
                results[at] = result;
            }
        }
        (self.rust, self.rust_inputs, self.lent, self.rust_bodies) =
            (rust, inputs, lent, rust_bodies);
        (self.rust_buffers, self.pool, self.access) = (buffers, pool, Some(access));
        (self.rust_run_batch, self.rust_batch_results, self.batch) =
            (in_batch, batch_results, batch);
        self.rust_beside = beside;
        for (i, &k) in ks.iter().enumerate() {
            if results[i].is_ok() {
                self.world
                    .extend_commands(base + k, &mut self.rust_bodies[k]);
            } else {
                self.rust_bodies[k].clear();
            }
            if let Err(message) = mem::replace(&mut results[i], Ok(())) {
                self.world.discard_components(base + k, Mark::default());
                let fault = self.rust_fault(k, message);
                self.faults.push(fault);
            }
        }
        self.rust_results = results;
        self.rust_run = ks;
        running
    }

    /// Runs the `PrePhysics` or `PostPhysics` hooks in system order; false
    /// when the tick's budget ran out.
    fn run_phase(&mut self, around: Around, left: &mut Budget) -> bool {
        let count = match around {
            Around::Pre => self.hooks.pre.len(),
            Around::Post => self.hooks.post.len(),
        };
        for i in 0..count {
            let hook = match around {
                Around::Pre => self.hooks.pre[i],
                Around::Post => self.hooks.post[i],
            };
            let arg = self.cx.fixed_frame.clone();
            if !self.run_hook(hook, arg, left, Phase::Tick) {
                return false;
            }
        }
        true
    }

    /// Hands each contact of the tick to every `CollisionListener`, in the
    /// module's [`CollisionDelivery`] order; false when the tick's budget ran
    /// out.
    fn deliver_collisions(&mut self, tick: u64, left: &mut Budget) -> bool {
        let (events, listeners) = (self.delivering.len(), self.hooks.collision.len());
        let major = self.vm.module().collision_delivery();
        let (outer, inner) = match major {
            CollisionDelivery::EventMajor => (events, listeners),
            CollisionDelivery::ListenerMajor => (listeners, events),
        };
        for o in 0..outer {
            for i in 0..inner {
                let (e, l) = match major {
                    CollisionDelivery::EventMajor => (o, i),
                    CollisionDelivery::ListenerMajor => (i, o),
                };
                let (first, second) = self.delivering[e];
                let event = object::<CollisionEvent>(&self.cx.collision_event);
                event.tick.set(tick);
                event.first.set(first);
                event.second.set(second);
                let arg = self.cx.collision_event.clone();
                if !self.run_hook(self.hooks.collision[l], arg, left, Phase::Tick) {
                    return false;
                }
            }
        }
        true
    }

    /// Loads every `@persist` state from the store before the start: a
    /// stored value of another type converts into the state's, and one that
    /// does not load leaves the initializer's value and a report.
    fn load_persisted(&mut self) {
        let module = self.vm.module().clone();
        let Some(persist) = &mut self.persist else {
            return;
        };
        let slots = || module.systems().iter().flat_map(|s| s.persist.iter());
        if slots().next().is_none() {
            return;
        }
        if !self.vm.granted(PERSIST_CAPABILITY) {
            self.persist_reports
                .extend(slots().map(|slot| PersistReport {
                    key: slot.key.clone(),
                    code: "E6103",
                    message: format!(
                        "the game is not granted `{PERSIST_CAPABILITY}`: `{}` starts from its \
                     initializer and is not stored",
                        slot.key
                    ),
                }));
            self.persist = None;
            return;
        }
        self.vm.set_budget(self.budget);
        for (system, instance) in module.systems().iter().zip(&mut self.instances) {
            for slot in system.persist.iter() {
                let loaded = persist.load(slot, &module, &mut self.vm, instance);
                let at = slot.slot as usize;
                match loaded {
                    Ok(Some(value)) => instance.set_state(at, value),
                    Ok(None) => {}
                    Err(message) => self.persist_reports.push(PersistReport {
                        key: slot.key.clone(),
                        code: "E9111",
                        message: format!(
                            "`{}` did not load, so it starts from its initializer: {message}",
                            slot.key
                        ),
                    }),
                }
                persist.loaded(slot, instance.states()[at].clone());
            }
        }
    }

    /// Stores each `@persist` state whose value changed since it was last
    /// stored, once the interval since the last write is over or `now`.
    fn write_persisted(&mut self, now: bool) {
        let Some(persist) = &mut self.persist else {
            return;
        };
        if !persist.due(now) {
            return;
        }
        if !self.vm.granted(PERSIST_CAPABILITY) {
            return;
        }
        for (system, instance) in self.vm.module().systems().iter().zip(&self.instances) {
            for slot in system.persist.iter() {
                persist.store_changed(slot, &instance.states()[slot.slot as usize]);
            }
        }
    }

    /// Stores every `@persist` state that changed and blocks until the
    /// store has made them durable, as an app going to the background
    /// must; dropping the scheduler does too.
    pub fn suspend(&mut self) {
        self.write_persisted(true);
        if let Some(persist) = &mut self.persist
            && let Err(message) = persist.flush()
        {
            self.persist_reports.push(PersistReport {
                key: "".into(),
                code: "E9111",
                message: format!("persisted state was not stored: {message}"),
            });
        }
    }

    /// Writes changed `@persist` states every `ticks` ticks at most; one
    /// second's worth by default.
    pub fn set_persist_interval(&mut self, ticks: u64) {
        if let Some(persist) = &mut self.persist {
            persist.set_interval(ticks);
        }
    }

    /// The persisted states that did not load or carry, and the writes that
    /// failed, since the last call.
    pub fn take_persist_reports(&mut self) -> Vec<PersistReport> {
        mem::take(&mut self.persist_reports)
    }

    /// Delivers the commands `tick` issued in key order, unless an earlier
    /// run of `tick` delivered them.
    fn deliver_commands(&mut self, tick: u64) {
        if tick < self.delivered {
            self.replayed_commands += self.commands.len() as u64;
            self.commands.clear();
            return;
        }
        self.delivered = tick + 1;
        self.stage.borrow_mut().begin_tick();
        self.deliver_queued(tick);
    }

    /// Delivers the queued commands, issued in `tick` or the start before
    /// it, in key order.
    fn deliver_queued(&mut self, tick: u64) {
        let mut commands = mem::take(&mut self.commands);
        // Hooks issue in run order, which the key order follows except across
        // collision events; a stable sort keeps each system's sequence.
        commands.sort_by_key(|(key, _)| *key);
        for (key, command) in commands.drain(..) {
            self.delivered_commands += 1;
            if let Err(fault) = self.vm.deliver(&command) {
                self.faults.push(SystemFault {
                    system: key.system,
                    tick,
                    code: fault.kind.code(),
                    fault,
                });
            }
        }
        self.commands = commands;
    }

    /// Runs one hook on what is left of the shared budget; false when the
    /// budget ran out.
    fn run_hook(&mut self, hook: Hook, arg: Value, left: &mut Budget, phase: Phase) -> bool {
        self.vm.set_budget(*left);
        let mark = self.world.mark_for(hook.system);
        if phase != Phase::Frame {
            self.world.open(hook.system);
        }
        let result = self
            .vm
            .call(&mut self.instances[hook.system], hook.chunk, &[arg]);
        self.world.close();
        let cost = self.vm.cost();
        self.hook_fuel = self.hook_fuel.wrapping_add(cost.instructions);
        left.instructions = left.instructions.saturating_sub(cost.instructions);
        left.native_calls = left.native_calls.saturating_sub(cost.native_calls);
        if phase != Phase::Frame {
            let tick = self.clock.tick();
            let sequence = &mut self.sequences[hook.system];
            for command in self.vm.deferred_mut().drain(..) {
                let key = CommandKey {
                    tick,
                    system: hook.system,
                    sequence: *sequence,
                };
                *sequence += 1;
                self.commands.push((key, command));
            }
        }
        let Err(fault) = result else {
            return true;
        };
        self.world.rollback(mark);
        let exhausted = matches!(
            fault.kind,
            FaultKind::InstructionBudget | FaultKind::NativeCallBudget
        );
        let code = match phase {
            Phase::Tick if exhausted => "E9102",
            _ => fault.kind.code(),
        };
        self.faults.push(SystemFault {
            system: hook.system,
            tick: self.clock.tick(),
            code,
            fault,
        });
        !exhausted
    }
}

/// Which Rust systems a run runs.
#[derive(Debug, Clone, Copy)]
enum Which {
    /// The start of every one, or of the one added.
    Start(Option<usize>),
    /// The ones of a phase.
    Phase(SystemPhase),
}

/// What a phase's Rust systems run with.
struct RustRun<'a> {
    tick: u64,
    point: u8,
    dt: f64,
    /// The world's random state the streams are seeded from.
    rng: u64,
    /// The first Rust system's writer.
    base: usize,
    start: bool,
    inputs: &'a [TickInput],
    rust: &'a [Arc<dyn RustSystem>],
}

/// The most threads a phase's Rust systems run on.
pub const MAX_THREADS: usize = 32;

/// The instructions a phase's hooks spent last time for its Rust systems to
/// run beside them, on the workers: below it, waking the workers while the
/// caller runs the hooks costs more than the overlap saves.
const BESIDE_FUEL: u64 = 4096;

/// The worker threads Rust systems run on.
#[cfg(all(feature = "std", not(target_arch = "wasm32")))]
type Workers = crate::pool::Pool;

/// No worker threads: a target without them.
#[cfg(not(all(feature = "std", not(target_arch = "wasm32"))))]
#[derive(Debug)]
struct Workers;

/// What each Rust system of a run owns besides its command buffer, by
/// system index.
struct Own<'a> {
    lent: &'a mut [Lent],
    bodies: &'a mut [Vec<world::Command>],
}

impl<'a> Own<'a> {
    /// Its first `at` systems' and the rest.
    fn split_at(self, at: usize) -> (Own<'a>, Own<'a>) {
        let (lent, more_lent) = self.lent.split_at_mut(at);
        let (bodies, more_bodies) = self.bodies.split_at_mut(at);
        (
            Own { lent, bodies },
            Own {
                lent: more_lent,
                bodies: more_bodies,
            },
        )
    }
}

impl RustRun<'_> {
    /// Runs Rust system `k` writing into `buffer` and `body_commands`, its
    /// own.
    fn one(
        &self,
        store: &ComponentStore,
        bodies: &Bodies,
        buffer: &mut Buffer,
        lent: &mut Lent,
        body_commands: &mut Vec<world::Command>,
        k: usize,
    ) -> Result<(), String> {
        let writer = self.base + k;
        let mut cx = SystemCx {
            tick: self.tick,
            point: self.point,
            dt: self.dt,
            players: self.inputs,
            rng: stream_seed(self.rng, self.tick, self.point, writer),
            writer: Writer::over(store, buffer),
            lent,
            bodies: world::BodyView::new(bodies),
            body_commands,
        };
        let system = &self.rust[k];
        if self.start {
            system.start(&mut cx)
        } else {
            system.run(&mut cx)
        }
    }

    /// Runs the Rust systems `ks`, ascending, each into its buffer of
    /// `buffers` (the Rust systems', by index), on `pool`'s threads when
    /// there is one, each taking a contiguous run of them and so its own
    /// buffers.
    #[allow(clippy::too_many_arguments)]
    fn all<R>(
        &self,
        store: &ComponentStore,
        bodies: &Bodies,
        buffers: &mut [Buffer],
        own: Own<'_>,
        ks: &[usize],
        results: &mut [Result<(), String>],
        pool: Option<&Workers>,
        beside: impl FnOnce() -> R,
    ) -> R {
        #[cfg(all(feature = "std", not(target_arch = "wasm32")))]
        if let Some(pool) = pool {
            let threads = pool.threads().min(ks.len()).min(MAX_THREADS);
            let per = ks.len().div_ceil(threads);
            let mut jobs: [Option<_>; MAX_THREADS] = core::array::from_fn(|_| None);
            let (mut buffers, mut own, mut results, mut ks, mut offset) =
                (buffers, own, results, ks, 0);
            let mut n = 0;
            while !ks.is_empty() {
                let take = per.min(ks.len());
                let (chunk, rest) = ks.split_at(take);
                let end = chunk[take - 1] + 1 - offset;
                let (bufs, more) = mem::take(&mut buffers).split_at_mut(end);
                let (mine, more_own) = own.split_at(end);
                let (res, more_res) = mem::take(&mut results).split_at_mut(take);
                let first = offset;
                jobs[n] = Some(move || {
                    for (i, &k) in chunk.iter().enumerate() {
                        let j = k - first;
                        res[i] = self.one(
                            store,
                            bodies,
                            &mut bufs[j],
                            &mut mine.lent[j],
                            &mut mine.bodies[j],
                            k,
                        );
                    }
                });
                n += 1;
                (buffers, own, results, ks, offset) =
                    (more, more_own, more_res, rest, offset + end);
            }
            return pool.run_beside(&mut jobs[..n], beside);
        }
        let _ = pool;
        let out = beside();
        for (i, &k) in ks.iter().enumerate() {
            results[i] = self.one(
                store,
                bodies,
                &mut buffers[k],
                &mut own.lent[k],
                &mut own.bodies[k],
                k,
            );
        }
        out
    }
}

/// The physics phase a tick runs hooks around the step in.
#[derive(Debug, Clone, Copy)]
enum Around {
    Pre,
    Post,
}

/// The actions of `game`'s input schema.
pub(super) fn actions(game: &Scheduler) -> usize {
    input_schema(game.vm.module()).actions.len()
}

/// A module's hooks by phase, each in system order.
struct Hooks {
    start: Box<[Hook]>,
    fixed: Box<[Hook]>,
    pre: Box<[Hook]>,
    post: Box<[Hook]>,
    frame: Box<[Hook]>,
    collision: Box<[Hook]>,
    /// The `AudioListener` hooks, run each frame for each audio event.
    listen: Box<[Hook]>,
}

impl Hooks {
    fn of(module: &Module) -> Hooks {
        let (mut start, mut fixed) = (Vec::new(), Vec::new());
        let (mut frame, mut collision) = (Vec::new(), Vec::new());
        let mut listen = Vec::new();
        let (mut pre, mut post) = (Vec::new(), Vec::new());
        for (index, system) in module.systems().iter().enumerate() {
            let bind = |hooks: &mut Vec<Hook>, id, quick| {
                if let Some(chunk) = system.hook(id) {
                    hooks.push(Hook {
                        system: index,
                        chunk,
                        quick,
                    });
                }
            };
            bind(&mut start, STARTUP, false);
            bind(&mut start, QUICK_START, true);
            bind(&mut fixed, FIXED_UPDATE, false);
            bind(&mut fixed, QUICK_FIXED, true);
            bind(&mut pre, PRE_PHYSICS, false);
            bind(&mut post, POST_PHYSICS, false);
            bind(&mut frame, FRAME_UPDATE, false);
            bind(&mut collision, COLLISION, false);
            bind(&mut listen, AUDIO_EVENT, false);
        }
        Hooks {
            start: start.into(),
            fixed: fixed.into(),
            pre: pre.into(),
            post: post.into(),
            frame: frame.into(),
            collision: collision.into(),
            listen: listen.into(),
        }
    }
}

/// The handles hooks receive, over one world.
struct Contexts {
    game_start: Value,
    quick_start: Value,
    fixed_frame: Value,
    quick_frame: Value,
    render_frame: Value,
    collision_event: Value,
}

impl Contexts {
    /// Contexts over `world` for an input map of `actions` actions and a
    /// fixed step of `fixed_dt` seconds.
    fn new(
        world: &Obj<GameWorld>,
        stage: &Rc<RefCell<Stage>>,
        actions: usize,
        fixed_dt: f64,
    ) -> Contexts {
        let kit = Kit::new(world, stage);
        let game_start = Obj::new(GameStart {
            tick: 0.into(),
            world: world.clone(),
            kit: kit.clone(),
        });
        let players: Box<[Obj<InputSnapshot>]> = (0..MAX_PLAYERS)
            .map(|_| Obj::new(InputSnapshot::new(actions)))
            .collect();
        let fixed_frame = Obj::new(FixedFrame {
            tick: 0.into(),
            dt: fixed_dt,
            input: players[0].clone(),
            players,
            count: 1.into(),
            world: world.clone(),
            kit: kit.clone(),
        });
        Contexts {
            quick_start: handle(QuickStart {
                start: game_start.clone(),
            }),
            game_start: game_start.into_value(),
            quick_frame: handle(QuickFrame {
                frame: fixed_frame.clone(),
            }),
            fixed_frame: fixed_frame.into_value(),
            render_frame: handle(RenderFrame {
                dt: 0.0.into(),
                time: 0.0.into(),
                alpha: 0.0.into(),
                world: world.clone(),
                kit: kit.clone(),
            }),
            collision_event: handle(CollisionEvent {
                tick: 0.into(),
                first: Default::default(),
                second: Default::default(),
                world: world.clone(),
                kit,
            }),
        }
    }
}

impl Drop for Scheduler {
    fn drop(&mut self) {
        self.suspend();
    }
}

/// Moves the [`AudioLink`] attached in `from` to `to`.
#[cfg(feature = "std")]
fn carry_audio(from: &mut Services, to: &mut Services) {
    if let Some(link) = from.remove::<AudioLink>() {
        to.insert(link);
    }
}

/// Without `std` no audio link is attached.
#[cfg(not(feature = "std"))]
fn carry_audio(_from: &mut Services, _to: &mut Services) {}

/// The oldest event the audio thread sent through the [`AudioLink`]
/// attached in `services`.
#[cfg(feature = "std")]
fn next_audio_event(services: &mut Services) -> Option<i64> {
    services.get_mut::<AudioLink>()?.receive()
}

/// Without `std` no audio thread sends events.
#[cfg(not(feature = "std"))]
fn next_audio_event(_services: &mut Services) -> Option<i64> {
    None
}

/// Sets each `@persist` state of the instances `to` of `vm`'s build to the
/// value of the state the build `old` persisted under the same key in
/// `from`, converted into its type, reporting each that does not convert.
fn carry_persisted(
    (old, from): (&Module, &[Instance]),
    vm: &mut Vm,
    to: &mut [Instance],
    reports: &mut Vec<PersistReport>,
) {
    let new = vm.module().clone();
    for (system, instance) in new.systems().iter().zip(to) {
        for slot in system.persist.iter() {
            let found = old.systems().iter().zip(from).find_map(|(s, instance)| {
                let before = s.persist.iter().find(|p| p.key == slot.key)?;
                Some((before, instance.states()[before.slot as usize].clone()))
            });
            let Some((before, value)) = found else {
                continue;
            };
            match carry(before, value, slot, &new, vm, instance) {
                Ok(value) => instance.set_state(slot.slot as usize, value),
                Err(message) => reports.push(PersistReport {
                    key: slot.key.clone(),
                    code: "E9111",
                    message: format!(
                        "`{}` did not carry into the new build, so it starts from its \
                         initializer: {message}",
                        slot.key
                    ),
                }),
            }
        }
    }
}

/// One instance of every system of `vm`'s module, at `tick`.
fn instantiate(vm: &mut Vm, tick: u64) -> Result<Vec<Instance>, SystemFault> {
    let module = vm.module().clone();
    module
        .systems()
        .iter()
        .enumerate()
        .map(|(index, system)| {
            vm.instantiate(system.component, [])
                .map_err(|fault| SystemFault {
                    system: index,
                    tick,
                    code: fault.kind.code(),
                    fault,
                })
        })
        .collect()
}

/// Sets each `@local` state of the instances `to` of build `new` that build
/// `old` declared under the same identity and schema to its value in
/// `from`, unless that value holds a closure. Returns the states carried.
fn carry_locals(old: &Module, from: &[Instance], new: &Module, to: &mut [Instance]) -> u32 {
    let mut carried = 0;
    for (system, instance) in new.systems().iter().zip(to) {
        let Some(i) = old.systems().iter().position(|s| s.id == system.id) else {
            continue;
        };
        let before = &old.systems()[i].locals;
        for local in system.locals.iter() {
            let Ok(at) = before.binary_search_by_key(&local.id, |s| s.id) else {
                continue;
            };
            let value = &from[i].states()[before[at].slot as usize];
            if before[at].schema == local.schema && !holds_closure(value) {
                instance.set_state(local.slot as usize, value.clone());
                carried += 1;
            }
        }
    }
    carried
}

fn holds_closure(value: &Value) -> bool {
    match value {
        Value::Closure(_) => true,
        Value::List(items) => items.iter().any(holds_closure),
        Value::Agg(aggregate) => aggregate.fields.iter().any(holds_closure),
        _ => false,
    }
}

/// The module's input schema, or the default `InputAction` set's.
fn input_schema(module: &Module) -> Cow<'_, InputSchema> {
    module
        .input()
        .map_or_else(|| Cow::Owned(InputSchema::standard()), Cow::Borrowed)
}

fn handle<T: NativeObject>(object: T) -> Value {
    Obj::new(object).into_value()
}

fn object<T: NativeObject>(value: &Value) -> &T {
    match value {
        Value::Handle(handle) => handle.get().expect("a scheduler-owned handle"),
        _ => unreachable!("a scheduler-owned handle"),
    }
}
