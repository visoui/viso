//! The fixed-step scheduler over a module's systems.

use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::string::ToString;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Ref, RefCell, RefMut};
use core::mem;

pub use viso_schema::systems::Rebuild;

mod publish;
mod sides;
pub use publish::{Published, Publishing};

use super::audio::AUDIO_EVENT;
#[cfg(feature = "std")]
use super::audio::AudioLink;
use super::history::{History, ReplayError, Replayed};
use super::input::InputLatch;
use super::kit::{Kit, Stage};
use super::physics::{Arcade, Physics, PhysicsTier};
use super::plugin::{BUILT_IN, Plugin, PluginBuild, PluginInfo, Saves};
use super::profile::{Profiler, SpanKind, TICK_THREAD, TickProfile};
use super::quick::{QUICK_FIXED, QUICK_START, QuickFrame, QuickStart};
use super::schedule::{
    Collision, FixedUpdate, IntoConfig, PhaseLabel, Physics as PhysicsPhase, PostPhysics,
    PrePhysics, Schedule, Startup,
};
use super::snapshot::{GameSnapshot, Restored, SystemState};
use super::storage::{PageCounts, Resource, Store};
use super::tape::{InputTape, Playback, Recorder, TapeError, TapePatch};
use super::world::{COLLISION_PHASE, PHYSICS_PHASE, POST_PHASE, PRE_PHASE};
use super::{
    COLLISION, Clock, CollisionDelivery, CollisionEvent, EntityId, FIXED_UPDATE, FRAME_UPDATE,
    FixedFrame, GameStart, GameWorld, InputSnapshot, MAX_PLAYERS, POST_PHYSICS, PRE_PHYSICS,
    RenderFrame, STARTUP, TickInput, Transform, WorldPhysics,
};
use crate::kit::RebindCue;
use crate::schedule::SpanName;
use viso_behavior::aot::build_hash;
use viso_behavior::input::Action;
use viso_behavior::input::{InputSchema, Key, PadButton, PadStick, Rebind, TouchButton};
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
    /// The stable diagnostic code: `E9102` when a tick's hook ran out of
    /// fuel, otherwise the fault's own.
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
    /// No plugin gives the physics engine the module names (`[simulation]
    /// physics`, `E9116`).
    Engine(EngineMissing),
}

/// The physics engine a module names that the game was not given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineMissing {
    /// The engine the module names.
    pub wanted: String,
    /// The engine the game would step with.
    pub has: String,
}

impl EngineMissing {
    /// The stable diagnostic code.
    pub fn code(&self) -> &'static str {
        "E9116"
    }

    /// Whether `world` steps with what `module` names, else what it lacks.
    fn check(module: &Module, world: &GameWorld) -> Result<(), EngineMissing> {
        let Some(wanted) = module.physics() else {
            return Ok(());
        };
        let (has, _) = world.physics();
        if has == wanted {
            return Ok(());
        }
        Err(EngineMissing {
            wanted: wanted.to_owned(),
            has,
        })
    }
}

impl core::fmt::Display for EngineMissing {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "the build steps with the physics engine `{}` (`[simulation] physics`), and no \
             plugin given gives it; the game has `{}`",
            self.wanted, self.has
        )
    }
}

impl GameError {
    /// The stable diagnostic code.
    pub fn code(&self) -> &'static str {
        match self {
            GameError::Fault(fault) => fault.code,
            GameError::Physics(tier) => tier.code(),
            GameError::Engine(missing) => missing.code(),
        }
    }
}

impl core::fmt::Display for GameError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            GameError::Fault(fault) => write!(f, "{}: {}", fault.code, fault.fault),
            GameError::Physics(tier) => write!(f, "{}: {tier}", tier.code()),
            GameError::Engine(missing) => write!(f, "{}: {missing}", missing.code()),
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
    /// A tick's collision hooks, each delivery at its own order.
    Collision,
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
/// first tick, each on its own budget; a fault there fails the whole start, and
/// the commands the start issued are delivered only once it succeeded,
/// before the first tick's. A `QuickGame.fixed` runs as a `FixedUpdate`.
/// Hooks run in [`Module::systems`](viso_behavior::Module::systems) order, which the
/// compiler sorts by `@after`/`@before`. Every hook call is its own transaction: a fault
/// discards that call's state writes, is recorded as a [`SystemFault`], and the
/// next system still runs. Each hook call has its own fuel, the budget: one
/// that runs out faults alone (`E9102` in a tick); the tick's total is a
/// diagnostic ([`tick_fuel`](Scheduler::tick_fuel)), never a cut-off.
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
    /// The hash of the level played, 0 for none.
    content: u64,
    clock: Clock,
    budget: Budget,
    /// The fuel the running tick's hooks spent so far, and the last tick's.
    fuel: u64,
    last_fuel: u64,
    fuel_warning: Option<u64>,
    fuel_warnings: Vec<(u64, u64)>,
    /// What the viewport last noted it drew anew.
    rows_uploaded: core::cell::Cell<u64>,
    scene_bytes: core::cell::Cell<(u64, u64)>,
    /// The contacts the last tick dropped over `[simulation] max_contacts`.
    contacts_dropped: u64,
    region_moves: u64,
    /// The `.vs` hooks the last tick ran on the sides.
    hooks_beside: u64,
    /// The tick profiler, while on.
    profiler: Option<Box<Profiler>>,
    instances: Vec<Instance>,
    /// Raised each time `instances` is replaced, a tick runs or the World
    /// is restored or rewound: with each instance's
    /// [`changes`](Instance::changes), what a query reads stays while both do.
    epoch: u64,
    query_calls: u64,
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
    /// The last tick's wall time.
    tick_ns: u64,
    /// What the last tick's pages did.
    tick_pages: PageCounts,
    /// The plugins the host added, in order.
    plugins: Vec<Box<dyn Plugin>>,
    /// Whether the kit's behavior systems are in the schedule.
    behaviors: bool,
    history: Option<History>,
    /// What an editor placed since the last tick, for the history.
    noted: RefCell<Vec<(EntityId, Transform)>>,
    /// The store `@persist` states load from and are written to.
    persist: Option<Persistence>,
    persist_reports: Vec<PersistReport>,
    /// The player's own bindings over the package's.
    rebind: Rebind,
    /// The players in the game, `frame.players()`.
    players: u32,
    /// What links a module a replayed tape swaps in, as the host links the
    /// game's own.
    linker: Option<Linker>,
    /// The Rust systems, each running after its phase's `.vs` systems.
    systems: Schedule,
    /// The delivery a collision hook runs at, in the tick's collision phase.
    deliveries: u16,
    /// On a simulation thread: what each tick publishes, its Presentation
    /// commands encoded instead of delivered.
    outbox: Option<Box<publish::Outbox>>,
    /// On a presentation side: the published states it shows, by system.
    shown: Option<Box<publish::Shown>>,
    /// The sides its fixed hooks run in batches on, once made.
    sides: Option<Box<sides::Sides>>,
    /// By fixed hook, whether it ran this tick, kept for its buffer.
    hooks_done: Vec<bool>,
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
        Scheduler::start(vm, seed, Box::new(Arcade::default()))
    }

    /// [`Scheduler::with_seed`] with the world stepped by `physics` instead of
    /// the built-in [`Arcade`] engine.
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
        let game = Scheduler::assemble(vm, seed, physics)?;
        EngineMissing::check(game.vm.module(), &game.world).map_err(GameError::Engine)?;
        Ok(game.begin()?)
    }

    /// [`Scheduler::with_seed`] with `plugins` added before the start, so
    /// its `Startup` systems and hooks find what they register: their
    /// components, resources, systems and physics engine.
    ///
    /// # Errors
    ///
    /// As [`add_plugin`](Self::add_plugin), or [`GameError::Fault`] as
    /// [`Scheduler::new`].
    pub fn with_plugins(
        vm: Vm,
        seed: u64,
        plugins: impl IntoIterator<Item = Box<dyn Plugin>>,
    ) -> Result<Scheduler, GameError> {
        let mut scheduler = Scheduler::assemble(vm, seed, Box::new(Arcade::default()))?;
        for plugin in plugins {
            scheduler.add_plugin(plugin)?;
        }
        EngineMissing::check(scheduler.vm.module(), &scheduler.world).map_err(GameError::Engine)?;
        Ok(scheduler.begin()?)
    }

    fn start(vm: Vm, seed: u64, physics: Box<dyn Physics>) -> Result<Scheduler, SystemFault> {
        Scheduler::assemble(vm, seed, physics)?.begin()
    }

    /// Starts an assembled scheduler: loads what it persisted and runs the
    /// start.
    fn begin(self) -> Result<Scheduler, SystemFault> {
        let mut scheduler = self;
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
        let publishing = vm.services_mut().remove::<Publishing>().is_some();
        let clock = Clock::at_rate(module.tick_rate());
        let instances = instantiate(&mut vm, clock.tick())?;
        let schema = input_schema(&module);
        let world = Obj::new(GameWorld::with_physics(seed, physics));
        let stage = Rc::default();
        let persist = vm
            .services_mut()
            .remove::<Persist>()
            .map(|p| Persistence::new(p, u64::from(module.tick_rate())));
        let mut game = Scheduler {
            budget: vm.budget(),
            fuel: 0,
            last_fuel: 0,
            tick_ns: 0,
            tick_pages: PageCounts::default(),
            fuel_warning: None,
            fuel_warnings: Vec::new(),
            rows_uploaded: core::cell::Cell::new(0),
            scene_bytes: core::cell::Cell::new((0, 0)),
            contacts_dropped: 0,
            region_moves: 0,
            hooks_beside: 0,
            profiler: None,
            build: build_hash(&module),
            content: 0,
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
            noted: RefCell::new(Vec::new()),
            persist,
            persist_reports: Vec::new(),
            rebind: Rebind::default(),
            players: 1,
            linker: None,
            systems: Schedule::new(),
            plugins: Vec::new(),
            behaviors: false,
            deliveries: 0,
            outbox: publishing.then(Box::default),
            shown: None,
            sides: None,
            hooks_done: Vec::new(),
            instances,
            epoch: 0,
            query_calls: 0,
        };
        // Characters face their motion whatever engine moves them.
        crate::kit::steer::install_facing(&mut PluginBuild {
            systems: &mut game.systems,
            inits: &mut Vec::new(),
            physics: &mut None,
        });
        game.build = build_with(build_hash(&module), &game.systems, &game.world);
        game.install_behaviors();
        game.load_settings();
        Ok(game)
    }

    /// Adds the kit's behavior systems, plain systems over `walk` whatever
    /// engine steps the world, once the module steers anything; the build
    /// counts them as it counts any system.
    fn install_behaviors(&mut self) {
        if self.behaviors || !crate::kit::steer::steers(self.vm.module()) {
            return;
        }
        crate::kit::steer::install(&mut PluginBuild {
            systems: &mut self.systems,
            inits: &mut Vec::new(),
            physics: &mut None,
        });
        self.behaviors = true;
        self.build = build_with(build_hash(self.vm.module()), &self.systems, &self.world);
    }

    /// Rebuilds the world, as a change to the start or the world's
    /// construction needs: every system gets a fresh instance, the world
    /// empties and takes its seed again, the clock returns to tick 0, and the
    /// start runs again; with [`Rebuild::KeepPlaces`] the entities it
    /// spawns under a scene key, and the characters it spawns without one,
    /// take the place and motion of the old ones of their stable key.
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
        self.epoch += 1;
        self.forget_published_states();
        if self.persist.is_some() {
            let module = self.vm.module().clone();
            carry_persisted(
                (&module, &instances),
                &mut self.vm,
                &mut self.instances,
                &mut self.persist_reports,
            );
        }
        let (store, rng) = (self.world.revision(), self.world.rng());
        let physics = self.world.save_physics();
        let (tick, delivered) = (self.clock.tick(), self.delivered);
        let collisions = mem::take(&mut self.collisions);
        // A fresh world: the engine starts afresh too.
        self.world.reset(self.seed);
        self.systems.reset();
        self.clock.rewind(0);
        self.delivered = 0;
        match self.prove_start(&store, keep) {
            Ok(carried) => {
                self.restart_tapes();
                self.stage.borrow_mut().reset();
                self.deliver_queued(0);
                Ok(carried)
            }
            Err(fault) => {
                self.instances = instances;
                self.epoch += 1;
                self.forget_published_states();
                let _ = self.world.restore(store, rng, physics.as_ref());
                let _ = self.bind_records();
                self.systems.reset();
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
        shadow.systems = self.systems.fork();
        shadow.behaviors = self.behaviors;
        shadow.install_behaviors();
        shadow.world.add_inits(&self.world.inits());
        shadow.plugins = self.plugins.iter().map(|p| p.fork()).collect();
        for plugin in &shadow.plugins {
            plugin_tier(&**plugin, shadow.vm.module().determinism())?;
        }
        shadow.build = build_with(
            build_hash(shadow.vm.module()),
            &shadow.systems,
            &shadow.world,
        );
        shadow.input = self.input.clone();
        shadow
            .input
            .remap(&rebound(&input_schema(&module), &self.rebind));
        match shadow.prove_start(&self.world.revision(), keep) {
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
                // A publishing game keeps publishing, its states encoded anew.
                shadow.outbox = self.outbox.take();
                shadow.profiler = self.profiler.take();
                shadow
                    .systems
                    .set_timing(shadow.profiler.as_ref().map(|p| p.epoch));
                shadow.forget_published_states();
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
    fn prove_start(&mut self, old: &Store, keep: Rebuild) -> Result<u32, SystemFault> {
        self.run_start()?;
        let carried = match keep {
            Rebuild::Fresh => 0,
            Rebuild::KeepPlaces => self.world.carry_characters(old),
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
        let _ = self
            .world
            .restore(started.world.clone(), started.rng, started.physics.as_ref());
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
        if !self.behaviors && crate::kit::steer::steers(&module) {
            // Before the build is counted; an empty schedule's systems
            // change nothing should the reload fail.
            crate::kit::steer::install(&mut PluginBuild {
                systems: &mut self.systems,
                inits: &mut Vec::new(),
                physics: &mut None,
            });
            self.behaviors = true;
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
        self.input.remap(&rebound(&schema, &self.rebind));
        let old = Box::new(OldBuild {
            hooks: mem::replace(&mut self.hooks, Hooks::of(&module)),
            build: mem::replace(
                &mut self.build,
                build_with(build_hash(&module), &self.systems, &self.world),
            ),
            budget: mem::replace(&mut self.budget, vm.budget()),
            sequences: mem::replace(&mut self.sequences, vec![0; module.systems().len()].into()),
            instances: {
                self.epoch += 1;
                mem::replace(&mut self.instances, instances)
            },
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
        self.forget_published_states();
        self.vm = old.vm;
        self.instances = old.instances;
        self.epoch += 1;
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

    /// Runs every start hook in system order, each on its own budget, then
    /// commits their world commands, leaving the Presentation commands they
    /// issued queued; the first fault ends the start and discards both.
    fn run_start(&mut self) -> Result<(), SystemFault> {
        self.bind_records()?;
        self.name_vs_systems();
        if self.hooks.start.is_empty() && !self.systems.runs(Startup::PHASE) {
            return Ok(());
        }
        let tick = self.clock.tick();
        let before = self.world.revision();
        let rng = self.world.rng();
        self.world.begin_start(tick);
        self.sequences.fill(0);
        object::<GameStart>(&self.cx.game_start).tick.set(tick);
        self.vm.defer_presentation(true);
        let faults = self.faults.len();
        for i in 0..self.hooks.start.len() {
            let hook = self.hooks.start[i];
            let arg = if hook.quick {
                self.cx.quick_start.clone()
            } else {
                self.cx.game_start.clone()
            };
            self.run_hook(hook, arg, Phase::Start);
            if self.faults.len() > faults {
                break;
            }
        }
        if self.faults.len() == faults {
            self.run_systems(Startup::PHASE);
        } else {
            self.world.commit();
        }
        self.vm.defer_presentation(false);
        if let Some(fault) = self.faults.drain(faults..).next() {
            self.commands.clear();
            let _ = self.world.restore(before, rng, None);
            return Err(fault);
        }
        self.world.propagate();
        self.region_moves = self.world.group(self.vm.module().cell_size()).into();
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
        if tape.content != 0 && tape.content != self.content {
            return Err(TapeError {
                line: None,
                message: format!(
                    "the tape was recorded on level {:#018x}, the game plays {:#018x}",
                    tape.content, self.content
                ),
            });
        }
        if let Some(start) = &tape.start
            && Module::decode(start).map(|m| build_with(build_hash(&m), &self.systems, &self.world))
                != Ok(self.build)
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
            Err(GameError::Physics(_) | GameError::Engine(_)) => {}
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
        let mut tape = self.recorder.take()?.finish(self.build);
        tape.content = self.content;
        Some(tape)
    }

    /// The hash identifying the running build, as a snapshot and a tape
    /// record it.
    pub fn build(&self) -> u64 {
        self.build
    }

    /// The hash of the level the game plays ([`Level::hash`](crate::Level::hash)),
    /// 0 for none: what a tape records and rollback peers check beside the
    /// build.
    pub fn content(&self) -> u64 {
        self.content
    }

    /// Plays level `hash` from here on; the session sets it as it loads
    /// the level.
    pub fn set_content(&mut self, hash: u64) {
        self.content = hash;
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

    /// The stage, for a presentation drawing the game to cue the sounds
    /// it plays (an animation's): held only while it cues, never across a
    /// step or a fill.
    pub fn stage_cues(&self) -> RefMut<'_, Stage> {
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

    /// The budget each hook call runs on: its fuel (`hook_fuel`), native
    /// calls, memory and depth.
    pub fn budget(&self) -> Budget {
        self.budget
    }

    /// Replaces each hook call's budget.
    pub fn set_budget(&mut self, budget: Budget) {
        self.budget = budget;
    }

    /// Notes the instance rows a viewport's last frame drew anew
    /// (`game.rows_uploaded`).
    pub fn note_rows_uploaded(&self, rows: u64) {
        self.rows_uploaded.set(rows);
    }

    /// Notes the bytes of static cell groups a viewport's last frame made
    /// and holds (`game.upload_bytes`, `game.gpu_bytes`).
    pub fn note_scene_bytes(&self, uploaded: u64, held: u64) {
        self.scene_bytes.set((uploaded, held));
    }

    /// The game's counters as of the last tick: what dev tools and benches
    /// read.
    pub fn counters(&self) -> GameCounters {
        let cells = self.world.cell_counts();
        let nav = self.world.nav_stats();
        let store = self.world.store();
        GameCounters {
            cells,
            tick_ms: self.tick_ns as f64 / 1e6,
            tick_fuel: self.last_fuel,
            batches: self.systems.batch_count(),
            late_frames: 0,
            pages: self.tick_pages,
            rows_uploaded: self.rows_uploaded.get(),
            upload_bytes: self.scene_bytes.get().0,
            gpu_bytes: self.scene_bytes.get().1,
            contacts_dropped: self.contacts_dropped,
            region_moves: self.region_moves,
            hooks_beside: self.hooks_beside,
            entities: store.len(),
            tables: store.tables(),
            nav_walking: nav.walked,
            nav_tiles: nav.tiles,
            history_bytes: self.history_bytes(),
        }
    }

    /// The fuel the last tick's hooks spent together (`game.tick_fuel`): a
    /// diagnostic, never a cut-off.
    pub fn tick_fuel(&self) -> u64 {
        self.last_fuel
    }

    /// Warns of each tick whose hooks spend more than `limit` fuel together
    /// (`[simulation] tick_fuel`), or of none.
    pub fn set_tick_fuel_warning(&mut self, limit: Option<u64>) {
        self.fuel_warning = limit;
    }

    /// The ticks over the tick-fuel warning since the last call, with the
    /// fuel each spent.
    pub fn take_fuel_warnings(&mut self) -> Vec<(u64, u64)> {
        mem::take(&mut self.fuel_warnings)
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
        self.query_calls += 1;
        self.vm.set_budget(self.budget);
        let result = self.vm.call(&mut self.instances[system], chunk, &[]);
        self.vm.deferred_mut().clear();
        result.map(|outcome| outcome.value)
    }

    /// What a [`query`](Self::query) of system `system` reads: the same
    /// while no tick ran, the World was not restored, and its instance is
    /// the same one, unchanged.
    ///
    /// # Panics
    ///
    /// If `system` is out of range.
    pub fn query_key(&self, system: usize) -> (u64, u64) {
        (self.epoch, self.instances[system].changes())
    }

    /// How many [`query`](Self::query) calls ran: for a host's counters.
    pub fn query_calls(&self) -> u64 {
        self.query_calls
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
        let cap = self.history.as_ref().map(History::cap);
        let mut history = History::new(u64::from(seconds) * rate, rate / 4, input);
        if let Some(cap) = cap {
            history.set_cap(cap);
        }
        self.history = Some(history);
    }

    /// Whether the scheduler keeps a history.
    pub fn keeps_history(&self) -> bool {
        self.history.is_some()
    }

    /// Stops keeping a history and frees it.
    pub fn drop_history(&mut self) {
        self.history = None;
        self.world.keep_history_from(None);
    }

    /// Caps the memory the history's snapshots hold beyond the live world
    /// ([`DEFAULT_HISTORY_BYTES`](crate::DEFAULT_HISTORY_BYTES) by
    /// default): over it, the snapshots are thinned, then the oldest dropped,
    /// so a replay reaches less far back.
    pub fn set_history_cap(&mut self, bytes: usize) {
        if let Some(history) = &mut self.history {
            history.set_cap(bytes);
        }
    }

    /// The bytes the history's snapshots hold beyond the newest
    /// (`game.history_bytes`); 0 without a history.
    pub fn history_bytes(&self) -> usize {
        self.history.as_ref().map_or(0, History::bytes)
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
        self.file_edits();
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
            self.place_edits();
            self.run_tick();
        }
        self.place_edits();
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

    /// Keeps that an editor placed `id` at `transform` while the game stood
    /// still: a dev history places it again when a replay reaches this
    /// tick, so a reload does not quietly undo the edit.
    pub fn note_edit(&self, id: EntityId, transform: Transform) {
        self.noted.borrow_mut().push((id, transform));
    }

    /// Files the edits noted since the last tick under the tick now.
    fn file_edits(&mut self) {
        let noted = core::mem::take(self.noted.get_mut());
        if let Some(history) = &mut self.history {
            let tick = self.clock.tick();
            for (id, t) in noted {
                history.record_edit(tick, id, t);
            }
        }
    }

    /// Places again what an editor placed at the tick now.
    fn place_edits(&mut self) {
        let Some(history) = &self.history else {
            return;
        };
        let tick = self.clock.tick();
        let edits: Vec<_> = history.edits_at(tick).collect();
        for (id, t) in edits {
            // Gone on the new code: nothing to place.
            let _ = self.world.place(id, t);
        }
    }

    /// `look` at the game as `past` holds it, then the game as it is again:
    /// a recording, the dev history and a replayed tape are left where they
    /// were, as if it never went back.
    pub(crate) fn look_back<R>(
        &mut self,
        past: &GameSnapshot,
        look: impl FnOnce(&Scheduler) -> R,
    ) -> R {
        let now = self.snapshot();
        let tapes = (
            self.recorder.take(),
            self.history.take(),
            self.playback.take(),
        );
        self.restore(past);
        let seen = look(self);
        self.restore(&now);
        (self.recorder, self.history, self.playback) = tapes;
        seen
    }

    /// Rewinds the clock to `tick`, to replay or roll back from there; the
    /// caller restores the systems' state. Commands of ticks already
    /// delivered are not delivered again; a replayed tape resumes at `tick`
    /// and a recording forgets the ticks from it on.
    pub fn rewind_to(&mut self, tick: u64) {
        self.epoch += 1;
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
            world: self.world.revision(),
            blob: None,
            physics: self.world.save_physics(),
            systems: systems.into(),
            statics: {
                let mut statics = Vec::new();
                self.world.resident_static_into(&mut statics);
                statics
            },
        }
    }

    /// Takes a snapshot into `into`, reusing what it holds: the store's page
    /// tables, the states' lists when the systems are the same, the engine's
    /// state when its bytes are. A warm ring of snapshots allocates nothing.
    pub fn snapshot_into(&self, into: &mut GameSnapshot) {
        let module = self.vm.module();
        let systems = module.systems();
        // A snapshot's systems are sorted by id.
        let at = |into: &GameSnapshot, id| into.systems.binary_search_by_key(&id, |s| s.id).ok();
        let same_shape = into.systems.len() == systems.len()
            && systems.iter().zip(&self.instances).all(|(system, _)| {
                at(into, system.id)
                    .is_some_and(|i| into.systems[i].states.len() == system.snapshot.len())
            });
        if !same_shape {
            *into = self.snapshot();
            return;
        }
        for (system, instance) in systems.iter().zip(&self.instances) {
            let Some(i) = at(into, system.id) else {
                continue;
            };
            let state = &mut into.systems[i];
            for (slot, s) in state.states.iter_mut().zip(system.snapshot.iter()) {
                *slot = (s.id, s.schema, instance.states()[s.slot as usize].clone());
            }
        }
        into.build = self.build;
        into.tick = self.clock.tick();
        into.rng = self.world.rng();
        into.world.clone_from(&self.world.store());
        into.blob = None;
        self.world.save_physics_into(&mut into.physics);
        self.world.resident_static_into(&mut into.statics);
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
        for (hash, data) in &snapshot.statics {
            self.world.hold_static_hashed(*hash, data.clone());
        }
        let mut restored = self.restore_states(snapshot);
        let store = match &snapshot.blob {
            // A decoded snapshot restores into this build by name.
            Some(blob) => self
                .world
                .store()
                .restore(blob)
                .map(|(s, _)| s)
                .unwrap_or_else(|_| snapshot.world.clone()),
            None => self.world.adopt(&snapshot.world),
        };
        self.epoch += 1;
        let loaded = self
            .world
            .restore(store, snapshot.rng, snapshot.physics.as_ref());
        // A snapshot of this build shares the registry the records are bound
        // to: a rollback binds nothing again.
        let bound = self.world.records_bound() || self.bind_records().is_ok();
        restored.degraded = snapshot.physics.is_none() || loaded.is_err() || !bound;
        self.rewind_to(snapshot.tick);
        restored
    }

    /// Sets every Simulation state `snapshot` holds under the same identity
    /// and schema.
    fn restore_states(&mut self, snapshot: &GameSnapshot) -> Restored {
        self.forget_published_states();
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
        self.present_at(wall_dt, self.clock.time(), self.clock.alpha());
    }

    /// The interpolation between the last two ticks the last frame
    /// presented at: the clock's on an inline game, the one a simulation
    /// thread's frame chose on its presentation side. What a viewport draws
    /// the world at.
    pub fn frame_alpha(&self) -> f32 {
        object::<RenderFrame>(&self.cx.render_frame).alpha.get()
    }

    /// The wall seconds the last frame presented covered: what the
    /// stage's camera eased and its animations played by.
    pub fn frame_dt(&self) -> f32 {
        object::<RenderFrame>(&self.cx.render_frame).dt.get() as f32
    }

    /// [`present`](Self::present) at game time `time` and interpolation
    /// `alpha`, as a presentation side's clock gives them.
    pub(crate) fn present_at(&mut self, wall_dt: f64, time: f64, alpha: f32) {
        let frame = object::<RenderFrame>(&self.cx.render_frame);
        frame.dt.set(if wall_dt.is_finite() && wall_dt > 0.0 {
            wall_dt
        } else {
            0.0
        });
        frame.time.set(time);
        frame.alpha.set(alpha);
        let (dt, alpha) = (frame.dt.get() as f32, frame.alpha.get());
        {
            let mut stage = self.stage.borrow_mut();
            stage.begin_frame(self.world.origin());
            for plugin in &self.plugins {
                plugin.present(&self.world, &mut stage);
            }
        }
        self.deliver_audio_events();
        for i in 0..self.hooks.frame.len() {
            let arg = self.cx.render_frame.clone();
            self.run_hook(self.hooks.frame[i], arg, Phase::Frame);
        }
        self.stage.borrow_mut().end_frame(dt, &self.world, alpha);
        let rebinds = self.stage.borrow_mut().take_rebinds();
        if !rebinds.is_empty() {
            let schema = input_schema(self.vm.module()).into_owned();
            let mut rebind = self.rebind.clone();
            for cue in rebinds {
                match cue {
                    RebindCue::Key(action, key) => rebind.key(&schema.bindings, action, key),
                    RebindCue::Pad(action, button) => rebind.pad(&schema.bindings, action, button),
                    RebindCue::Reset => rebind = Rebind::default(),
                }
            }
            self.set_rebind(rebind);
        }
        let volumes = self.stage.borrow_mut().take_volume_change();
        if let (Some(volumes), Some(persist)) = (volumes, &mut self.persist) {
            persist.store_blob(VOLUME_KEY, volumes_to_text(volumes).into_bytes());
        }
    }

    /// The player's own bindings over the package's.
    pub fn rebind(&self) -> &Rebind {
        &self.rebind
    }

    /// Plays on `rebind` over the package's bindings from now on, keeping it
    /// where the game persists: the device state is held under the new map
    /// without an edge. Ticks record actions, so tapes and sessions are the
    /// same under any.
    pub fn set_rebind(&mut self, rebind: Rebind) {
        if rebind == self.rebind {
            return;
        }
        self.rebind = rebind;
        let schema = input_schema(self.vm.module()).into_owned();
        self.input.remap(&rebound(&schema, &self.rebind));
        if let Some(persist) = &mut self.persist {
            let text = self.rebind.to_text(&schema.actions);
            persist.store_blob(REBIND_KEY, text.into_bytes());
        }
    }

    /// Takes the player's settings the game kept, if it persists: the
    /// bindings and the volumes.
    fn load_settings(&mut self) {
        let volumes = self
            .persist
            .as_mut()
            .and_then(|p| p.load_blob(VOLUME_KEY))
            .and_then(|blob| String::from_utf8(blob).ok())
            .map(|text| volumes_from_text(&text));
        if let Some(volumes) = volumes {
            self.stage.borrow_mut().load_volumes(volumes);
        }
        self.load_rebind();
    }

    /// Takes the bindings the player kept, if the game persists.
    fn load_rebind(&mut self) {
        let Some(blob) = self.persist.as_mut().and_then(|p| p.load_blob(REBIND_KEY)) else {
            return;
        };
        let Ok(text) = core::str::from_utf8(&blob) else {
            return;
        };
        let schema = input_schema(self.vm.module()).into_owned();
        self.rebind = Rebind::from_text(text, &schema.actions);
        self.input.remap(&rebound(&schema, &self.rebind));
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
    /// the order sent and then system order.
    fn deliver_audio_events(&mut self) {
        if self.hooks.listen.is_empty() {
            return;
        }
        while let Some(event) = next_audio_event(self.vm.services_mut()) {
            for i in 0..self.hooks.listen.len() {
                self.run_hook(self.hooks.listen[i], Value::Int(event), Phase::Frame);
            }
        }
    }

    /// Forgets the states a publishing scheduler encoded last: they were
    /// set from outside a transaction.
    fn forget_published_states(&mut self) {
        if let Some(outbox) = &mut self.outbox {
            outbox.forget_states();
        }
        if let Some(sides) = &mut self.sides {
            sides.forget_states();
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
        let pages = self.world.store().page_counts();
        // Timed where `std` has a clock: not on the web, whose `Instant`
        // panics; there the tick takes 0, as the profiler's spans do.
        #[cfg(all(feature = "std", not(target_arch = "wasm32")))]
        let started = std::time::Instant::now();
        let tick = self.clock.tick();
        if let Some(profiler) = &mut self.profiler {
            profiler.begin(tick);
        }
        self.run_tick_inner(inputs);
        if let Some(profiler) = &mut self.profiler {
            profiler.end();
        }
        #[cfg(all(feature = "std", not(target_arch = "wasm32")))]
        {
            self.tick_ns = u64::try_from(started.elapsed().as_nanos()).unwrap_or(u64::MAX);
        }
        self.tick_pages = self.world.store().page_counts().since(pages);
    }

    fn run_tick_inner(&mut self, inputs: Option<&[TickInput]>) {
        if !self.noted.get_mut().is_empty() {
            self.file_edits();
        }
        self.epoch += 1;
        let tick = self.clock.tick();
        if self.playback.is_some() {
            self.apply_tape_patch(tick);
        }
        if let Some(history) = self.history.as_mut().filter(|h| h.due(tick)) {
            let spare = history.take_spare();
            let snapshot = match spare {
                Some(mut s) => {
                    self.snapshot_into(&mut s);
                    s
                }
                None => self.snapshot(),
            };
            if let Some(history) = &mut self.history {
                history.push(snapshot);
                self.world.keep_history_from(history.oldest());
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
        let at = self.mark();
        // Events stay until the slowest reader has run since: a `.vs` system
        // reaching events in any of its hooks may read them there.
        let events = |(d, _): &(viso_behavior::Text, u32)| &**d == crate::world::EVENT_DERIVE;
        let slowest = self
            .vm
            .module()
            .systems()
            .iter()
            .filter(|s| {
                s.access
                    .iter()
                    .any(|a| a.all || a.reads.iter().any(events) || a.writes.iter().any(events))
            })
            .map(|s| s.every.max(1))
            .max();
        let every = slowest.unwrap_or(1).max(self.systems.event_reader_every());
        self.world.event_ticks.set(u64::from(every));
        self.world.begin_tick(tick);
        self.world.stream_tick(tick);
        let at = self.spanned("stream", at);
        self.world.activity_step();
        let at = self.spanned("activity", at);
        self.contacts_dropped = 0;
        mem::swap(&mut self.collisions, &mut self.delivering);
        self.sequences.fill(0);
        self.vm.defer_presentation(true);
        self.systems.hold_awake(true);
        self.fuel = 0;
        self.run_fixed_hooks();
        self.run_systems(FixedUpdate::PHASE);
        let at = self.spanned("fixed_update", at);
        if !self.hooks.pre.is_empty() || self.systems.runs(PrePhysics::PHASE) {
            self.world.enter(PRE_PHASE);
            self.run_phase(Around::Pre);
            self.run_systems(PrePhysics::PHASE);
        }
        let at = self.spanned("pre_physics", at);
        // Children stand where their parents' poses put them.
        self.world.propagate();
        let at = self.spanned("propagate", at);
        self.world
            .step(self.clock.fixed_dt() as f32, &mut self.delivering);
        let at = self.spanned("step", at);
        if self.systems.runs(PhysicsPhase::PHASE) {
            self.world.enter(PHYSICS_PHASE);
            self.run_systems(PhysicsPhase::PHASE);
        }
        self.world.propagate();
        let at = self.spanned("physics", at);
        if !self.hooks.collision.is_empty() || self.systems.runs(Collision::PHASE) {
            self.world.enter(COLLISION_PHASE);
            self.deliver_collisions(tick);
            self.run_systems(Collision::PHASE);
        }
        let at = self.spanned("collision", at);
        if !self.hooks.post.is_empty() || self.systems.runs(PostPhysics::PHASE) {
            self.world.enter(POST_PHASE);
            self.run_phase(Around::Post);
            self.run_systems(PostPhysics::PHASE);
        }
        let at = self.spanned("post_physics", at);
        self.last_fuel = self.fuel;
        if let Some(limit) = self.fuel_warning
            && self.fuel > limit
        {
            // The oldest go first when the host does not take them.
            if self.fuel_warnings.len() >= MAX_FUEL_WARNINGS {
                self.fuel_warnings.remove(0);
            }
            self.fuel_warnings.push((tick, self.fuel));
        }
        self.systems.hold_awake(false);
        self.vm.defer_presentation(false);
        self.world.propagate();
        self.region_moves = self.world.group(self.vm.module().cell_size()).into();
        self.world
            .set_pool_bytes(self.vm.module().budget().pool_bytes);
        let at = self.spanned("regroup", at);
        self.delivering.clear();
        self.deliver_commands(tick);
        self.clock.finish_tick();
        self.write_persisted(false);
        self.spanned("commands", at);
    }

    /// Now, when profiling: where the next span begins.
    fn mark(&self) -> Option<u64> {
        self.profiler.as_ref().map(|p| p.epoch.now())
    }

    /// Records a phase span `name` from `start` to now, when profiling;
    /// returns now, where the next begins.
    fn spanned(&mut self, name: &str, start: Option<u64>) -> Option<u64> {
        let (profiler, start) = (self.profiler.as_mut()?, start?);
        let id = profiler.intern(name);
        let now = profiler.epoch.now();
        profiler.span_at(
            id,
            SpanKind::Phase,
            start,
            now.saturating_sub(start),
            TICK_THREAD,
        );
        Some(now)
    }

    /// Starts recording each tick's spans ([`take_profile`](Self::take_profile)),
    /// or stops and drops what was recorded. Off, a tick records nothing and
    /// reads one flag per span.
    pub fn set_profiling(&mut self, on: bool) {
        match (on, self.profiler.is_some()) {
            (true, false) => self.profiler = Some(Box::new(Profiler::new())),
            (false, true) => self.profiler = None,
            _ => {}
        }
        self.systems
            .set_timing(self.profiler.as_ref().map(|p| p.epoch));
    }

    /// Whether ticks are profiled.
    pub fn profiling(&self) -> bool {
        self.profiler.is_some()
    }

    /// When profiling began, while on: the profile's ticks are timed from it.
    #[cfg(all(feature = "std", not(target_arch = "wasm32")))]
    pub fn profile_origin(&self) -> Option<std::time::Instant> {
        self.profiler.as_ref().map(|p| p.epoch.origin())
    }

    /// The ticks profiled since the last call; empty while not profiling.
    pub fn take_profile(&mut self) -> TickProfile {
        self.profiler
            .as_mut()
            .map_or_else(TickProfile::default, |p| p.take())
    }

    /// [`take_profile`](Self::take_profile) carrying only the names added
    /// since the last take, for a profile handed on tick by tick.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(crate) fn take_profile_new(&mut self) -> TickProfile {
        self.profiler
            .as_mut()
            .map_or_else(TickProfile::default, |p| p.take_new())
    }

    /// `game.system_us`: each system's time in the last tick profiled and
    /// not taken, `.vs` and Rust, in microseconds, in the order they ran.
    pub fn system_us(&self) -> Vec<(String, f64)> {
        let Some(profiler) = &self.profiler else {
            return Vec::new();
        };
        let Some(last) = profiler.last() else {
            return Vec::new();
        };
        let mut out: Vec<(String, f64)> = Vec::new();
        for span in last
            .spans
            .iter()
            .filter(|s| matches!(s.kind, SpanKind::System | SpanKind::Rust))
        {
            let name = profiler.name(span.name);
            let us = span.nanos as f64 / 1e3;
            match out.iter_mut().find(|(n, _)| n == name) {
                Some((_, total)) => *total += us,
                None => out.push((name.into(), us)),
            }
        }
        out
    }

    /// Adds Rust systems to phase `phase` (one of
    /// [`schedule`](crate::schedule)'s phase labels): they run after the
    /// phase's `.vs` systems, in batches by their access sets, and their
    /// commands commit after the `.vs` systems' at the phase's commit point.
    /// A system of `Startup` runs in every start from the next on. The build
    /// hash takes their names, so a tape records the systems it ran with.
    pub fn add_systems<P: PhaseLabel, M>(&mut self, phase: P, systems: impl IntoConfig<M>) {
        self.systems.add_systems(phase, systems);
        self.build = build_with(build_hash(self.vm.module()), &self.systems, &self.world);
    }

    /// Adds `plugin`: its components, resources and events go into the
    /// world now and into every world the game starts again, its systems
    /// into their phases, and its physics engine, if it has one, steps the
    /// world from the next tick on. Like [`add_systems`](Self::add_systems)
    /// after the start, its `Startup` systems run from the next rebuild.
    ///
    /// # Errors
    ///
    /// [`GameError::Physics`] (`E9104`) when the plugin, or its engine, does
    /// not reach the module's determinism tier: nothing is added.
    ///
    /// # Panics
    ///
    /// A plugin named as one added before, or as a built-in.
    pub fn add_plugin(&mut self, plugin: impl Plugin) -> Result<(), GameError> {
        let name = plugin.name();
        assert!(
            !BUILT_IN.iter().any(|b| b.0 == name) && !self.plugins.iter().any(|p| p.name() == name),
            "a second plugin named `{name}`"
        );
        let needs = self.vm.module().determinism();
        plugin_tier(&plugin, needs)?;
        let mut systems = self.systems.fork();
        let mut inits = Vec::new();
        let mut physics = None;
        plugin.build(&mut PluginBuild {
            systems: &mut systems,
            inits: &mut inits,
            physics: &mut physics,
        });
        if let Some(engine) = &physics {
            PhysicsTier::check(&**engine, needs)?;
        }
        self.systems = systems;
        self.world.add_inits(&inits);
        // A build naming its engine steps with that one alone: another
        // plugin's engine is not taken, the rest of the plugin is.
        let wanted = self.vm.module().physics();
        if let Some(engine) = physics.filter(|e| wanted.is_none_or(|w| e.name() == w)) {
            self.world.set_physics(engine);
        }
        self.build = build_with(build_hash(self.vm.module()), &self.systems, &self.world);
        self.plugins.push(Box::new(plugin));
        Ok(())
    }

    /// The game's plugins, the built-ins first; a plugin's physics engine
    /// takes `arcade`'s place.
    pub fn plugins(&self) -> Vec<PluginInfo> {
        let (engine, _) = self.world.physics();
        let replaced = engine != Arcade::default().name();
        let info = |name: &str, determinism, saves| PluginInfo {
            name: name.into(),
            determinism,
            saves,
        };
        BUILT_IN
            .iter()
            .filter(|b| !(replaced && b.0 == "arcade"))
            .map(|&(name, d, s)| info(name, d, s))
            .chain(
                self.plugins
                    .iter()
                    .map(|p| info(p.name(), p.determinism(), p.saves())),
            )
            .collect()
    }

    /// When the game as a whole saves what its plugins keep beside the
    /// world: the least of its plugins' and its engine's.
    pub fn saves(&self) -> Saves {
        let engine = if self.world.save_physics().is_some() {
            Saves::PerTick
        } else {
            Saves::Never
        };
        self.plugins
            .iter()
            .map(|p| p.saves())
            .fold(engine, Saves::min)
    }

    /// The Rust systems.
    pub fn systems(&self) -> &Schedule {
        &self.systems
    }

    /// Runs phase `phase`'s Rust systems over the world after its hooks,
    /// then commits the hooks' commands and theirs; a fault is recorded
    /// with what the system did kept, a panic as a fatal fault.
    fn run_systems(&mut self, phase: u8) {
        let base = self.vm.module().systems().len();
        let tick = self.clock.tick();
        if !self.systems.is_empty() {
            let frame = object::<FixedFrame>(&self.cx.fixed_frame);
            let players = &frame.players[..self.players as usize];
            let time = FixedTime {
                tick,
                dt: self.clock.fixed_dt(),
            };
            // In place once there, so a warm tick allocates nothing.
            self.world.with_store(|store| {
                if store.resource::<FixedTime>() != Some(&time) {
                    match store.resource_mut::<FixedTime>() {
                        Some(t) => *t = time,
                        None => store.insert_resource(time),
                    }
                }
                let same = store.resource::<Players>().is_some_and(|p| {
                    p.0.len() == players.len()
                        && p.0.iter().zip(players).all(|(a, b)| *a == b.read())
                });
                if !same {
                    match store.resource_mut::<Players>() {
                        Some(p) => {
                            p.0.clear();
                            p.0.extend(players.iter().map(|p| p.read()));
                        }
                        None => store
                            .insert_resource(Players(players.iter().map(|p| p.read()).collect())),
                    }
                }
            });
        }
        // The Physics phase's systems come after the step, which writes at
        // the phase's first order.
        let first = base + usize::from(phase == PHYSICS_PHASE);
        let world = &self.world;
        let ran = world.with_store(|store| {
            self.systems
                .run_at(phase, store, tick, first as u16, |store| {
                    world.commit_into(store)
                })
        });
        world.rebind_commands();
        if let Some(profiler) = &mut self.profiler {
            self.systems
                .take_timings(phase, |name, kind, start, nanos, thread| {
                    let id = match name {
                        SpanName::System(name) => profiler.intern(name),
                        SpanName::Batch(phase, at) => profiler.batch(phase, at),
                    };
                    profiler.span_at(id, kind, start, nanos, thread);
                });
        }
        for fault in self.systems.take_faults() {
            let kind = FaultKind::NativeFailure;
            self.faults.push(SystemFault {
                system: base + fault.index,
                tick,
                code: kind.code(),
                fault: Fault {
                    kind,
                    at: None,
                    message: format!("`{}`: {}", fault.system, fault.error),
                },
            });
        }
        if let Err(e) = ran {
            let kind = FaultKind::NativeFailure;
            self.faults.push(SystemFault {
                system: base,
                tick,
                code: kind.code(),
                fault: Fault {
                    kind,
                    at: None,
                    message: e.to_string(),
                },
            });
        }
    }

    /// Names the module's systems to the Rust systems' constraints.
    fn name_vs_systems(&mut self) {
        let module = self.vm.module().clone();
        let names = module
            .systems()
            .iter()
            .map(|s| String::from(&*module.components()[s.component as usize].name))
            .collect();
        self.systems.set_vs_systems(names);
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

    /// The threads the Rust systems may run on; one by default.
    pub fn threads(&self) -> usize {
        self.systems.threads()
    }

    /// Sets the threads the Rust systems may run on, at most
    /// [`MAX_THREADS`]; one runs them in turn, and so does a target without
    /// threads. Either way the result is the same, bit for bit.
    pub fn set_threads(&mut self, threads: usize) {
        let threads = threads.clamp(1, MAX_THREADS);
        if threads != self.systems.threads() {
            self.systems.set_threads(threads);
        }
    }

    /// Runs the `PrePhysics` or `PostPhysics` hooks in system order.
    fn run_phase(&mut self, around: Around) {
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
            self.run_hook(hook, arg, Phase::Tick);
        }
    }

    /// Hands each contact of the tick to every `CollisionListener`, in the
    /// module's [`CollisionDelivery`] order: the first `[simulation]
    /// max_contacts` of them, the rest dropped and counted
    /// (`game.contacts_dropped`), so a tick's hook fuel stays bounded.
    fn deliver_collisions(&mut self, tick: u64) {
        self.deliveries = 0;
        let max = self.vm.module().max_contacts() as usize;
        let listeners = self.hooks.collision.len();
        let events = self.delivering.len().min(max);
        self.contacts_dropped = match listeners {
            0 => 0,
            _ => (self.delivering.len() - events) as u64,
        };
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
                self.run_hook(self.hooks.collision[l], arg, Phase::Collision);
            }
        }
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
        if let Some(outbox) = &mut self.outbox {
            // The presentation side delivers them.
            self.delivered_commands += commands.len() as u64;
            for (key, command) in commands.drain(..) {
                outbox.push_command(key.system, &command);
            }
            self.commands = commands;
            return;
        }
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

    /// Runs one hook on its own fuel, the budget: one that runs out faults
    /// alone (`E9102` in a tick), undone like any fault, and the next hook
    /// runs. A tick's hooks add their fuel to the tick's.
    fn run_hook(&mut self, hook: Hook, arg: Value, phase: Phase) {
        // A system of `@every(n)` runs its tick hooks one tick in `n`.
        if phase == Phase::Tick
            && !self.vm.module().systems()[hook.system].runs_on(self.clock.tick())
        {
            return;
        }
        self.vm.set_budget(self.budget);
        let mark = (phase != Phase::Frame).then(|| {
            let order = match phase {
                Phase::Collision => {
                    self.deliveries = self.deliveries.saturating_add(1).min(0xfffe);
                    self.deliveries
                }
                _ => hook.system.min(0xfffe) as u16,
            };
            self.world.open(hook.system, order)
        });
        {
            let system = &self.vm.module().systems()[hook.system];
            let every = match phase {
                Phase::Tick => system.every.max(1),
                _ => 1,
            };
            self.world.hook_rate.set((every, system.id.lo as u32));
        }
        let at = self.mark().filter(|_| phase != Phase::Frame);
        // The hook's `update`s run their pages on the Rust systems' workers,
        // idle while it runs.
        let workers = self
            .systems
            .pool()
            .map_or(core::ptr::null(), |p| p as *const _);
        self.world.workers.set(workers);
        let result = self
            .vm
            .call(&mut self.instances[hook.system], hook.chunk, &[arg]);
        self.world.workers.set(core::ptr::null());
        if let (Some(start), Some(profiler)) = (at, &mut self.profiler) {
            let module = self.vm.module();
            let name = &*module.layout(module.systems()[hook.system].component).name;
            let id = profiler.intern(name);
            profiler.span(id, SpanKind::System, start, TICK_THREAD);
        }
        if let Some(mark) = mark {
            self.world.close(mark, result.is_ok());
        }
        let cost = self.vm.cost();
        if phase != Phase::Frame {
            self.fuel = self.fuel.saturating_add(cost.instructions);
        }
        if mark.is_some() {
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
            return;
        };
        let exhausted = matches!(
            fault.kind,
            FaultKind::InstructionBudget | FaultKind::NativeCallBudget
        );
        let code = match phase {
            Phase::Tick | Phase::Collision if exhausted => "E9102",
            _ => fault.kind.code(),
        };
        self.faults.push(SystemFault {
            system: hook.system,
            tick: self.clock.tick(),
            code,
            fault,
        });
    }
}

/// The most threads the Rust systems run on.
pub const MAX_THREADS: usize = 32;

/// The tick a phase's Rust systems run in and its step: a resource they read
/// with `Res<FixedTime>`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FixedTime {
    pub tick: u64,
    /// Seconds.
    pub dt: f64,
}

impl Resource for FixedTime {
    const NAME: &'static str = "viso::game::FixedTime";
}

/// The fuel warnings kept for the host to take; past it the oldest go.
const MAX_FUEL_WARNINGS: usize = 64;

/// A game's counters ([`Scheduler::counters`]), named as the dev tools
/// show them.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GameCounters {
    /// `game.tick_ms`: the last tick's wall time; 0 without `std`.
    pub tick_ms: f64,
    /// `game.tick_fuel`: the fuel the last tick's hooks spent.
    pub tick_fuel: u64,
    /// `game.batches`: the Rust systems' batches over all phases.
    pub batches: usize,
    /// `game.late_frames`: frames that showed the latest pose because the
    /// simulation was behind; 0 on the inline executor.
    pub late_frames: u64,
    /// `game.pages_written` / `_hashed` / `_allocated` / `_pooled` over the
    /// last tick.
    pub pages: PageCounts,
    /// `game.rows_uploaded`: the instance rows the last frame drew anew, as
    /// the viewport noted them ([`Scheduler::note_rows_uploaded`]); 0
    /// without one.
    pub rows_uploaded: u64,
    /// `game.upload_bytes` and `game.gpu_bytes`: the bytes of static cell
    /// groups the last frame made and holds, as the viewport noted them
    /// ([`Scheduler::note_scene_bytes`]).
    pub upload_bytes: u64,
    pub gpu_bytes: u64,
    /// `game.contacts_dropped`: the contacts the last tick did not deliver,
    /// over `[simulation] max_contacts`.
    pub contacts_dropped: u64,
    /// `game.region_moves`: the entities the last tick moved to another
    /// region of `[world] cell_size`.
    pub region_moves: u64,
    /// `game.hooks_beside`: the `.vs` hooks the last tick ran in batches on
    /// the workers.
    pub hooks_beside: u64,
    /// `game.entities`: the world's live entities.
    pub entities: usize,
    /// `game.tables`: the world's tables.
    pub tables: usize,
    /// `game.nav_walking`: the agents the nav server walked the last tick;
    /// `game.nav_tiles`, the walkable tiles it holds.
    pub nav_walking: u32,
    pub nav_tiles: usize,
    /// `game.history_bytes`: what the dev history holds beyond the world.
    pub history_bytes: usize,
    /// The cells and what streams them.
    pub cells: CellCounts,
}

/// A world's cells as the counters show them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CellCounts {
    /// `game.cells_resident`: the cells streamed in, or without streaming
    /// the regions holding rows.
    pub resident: usize,
    /// `game.cells_active`: the regions holding rows that are active (every
    /// one without activities).
    pub active: usize,
    /// `game.cells_dormant`: the streamed cells unloaded with changes kept.
    pub dormant: usize,
    /// `game.stream_stalls`: the splices that waited for their decode.
    pub stream_stalls: u64,
    /// `game.stream_bytes`: the image bytes spliced.
    pub stream_bytes: u64,
    /// `game.dormant_bytes`: what the dormant cells hold.
    pub dormant_bytes: usize,
}

/// Each player's input of the tick, by player: a resource the Rust systems
/// read with `Res<Players>`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Players(pub Vec<TickInput>);

impl Resource for Players {
    const NAME: &'static str = "viso::game::Players";
}

/// The build hash `build` with the Rust systems' names in it, and the
/// name of the physics engine `world` steps with unless it is `arcade`: a
/// tape or snapshot of a game stepped by another engine is of another
/// build.
pub(crate) fn build_with(build: u64, systems: &Schedule, world: &GameWorld) -> u64 {
    let names = systems.names();
    let (engine, _) = world.physics();
    let arcade = engine == Arcade::default().name();
    if names.is_empty() && arcade {
        return build;
    }
    let mut bytes: Vec<u8> = build.to_le_bytes().to_vec();
    for name in names {
        bytes.extend_from_slice(name.as_bytes());
        bytes.push(0);
    }
    if !arcade {
        bytes.push(0xff);
        bytes.extend_from_slice(engine.as_bytes());
    }
    viso_ende::content_hash(&bytes)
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
    /// The session's world, physics and kit handles: what a published
    /// command names by type.
    handles: [Value; 3],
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
        world.set_tick_seconds(fixed_dt as f32);
        let kit = Kit::new(world, stage);
        let physics = WorldPhysics::new(world);
        let game_start = Obj::new(GameStart {
            tick: 0.into(),
            world: world.clone(),
            physics: physics.clone(),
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
            physics: physics.clone(),
            kit: kit.clone(),
        });
        Contexts {
            handles: [
                world.clone().into_value(),
                physics.clone().into_value(),
                kit.clone().into_value(),
            ],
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
                physics: physics.clone(),
                kit: kit.clone(),
            }),
            collision_event: handle(CollisionEvent {
                tick: 0.into(),
                first: Default::default(),
                second: Default::default(),
                world: world.clone(),
                physics,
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

/// Where the player's bindings persist.
const REBIND_KEY: &str = "viso::input::rebind";
/// Where the buses' volumes are kept.
const VOLUME_KEY: &str = "viso::audio::volume";

/// The keys a game keeps the player's settings under, beside its
/// `@persist` states: a host that loads keys ahead loads these too.
pub const SETTINGS_KEYS: [&str; 2] = [REBIND_KEY, VOLUME_KEY];

/// The volumes as text, a line a bus set below full: `music 0.5`.
fn volumes_to_text(volumes: [f32; 5]) -> String {
    let mut out = String::new();
    for (i, gain) in volumes.iter().enumerate() {
        if *gain != 1.0 {
            out.push_str(crate::kit::Bus::VARIANTS[i]);
            out.push(' ');
            out.push_str(&format!("{gain}"));
            out.push('\n');
        }
    }
    out
}

/// The volumes `text` keeps, full where it names none or no bus.
fn volumes_from_text(text: &str) -> [f32; 5] {
    let mut volumes = crate::kit::DEFAULT_VOLUMES;
    for line in text.lines() {
        let mut words = line.split_ascii_whitespace();
        let (Some(name), Some(gain)) = (words.next(), words.next()) else {
            continue;
        };
        let bus = crate::kit::Bus::VARIANTS.iter().position(|b| *b == name);
        if let (Some(bus), Ok(gain)) = (bus, gain.parse::<f32>())
            && gain.is_finite()
        {
            volumes[bus] = gain.clamp(0.0, 1.0);
        }
    }
    volumes
}

/// `schema` with `rebind` over its bindings.
fn rebound(schema: &InputSchema, rebind: &Rebind) -> InputSchema {
    if rebind.is_empty() {
        return schema.clone();
    }
    InputSchema {
        bindings: rebind.apply(&schema.bindings),
        ..schema.clone()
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

/// Whether `plugin` reaches `needs`, else `E9104`.
fn plugin_tier(
    plugin: &dyn Plugin,
    needs: viso_behavior::native::Determinism,
) -> Result<(), PhysicsTier> {
    let has = plugin.determinism();
    if has >= needs {
        return Ok(());
    }
    Err(PhysicsTier {
        engine: plugin.name().into(),
        has,
        needs,
    })
}
