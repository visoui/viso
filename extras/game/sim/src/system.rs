//! Systems written in Rust: they run on the scheduler beside the `.vs`
//! systems, in the same phases, over the same world, snapshot and tape.

use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;

use viso_behavior::native::Obj;

use crate::InputSnapshot;
use crate::ecs::{ComponentStore, Writer};
use crate::world::GameWorld;

/// The phase of a tick a Rust system runs in, after the phase's `.vs`
/// hooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SystemPhase {
    /// With the `FixedUpdate` hooks.
    #[default]
    Fixed,
    /// With the `PrePhysics` hooks, before the physics step.
    PrePhysics,
    /// With the `PostPhysics` hooks, after the step and its collisions.
    PostPhysics,
}

/// A system written in Rust.
///
/// It keeps its game state in components, never in itself: a snapshot, a
/// rollback and a replay see only the world, so a system holding state of
/// its own would not rewind with them. It reads the committed components and
/// writes commands, which commit at the end of its phase after the `.vs`
/// systems' and before those of the Rust systems registered after it. An
/// error discards what it wrote that tick.
pub trait RustSystem: 'static {
    /// Its name, which the build hash and its faults carry.
    fn name(&self) -> &str;

    /// The phase it runs in.
    fn phase(&self) -> SystemPhase {
        SystemPhase::Fixed
    }

    /// Registers the component types it uses, when it joins a game and when
    /// the world rebuilds.
    ///
    /// # Errors
    ///
    /// A component type conflicts with one registered.
    fn init(&self, components: &mut ComponentStore) -> Result<(), String> {
        let _ = components;
        Ok(())
    }

    /// Runs once when the game starts, after the module's start hooks, and
    /// when the world rebuilds: where it spawns what the game begins with.
    ///
    /// # Errors
    ///
    /// What went wrong: the start fails.
    fn start(&self, cx: &mut SystemCx<'_>) -> Result<(), String> {
        let _ = cx;
        Ok(())
    }

    /// Runs it for one tick.
    ///
    /// # Errors
    ///
    /// What went wrong: its commands of the tick are discarded.
    fn run(&self, cx: &mut SystemCx<'_>) -> Result<(), String>;
}

/// What a Rust system runs with: the tick, the players' input, the
/// committed components and its commands.
pub struct SystemCx<'a> {
    pub(crate) tick: u64,
    pub(crate) dt: f64,
    pub(crate) players: &'a [Obj<InputSnapshot>],
    pub(crate) world: &'a GameWorld,
    pub(crate) writer: Writer<'a>,
}

impl<'a> SystemCx<'a> {
    /// The tick running.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// The fixed step, in seconds.
    pub fn dt(&self) -> f64 {
        self.dt
    }

    /// The players in play.
    pub fn players(&self) -> usize {
        self.players.len()
    }

    /// Player `player`'s input of the tick.
    pub fn input(&self, player: usize) -> Option<&InputSnapshot> {
        self.players.get(player).map(|p| &**p)
    }

    /// The committed components.
    pub fn components(&self) -> &'a ComponentStore {
        self.writer.store()
    }

    /// Its component commands.
    pub fn commands(&mut self) -> &mut Writer<'a> {
        &mut self.writer
    }

    /// A uniform `F64` in `[0, 1)` from the world's random source.
    pub fn random(&self) -> f64 {
        self.world.random().expect("a Rust system runs open")
    }

    /// A uniform integer in `[low, high)` from the world's random source.
    ///
    /// # Errors
    ///
    /// The range is empty.
    pub fn random_range(&self, low: i64, high: i64) -> Result<i64, String> {
        self.world.random_range(low, high).map_err(|e| e.message)
    }
}

/// The hash of a build running `rust` beside `build`'s module: the module's
/// own when there is none.
pub(crate) fn build_with(build: u64, rust: &[Rc<dyn RustSystem>]) -> u64 {
    if rust.is_empty() {
        return build;
    }
    let mut bytes: Vec<u8> = build.to_le_bytes().to_vec();
    for system in rust {
        bytes.extend_from_slice(system.name().as_bytes());
        bytes.push(0);
    }
    viso_ende::content_hash(&bytes)
}
