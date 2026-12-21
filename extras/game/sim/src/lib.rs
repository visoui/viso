//! The Game Profile runtime: the `viso::game` native schema, the fixed-step
//! [`Clock`] and the [`Scheduler`] that drives a module's systems.
//!
//! A `system` is a component without a view that implements scheduler traits.
//! The compiler binds each trait hook to the system action of its name and
//! records the binding by hook identity ([`NativeId`]) in
//! [`Module::systems`](viso_behavior::Module::systems); this scheduler maps the hook
//! identities of `viso::game` to its phases. Nothing in the compiler knows a
//! hook by name.
//!
//! Before its first tick the scheduler runs every `Startup` hook once, in
//! system order, as one transaction: a fault in any of them leaves no
//! scheduler, so no tick runs on a half-started game.
//!
//! One frame runs every fixed tick the clock owes, then every `FrameUpdate`.
//! One tick runs, each phase in system order and committing its world
//! commands before the next: every `FixedUpdate`, every `PrePhysics`, the
//! physics step, the delivery of the contacts that began to every
//! `CollisionListener` (event by event, or listener by listener as the
//! module's `collision_delivery` says), and every `PostPhysics`. Ticks share
//! one instruction and native call budget each; frames share another.
//!
//! The physics step is a [`Physics`] engine's: the built-in [`Arcade`]
//! unless the host installs another ([`Scheduler::with_physics`]), which must
//! reach the module's determinism tier (`E9104`). An engine that cannot save
//! its state makes every snapshot degraded.
//!
//! Each tick reads a frozen [`InputSnapshot`] through `frame.input`: the
//! actions of the package's `InputMap` (or the default [`InputAction`](viso_behavior::input::InputAction) set)
//! and the move vector, edges delivered once (see [`input`]).
//!
//! The fixed step is the module's compile-time tick rate. [`Cooldown`] and
//! [`TickTimer`] count its whole ticks. A [`GameSnapshot`] captures the
//! Simulation state of every system, and restoring it resumes tick for tick
//! as if never interrupted. `RenderFrame.alpha()` is how far the frame is
//! into the next tick, for interpolation.
//!
//! The systems share one [`GameWorld`]: hooks read its committed state and
//! write commands the scheduler commits in system order, steps it between a
//! tick's `FixedUpdate`s and its `CollisionListener`s, and its seeded random
//! source is the only randomness a Simulation hook has. A snapshot holds it
//! too. A logic-only [`Scheduler::reload`] keeps it running under a new
//! build; [`Scheduler::rebuild_world`] starts the game over and
//! [`Scheduler::rebuild`] starts a new build over in a shadow game, either
//! keeping the running characters by stable key.
//!
//! The world is one entity space in a paged, versioned store
//! ([`storage`]): the bodies' physics state is components like any other.
//! Rust systems ([`schedule`]) run in a tick phase after the phase's `.vs`
//! hooks ([`Scheduler::add_systems`]), their argument types their access
//! sets; they keep their state in components and resources, so snapshots,
//! restores, rebuilds and reloads carry it as they carry the world, and the
//! build hash names them.
//!
//! A dev host keeps the recent past ([`Scheduler::keep_history`]): a ring of
//! snapshots and the input each tick read, so after a logic reload
//! [`Scheduler::replay_from`] runs the last seconds again on the new code.
//!
//! A `@persist` state loads from the host's [`Persist`](viso_behavior::persist::Persist) store before the
//! start and is written back at tick boundaries, converted across a change
//! of its type; [`Scheduler::suspend`] makes the writes durable.
//!
//! [`quick`] is the low-ceremony surface: one `QuickGame` system whose
//! `start` and `fixed` the scheduler runs as a `Startup` and a `FixedUpdate`.
//!
//! An `AudioProcess` hook fills an [`AudioBlock`] on the audio thread, held
//! by the compiler to realtime rules; an [`AudioHost`] runs it there, not the
//! scheduler. The audio systems trade typed messages with the rest through
//! bounded lock-free queues: [`Scheduler::attach_audio`] lets `send_audio`
//! reach the `AudioCommands` hooks and delivers the audio thread's events to
//! the `AudioListener` hooks each frame.
//!
//! A view reads the game its root runs through the `@query` functions of its
//! systems and pauses it through a [`GameControl`].

extern crate alloc;

mod audio;
mod clock;
mod control;
pub mod delta;
pub mod editor;
mod entity;
pub mod field;
mod grid;
#[cfg(all(
    feature = "std",
    any(not(target_arch = "wasm32"), target_feature = "atomics")
))]
mod hint;
mod history;
pub mod input;
pub mod kit;
pub mod level;
mod net;
mod physics;
mod plugin;
#[cfg(all(feature = "std", not(target_arch = "wasm32")))]
mod pool;
#[cfg(not(all(feature = "std", not(target_arch = "wasm32"))))]
#[path = "pool_inline.rs"]
mod pool;
pub mod procgen;
pub mod profile;
pub mod quick;
#[cfg(feature = "dsl")]
pub mod reload;
#[cfg(feature = "dsl")]
pub mod scenario;
pub mod scene;
#[cfg(feature = "scene-edit")]
pub mod scene_edit;
pub mod schedule;
mod scheduler;
mod server;
#[cfg(all(
    feature = "std",
    any(not(target_arch = "wasm32"), target_feature = "atomics")
))]
mod sim_thread;
#[cfg(all(
    feature = "std",
    target_arch = "wasm32",
    not(target_feature = "atomics")
))]
#[path = "sim_thread_none.rs"]
mod sim_thread;
mod snapshot;
pub mod soft;
pub mod storage;
mod tape;
pub mod tilemap;
mod timer;
pub mod voxel;
mod world;

use alloc::boxed::Box;
use alloc::format;
use core::cell::Cell;

use kit::Kit;

use viso_behavior::native::{
    HookDomain, NativeDerive, NativeError, NativeFunction, NativeHook, NativeId, NativeLibrary,
    NativeObject, NativeTrait, NativeType, NativeWidget, Obj, Param, SchemaTy, Vec3,
    WidgetProperty,
};

pub use audio::{
    AUDIO_COMMAND, AUDIO_COMMAND_DERIVE, AUDIO_EVENT, AUDIO_EVENT_DERIVE, AUDIO_PROCESS,
    AudioBlock, AudioCommandValue, AudioEventValue, AudioMessage, MESSAGE_TOKENS, MessageSlot,
    RealtimeReceiver, RealtimeSender, has_audio_systems, realtime_queue,
};
#[cfg(feature = "std")]
pub use audio::{
    AudioFault, AudioHost, AudioInput, AudioLink, AudioProgram, AudioStatus, AudioSwap,
    COMMAND_CAPACITY, EVENT_CAPACITY, audio_input,
};
pub use clock::{Clock, TickOverrun};
pub use control::SESSION;
pub use control::{GameControl, PAUSE_PATH, RESUME_PATH};
pub use history::{DEFAULT_HISTORY_BYTES, DEFAULT_HISTORY_SECONDS, ReplayError, Replayed};
pub use input::{InputSnapshot, MoveAxes, TickInput};
pub use level::{
    BakeCache, BakeError, Baked, Level, LevelCell, NoCache, ScatterBatch, ScatterItem, StaticBox,
    StaticCell,
};
pub use net::{Desync, PacketError, RollbackSession, SessionConfig, SessionError, SessionStats};
pub use physics::{
    Arcade, EngineBlob, HeldPhysics, Physics, PhysicsError, PhysicsHit, PhysicsQuery, PhysicsStep,
    PhysicsSync, PhysicsTier, PhysicsWrite, QueryShape,
};
pub use plugin::{BUILT_IN, Plugin, PluginBuild, PluginInfo, Saves};
pub use profile::{SpanKind, TICK_THREAD, TickProfile, TickSample, TickSpan};
pub use scene::{MAX_SCATTER, Scatter, Scene, SceneKey};
pub use scheduler::{
    CellCounts, CommandKey, Committed, DEFAULT_SEED, EngineMissing, FixedTime, GameCounters,
    GameError, Linker, MAX_THREADS, Players, PreparedSwap, Published, Publishing, Rebuild,
    SETTINGS_KEYS, Scheduler, SystemFault,
};
pub use server::{
    ClientConfig, ClientSession, ClientStats, Interest, Replicate, ServerConfig, ServerSession,
    ServerStats,
};
#[cfg(feature = "std")]
pub use sim_thread::{LATE_ALPHA, MAX_IN_FLIGHT, MakeVm, SimThread, Spawner};
pub use snapshot::{GameSnapshot, Restored};
pub use tape::{InputTape, TapeChange, TapeError, TapeEvent, TapePatch};
pub use timer::{Cooldown, TickTimer};
pub use viso_behavior::CollisionDelivery;
pub use world::motion::keep_in_place;
pub use world::{
    ActivityConfig, Appearance, AssetModel, Body, BodyKind, Bone, Bundle, COMPONENT_DERIVE, Carve,
    Carved, Character, Collider, CollisionShape, EVENT_DERIVE, EntityId, Extracted, Facing,
    GAME_TAG_DERIVE, GRAVITY, GameTag, GameWorld, GlobalTransform, Joint, JointKind, Keyed,
    LevelReload, NOBODY, Parent, Ragdoll, Removed, RenderSlot, RenderSlots, ResidentCell,
    ResidentStatic, STEP_UP, Shape, ShapeKind, StaticCellKey, StaticCells, StreamCell, StreamCells,
    StreamConfig, StreamError, StreamStats, Streamed, Tag, Tags, Transform, Tube, Vehicle,
    Velocity, VoxelEdit, VoxelTerrain, WorldPhysics,
};
pub use world::{
    NavAgent, NavAgentShape, NavLink, NavLinkKind, NavState, NavStats, Paths, Play, Playing,
};

/// The identity of the `FixedUpdate.fixed_update` hook.
pub const FIXED_UPDATE: NativeId = NativeId::of("viso::game::FixedUpdate::fixed_update");
/// The identity of the `FrameUpdate.frame_update` hook.
pub const FRAME_UPDATE: NativeId = NativeId::of("viso::game::FrameUpdate::frame_update");
/// The identity of the `PrePhysics.pre_physics` hook.
pub const PRE_PHYSICS: NativeId = NativeId::of("viso::game::PrePhysics::pre_physics");
/// The identity of the `PostPhysics.post_physics` hook.
pub const POST_PHYSICS: NativeId = NativeId::of("viso::game::PostPhysics::post_physics");
/// The identity of the `CollisionListener.collision` hook.
pub const COLLISION: NativeId = NativeId::of("viso::game::CollisionListener::collision");
/// The identity of the `Startup.startup` hook.
pub const STARTUP: NativeId = NativeId::of("viso::game::Startup::startup");

/// The start of a game a `Startup` hook runs in, behind a
/// `viso::game::GameStart` handle.
#[derive(Debug)]
pub struct GameStart {
    tick: Cell<u64>,
    world: Obj<GameWorld>,
    physics: Obj<WorldPhysics>,
    kit: Obj<Kit>,
}

impl NativeObject for GameStart {
    const PATH: &'static str = "viso::game::GameStart";
}

/// The fixed tick a `FixedUpdate` runs in, behind a `viso::game::FixedFrame`
/// handle.
#[derive(Debug)]
pub struct FixedFrame {
    tick: Cell<u64>,
    dt: f64,
    /// Player 0's input, `players[0]`.
    input: Obj<InputSnapshot>,
    /// Every player's input, [`MAX_PLAYERS`] of them, the first `count` in
    /// play.
    players: Box<[Obj<InputSnapshot>]>,
    count: Cell<u32>,
    world: Obj<GameWorld>,
    physics: Obj<WorldPhysics>,
    kit: Obj<Kit>,
}

impl FixedFrame {
    /// Sets its tick and every player's input to `other`'s.
    pub(crate) fn copy_from(&self, other: &FixedFrame) {
        self.tick.set(other.tick.get());
        self.count.set(other.count.get());
        let count = other.count.get() as usize;
        for (to, from) in self.players.iter().zip(other.players.iter()).take(count) {
            to.copy_from(from);
        }
    }
}

impl NativeObject for FixedFrame {
    const PATH: &'static str = "viso::game::FixedFrame";
}

/// The frame a `FrameUpdate` runs in, behind a `viso::game::RenderFrame`
/// handle. Its world is read-only.
#[derive(Debug)]
pub struct RenderFrame {
    dt: Cell<f64>,
    time: Cell<f64>,
    alpha: Cell<f32>,
    world: Obj<GameWorld>,
    physics: Obj<WorldPhysics>,
    kit: Obj<Kit>,
}

impl NativeObject for RenderFrame {
    const PATH: &'static str = "viso::game::RenderFrame";
}

/// A contact that began between two entities, behind a
/// `viso::game::CollisionEvent` handle: `first` was allocated before
/// `second`.
#[derive(Debug)]
pub struct CollisionEvent {
    tick: Cell<u64>,
    first: Cell<EntityId>,
    second: Cell<EntityId>,
    world: Obj<GameWorld>,
    physics: Obj<WorldPhysics>,
    kit: Obj<Kit>,
}

impl NativeObject for CollisionEvent {
    const PATH: &'static str = "viso::game::CollisionEvent";
}

/// A tick as an `I64`; ticks past `I64::MAX` saturate.
fn signed(tick: u64) -> i64 {
    i64::try_from(tick).unwrap_or(i64::MAX)
}

/// The most players a game takes.
pub const MAX_PLAYERS: u32 = 64;

/// Player `player`'s input of the tick.
fn input_of(frame: &FixedFrame, player: i64) -> Result<Obj<InputSnapshot>, NativeError> {
    let count = frame.count.get();
    match u32::try_from(player).ok().filter(|&p| p < count) {
        Some(p) => Ok(frame.players[p as usize].clone()),
        None => Err(NativeError::new(format!(
            "player {player} is not in the game: its players are 0 to {}",
            count - 1
        ))),
    }
}

static FIXED_FRAME_METHODS: [NativeFunction; 9] = [
    viso_behavior::native!(fn "tick" |_cx, this: Obj<FixedFrame>| -> i64 { Ok(signed(this.tick.get())) })
        .pure()
        .realtime_safe(),
    viso_behavior::native!(fn "dt" |_cx, this: Obj<FixedFrame>| -> f64 { Ok(this.dt) })
        .pure()
        .realtime_safe(),
    viso_behavior::native!(fn "time" |_cx, this: Obj<FixedFrame>| -> f64 {
        Ok(this.tick.get() as f64 * this.dt)
    })
    .pure()
    .realtime_safe(),
    viso_behavior::native!(fn "input" |_cx, this: Obj<FixedFrame>| -> Obj<InputSnapshot> {
        Ok(this.input.clone())
    })
    .pure()
    .realtime_safe()
    .property(),
    viso_behavior::native!(fn "players" |_cx, this: Obj<FixedFrame>| -> i64 {
        Ok(i64::from(this.count.get()))
    })
    .pure()
    .realtime_safe(),
    viso_behavior::native!(fn "input_of" |_cx, this: Obj<FixedFrame>, player: i64| -> Obj<InputSnapshot> {
        input_of(&this, player)
    })
    .pure()
    .realtime_safe(),
    viso_behavior::native!(fn "world" |_cx, this: Obj<FixedFrame>| -> Obj<GameWorld> {
        Ok(this.world.clone())
    })
    .pure()
    .realtime_safe()
    .property(),
    viso_behavior::native!(fn "physics" |_cx, this: Obj<FixedFrame>| -> Obj<WorldPhysics> {
        Ok(this.physics.clone())
    })
    .pure()
    .realtime_safe()
    .property()
    .reaches_all(),
    viso_behavior::native!(fn "kit" |_cx, this: Obj<FixedFrame>| -> Obj<Kit> { Ok(this.kit.clone()) })
        .pure()
        .realtime_safe()
        .property()
        .reaches_all(),
];

static GAME_START_METHODS: [NativeFunction; 6] = [
    viso_behavior::native!(fn "tick" |_cx, this: Obj<GameStart>| -> i64 { Ok(signed(this.tick.get())) })
        .pure()
        .realtime_safe(),
    viso_behavior::native!(fn "world" |_cx, this: Obj<GameStart>| -> Obj<GameWorld> {
        Ok(this.world.clone())
    })
    .pure()
    .realtime_safe()
    .property(),
    viso_behavior::native!(fn "physics" |_cx, this: Obj<GameStart>| -> Obj<WorldPhysics> {
        Ok(this.physics.clone())
    })
    .pure()
    .realtime_safe()
    .property(),
    viso_behavior::native!(fn "kit" |_cx, this: Obj<GameStart>| -> Obj<Kit> { Ok(this.kit.clone()) })
        .pure()
        .realtime_safe()
        .property(),
    viso_behavior::native!(action "spawn" |_cx, this: Obj<GameStart>, bundle: Bundle| -> EntityId {
        this.world.spawn(bundle)
    })
    .reproducible(viso_behavior::native::Determinism::CrossPlatform)
    .reaches_all(),
    viso_behavior::native!(action "spawn_scene" |_cx, this: Obj<GameStart>, scene: Obj<Scene>| -> i64 {
        let (mut statics, mut scatter, mut terrain, mut sculpts, mut tiles) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let items = scene.items();
        for item in items.iter() {
            match item {
                scene::SceneItem::Entity(bundle) => drop(this.world.spawn(bundle.clone())?),
                scene::SceneItem::Static(bundle) => statics.push(bundle),
                scene::SceneItem::Scatter(s) => scatter.push(s),
                scene::SceneItem::Terrain(t) => terrain.push(t),
                scene::SceneItem::Sculpt(s) => sculpts.push(*s),
                scene::SceneItem::Tiles(t) => tiles.push(t),
            }
        }
        // The kit's terrain is one generator of height tiles; the static
        // world takes the tiles.
        let size = this.world.static_cell_size();
        let mut heights = Vec::new();
        for t in terrain {
            heights.extend(t.tiles_with(size, &sculpts)?);
        }
        this.world.place_statics(statics, scatter, heights, tiles)?;
        Ok(items.len() as i64)
    })
    .reproducible(viso_behavior::native::Determinism::CrossPlatform)
    .reaches_all(),
];

static RENDER_FRAME_METHODS: [NativeFunction; 7] = [
    viso_behavior::native!(fn "dt" |_cx, this: Obj<RenderFrame>| -> f64 { Ok(this.dt.get()) })
        .pure()
        .realtime_safe(),
    viso_behavior::native!(fn "time" |_cx, this: Obj<RenderFrame>| -> f64 { Ok(this.time.get()) })
        .pure()
        .realtime_safe(),
    viso_behavior::native!(fn "alpha" |_cx, this: Obj<RenderFrame>| -> f32 { Ok(this.alpha.get()) })
        .pure()
        .realtime_safe(),
    viso_behavior::native!(fn "world" |_cx, this: Obj<RenderFrame>| -> Obj<GameWorld> {
        Ok(this.world.clone())
    })
    .pure()
    .realtime_safe()
    .property(),
    viso_behavior::native!(fn "physics" |_cx, this: Obj<RenderFrame>| -> Obj<WorldPhysics> {
        Ok(this.physics.clone())
    })
    .pure()
    .realtime_safe()
    .property(),
    viso_behavior::native!(fn "kit" |_cx, this: Obj<RenderFrame>| -> Obj<Kit> { Ok(this.kit.clone()) })
        .pure()
        .realtime_safe()
        .property(),
    viso_behavior::native!(fn "position" |_cx, this: Obj<RenderFrame>, id: EntityId| -> Vec3 {
        this.world
            .interpolated(id, this.alpha.get())
            .ok_or_else(|| NativeError::new(format!("entity {id} is not alive")))
    })
    .reproducible(viso_behavior::native::Determinism::CrossPlatform),
];

static COLLISION_EVENT_METHODS: [NativeFunction; 7] = [
    viso_behavior::native!(fn "tick" |_cx, this: Obj<CollisionEvent>| -> i64 {
        Ok(signed(this.tick.get()))
    })
    .pure()
    .realtime_safe(),
    viso_behavior::native!(fn "first" |_cx, this: Obj<CollisionEvent>| -> EntityId {
        Ok(this.first.get())
    })
    .pure()
    .realtime_safe()
    .property(),
    viso_behavior::native!(fn "second" |_cx, this: Obj<CollisionEvent>| -> EntityId {
        Ok(this.second.get())
    })
    .pure()
    .realtime_safe()
    .property(),
    viso_behavior::native!(fn "other_of" |_cx, this: Obj<CollisionEvent>, id: EntityId| -> Option<EntityId> {
        let (first, second) = (this.first.get(), this.second.get());
        Ok(if id == first {
            Some(second)
        } else if id == second {
            Some(first)
        } else {
            None
        })
    })
    .pure()
    .realtime_safe(),
    viso_behavior::native!(fn "world" |_cx, this: Obj<CollisionEvent>| -> Obj<GameWorld> {
        Ok(this.world.clone())
    })
    .pure()
    .realtime_safe()
    .property(),
    viso_behavior::native!(fn "physics" |_cx, this: Obj<CollisionEvent>| -> Obj<WorldPhysics> {
        Ok(this.physics.clone())
    })
    .pure()
    .realtime_safe()
    .property(),
    viso_behavior::native!(fn "kit" |_cx, this: Obj<CollisionEvent>| -> Obj<Kit> { Ok(this.kit.clone()) })
        .pure()
        .realtime_safe()
        .property(),
];

/// A `GameViewport`'s own properties: the rig its camera follows, or the
/// stage's camera when `None`. It shows the World of the game its view's
/// root runs, and a press on it focuses it, so the keys reach the game.
static VIEWPORT_PROPERTIES: [WidgetProperty; 3] = [
    WidgetProperty::new("camera", "Option<viso::game::kit::CameraRig>"),
    WidgetProperty::new("light_pass", "Shader"),
    WidgetProperty::new("display_pass", "Shader"),
];

/// The package's native libraries: the scheduler traits and the world, the
/// session a view reads, the quick profile and the kit.
pub static NATIVES: &[&NativeLibrary] = &[
    &GAME,
    &world::PHYSICS,
    &SESSION,
    &quick::QUICK,
    &kit::KIT,
    &scene::SCENE,
];

/// The standard libraries with the game's, one registry shared by every
/// caller: what a tool links a game module against.
#[cfg(feature = "std")]
pub fn natives() -> std::sync::Arc<viso_behavior::native::Natives> {
    viso_behavior::native::Natives::shared(NATIVES)
        .expect("the game's libraries register beside the standard ones")
}

/// [`natives`] with the native libraries of `plugins`: what a game using
/// them compiles and links against.
///
/// # Errors
///
/// Two libraries declaring the same path or name.
#[cfg(feature = "std")]
pub fn natives_with(
    plugins: &[&dyn Plugin],
) -> Result<std::sync::Arc<viso_behavior::native::Natives>, viso_behavior::native::SchemaConflict> {
    let mut libraries: Vec<&'static NativeLibrary> = NATIVES.to_vec();
    for plugin in plugins {
        libraries.extend_from_slice(plugin.natives());
    }
    viso_behavior::native::Natives::shared(&libraries)
}

/// The scheduler traits, the frame handles their hooks receive, the world and
/// the typed input surface. The frame, world and input handles are borrowed:
/// a hook reads them during its call and cannot keep them.
pub static GAME: NativeLibrary = NativeLibrary {
    path: "viso::game",
    version: 1,
    functions: &audio::AUDIO_FUNCTIONS,
    types: &[
        NativeType::new("GameStart", &GAME_START_METHODS).borrowed(),
        NativeType::new("FixedFrame", &FIXED_FRAME_METHODS).borrowed(),
        NativeType::new("RenderFrame", &RENDER_FRAME_METHODS).borrowed(),
        NativeType::new("CollisionEvent", &COLLISION_EVENT_METHODS).borrowed(),
        NativeType::new("AudioBlock", &audio::AUDIO_BLOCK_METHODS).borrowed(),
        NativeType::new("GameWorld", &world::GAME_WORLD_METHODS).borrowed(),
        NativeType::new("Query", &world::QUERY_METHODS)
            .generic(&["T"])
            .borrowed()
            .iterated_by("rows")
            .looped_by("update", "viso::game::GameWorld::set")
            .cursored_by("cursor"),
        NativeType::new("QueryCursor", &world::CURSOR_METHODS)
            .generic(&["T"])
            .borrowed(),
        NativeType::value("EntityId", &[]),
        NativeType::value("Bundle", &world::BUNDLE_METHODS),
        NativeType::enumeration("GameTag", GameTag::VARIANTS),
        NativeType::new("InputSnapshot", &input::INPUT_SNAPSHOT_METHODS).borrowed(),
        NativeType::new("MoveAxes", &input::MOVE_AXES_METHODS).borrowed(),
        NativeType::value("Cooldown", &timer::COOLDOWN_METHODS),
        NativeType::value("TickTimer", &timer::TICK_TIMER_METHODS),
    ],
    traits: &[
        NativeTrait {
            name: "Startup",
            hooks: &[NativeHook {
                name: "startup",
                params: &[Param {
                    name: "cx",
                    ty: SchemaTy::Handle(GameStart::PATH),
                }],
                domain: HookDomain::Simulation,
                starts: true,
            }],
        },
        NativeTrait {
            name: "FixedUpdate",
            hooks: &[NativeHook {
                name: "fixed_update",
                params: &[Param {
                    name: "frame",
                    ty: SchemaTy::Handle(FixedFrame::PATH),
                }],
                domain: HookDomain::Simulation,
                starts: false,
            }],
        },
        NativeTrait {
            name: "PrePhysics",
            hooks: &[NativeHook {
                name: "pre_physics",
                params: &[Param {
                    name: "frame",
                    ty: SchemaTy::Handle(FixedFrame::PATH),
                }],
                domain: HookDomain::Simulation,
                starts: false,
            }],
        },
        NativeTrait {
            name: "PostPhysics",
            hooks: &[NativeHook {
                name: "post_physics",
                params: &[Param {
                    name: "frame",
                    ty: SchemaTy::Handle(FixedFrame::PATH),
                }],
                domain: HookDomain::Simulation,
                starts: false,
            }],
        },
        NativeTrait {
            name: "FrameUpdate",
            hooks: &[NativeHook {
                name: "frame_update",
                params: &[Param {
                    name: "frame",
                    ty: SchemaTy::Handle(RenderFrame::PATH),
                }],
                domain: HookDomain::Presentation,
                starts: false,
            }],
        },
        NativeTrait {
            name: "CollisionListener",
            hooks: &[NativeHook {
                name: "collision",
                params: &[Param {
                    name: "event",
                    ty: SchemaTy::Handle(CollisionEvent::PATH),
                }],
                domain: HookDomain::Simulation,
                starts: false,
            }],
        },
        NativeTrait {
            name: "AudioProcess",
            hooks: &[NativeHook {
                name: "audio_process",
                params: &[Param {
                    name: "block",
                    ty: SchemaTy::Handle(AudioBlock::PATH),
                }],
                domain: HookDomain::Realtime,
                starts: false,
            }],
        },
        NativeTrait {
            name: "AudioCommands",
            hooks: &[NativeHook {
                name: "audio_command",
                params: &[Param {
                    name: "command",
                    ty: SchemaTy::Derived(audio::AUDIO_COMMAND_DERIVE),
                }],
                domain: HookDomain::Realtime,
                starts: false,
            }],
        },
        NativeTrait {
            name: "AudioListener",
            hooks: &[NativeHook {
                name: "audio_event",
                params: &[Param {
                    name: "event",
                    ty: SchemaTy::Derived(audio::AUDIO_EVENT_DERIVE),
                }],
                domain: HookDomain::Presentation,
                starts: false,
            }],
        },
    ],
    derives: &[
        NativeDerive::record(world::COMPONENT_DERIVE, world::FIELD_TYPES),
        NativeDerive::record(world::EVENT_DERIVE, world::FIELD_TYPES),
        NativeDerive::unit(world::GAME_TAG_DERIVE)
            .single()
            .max_variants(Tag::MAX as u16)
            .fallback(GameTag::PATH),
        NativeDerive::unit(audio::AUDIO_COMMAND_DERIVE)
            .plain(audio::MESSAGE_TOKENS as u8)
            .single(),
        NativeDerive::unit(audio::AUDIO_EVENT_DERIVE).single(),
    ],
    widgets: &[NativeWidget::rust("GameViewport")
        .properties(&[&VIEWPORT_PROPERTIES])
        .fills()
        .interactive()],
    session: None,
};

#[cfg(test)]
mod tests;
