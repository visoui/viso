//! Plugins: what a game runtime is made of. A plugin registers components,
//! resources and events into every world the game starts, systems into the
//! phases (ordered against the game's own and other plugins'), the native
//! libraries `.vs` calls it through, and the physics engine when it is one.
//! It declares how reproducible it is and whether it saves what it cannot
//! derive from the world every tick, at confirmed ticks only, or not at all.
//!
//! The built-ins are plugins over the same contract ([`BUILT_IN`]): `arcade`
//! physics, the kit's behaviors, the quick profile and the presentation
//! stage. A host adds others with [`Scheduler::add_plugin`](crate::Scheduler::add_plugin).

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec::Vec;

use viso_behavior::native::{Determinism, NativeLibrary};

use crate::kit::Stage;
use crate::physics::Physics;
use crate::schedule::{IntoConfig, PhaseLabel, Schedule};
use crate::storage::{Component, Resource, Store};
use crate::world::GameWorld;

/// When a plugin saves the state it keeps beside the world.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Saves {
    /// It cannot: a snapshot of a game with it is degraded.
    Never,
    /// Only at confirmed ticks: enough for a server's history, not for a
    /// rollback session, which restores any tick of its window (`E9113`).
    Confirmed,
    /// Every tick: what rollback needs. A plugin keeping all its state in
    /// the world saves every tick for free.
    PerTick,
}

impl Saves {
    /// Its name in diagnostics and dev tools.
    pub fn name(self) -> &'static str {
        match self {
            Saves::Never => "never",
            Saves::Confirmed => "confirmed",
            Saves::PerTick => "per_tick",
        }
    }
}

/// A part of the game runtime.
pub trait Plugin: 'static {
    /// Its name, unique among a game's plugins.
    fn name(&self) -> &str;

    /// How far it reproduces; below the module's `[simulation]
    /// determinism` the game refuses it (`E9104`).
    fn determinism(&self) -> Determinism {
        Determinism::CrossPlatform
    }

    /// When it saves what it keeps beside the world.
    fn saves(&self) -> Saves {
        Saves::PerTick
    }

    /// The native libraries `.vs` reaches it through: the host compiles and
    /// links the game against [`natives_with`](crate::natives_with) of its
    /// plugins.
    fn natives(&self) -> &'static [&'static NativeLibrary] {
        &[]
    }

    /// Registers what it adds to the game.
    fn build(&self, game: &mut PluginBuild<'_>);

    /// A new plugin of the same kind and settings, keeping nothing: the one
    /// a rebuilt game's shadow runs with.
    fn fork(&self) -> Box<dyn Plugin>;

    /// Writes the stage's inputs from `world` as the frame shows it, before
    /// the game's `FrameUpdate` hooks, which may write over them: the air,
    /// what falls through it, the wind. Nothing by default.
    fn present(&self, world: &GameWorld, stage: &mut Stage) {
        let _ = (world, stage);
    }
}

/// A boxed plugin is the plugin it holds: what a host keeps a list of.
impl Plugin for Box<dyn Plugin> {
    fn name(&self) -> &str {
        (**self).name()
    }

    fn determinism(&self) -> Determinism {
        (**self).determinism()
    }

    fn saves(&self) -> Saves {
        (**self).saves()
    }

    fn natives(&self) -> &'static [&'static NativeLibrary] {
        (**self).natives()
    }

    fn build(&self, game: &mut PluginBuild<'_>) {
        (**self).build(game);
    }

    fn fork(&self) -> Box<dyn Plugin> {
        (**self).fork()
    }

    fn present(&self, world: &GameWorld, stage: &mut Stage) {
        (**self).present(world, stage);
    }
}

/// What a world-starting step adds to each fresh store.
pub(crate) type WorldInit = Rc<dyn Fn(&mut Store)>;

/// What [`Plugin::build`] registers into: kept by the scheduler, the
/// components, resources and events applied to every world it starts.
pub struct PluginBuild<'a> {
    pub(crate) systems: &'a mut Schedule,
    pub(crate) inits: &'a mut Vec<WorldInit>,
    pub(crate) physics: &'a mut Option<Box<dyn Physics>>,
}

impl PluginBuild<'_> {
    /// Registers component `T` in every world.
    pub fn component<T: Component>(&mut self) -> &mut Self {
        self.inits.push(Rc::new(|store: &mut Store| {
            let _ = store.register::<T>();
        }));
        self
    }

    /// Registers event `E` in every world.
    pub fn event<E: Component>(&mut self) -> &mut Self {
        self.inits.push(Rc::new(|store: &mut Store| {
            let _ = store.register_event::<E>();
        }));
        self
    }

    /// Puts `value` in every world as it starts; a world holding the
    /// resource already, restored or carried, keeps its own.
    pub fn resource<R: Resource + Clone>(&mut self, value: R) -> &mut Self {
        self.inits.push(Rc::new(move |store: &mut Store| {
            if store.resource::<R>().is_none() {
                store.insert_resource(value.clone());
            }
        }));
        self
    }

    /// Adds `systems` to `phase`, as [`Scheduler::add_systems`](crate::Scheduler::add_systems).
    pub fn add_systems<P: PhaseLabel, M>(
        &mut self,
        phase: P,
        systems: impl IntoConfig<M>,
    ) -> &mut Self {
        self.systems.add_systems(phase, systems);
        self
    }

    /// Steps the world with `engine` in place of the built-in `arcade`.
    pub fn physics(&mut self, engine: Box<dyn Physics>) -> &mut Self {
        *self.physics = Some(engine);
        self
    }
}

/// What a game knows of one of its plugins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginInfo {
    pub name: alloc::string::String,
    pub determinism: Determinism,
    pub saves: Saves,
}

/// The built-in plugins, always installed, their components registered
/// first so their ids are fixed: `arcade` physics (unrotated boxes, all its
/// state derived from the components), the kit (`Steer`, `Appearance`,
/// `Facing`, the patrol `Routes`), the quick profile and the presentation
/// stage.
pub const BUILT_IN: [(&str, Determinism, Saves); 4] = [
    ("arcade", Determinism::CrossPlatform, Saves::PerTick),
    ("kit", Determinism::CrossPlatform, Saves::PerTick),
    ("quick", Determinism::CrossPlatform, Saves::PerTick),
    ("presentation", Determinism::CrossPlatform, Saves::PerTick),
];
