//! Systems written in Rust: they run on the scheduler beside the `.vs`
//! systems, in the same phases, over the same world, snapshot and tape.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::ecs::{
    Access, Chunk, Component, ComponentStore, EventId, Field, FieldType, Lent, Moment, Token,
    Writer,
};
use crate::world::{BODY, BodyView, Command};
use crate::{EntityId, SpawnDesc, TickInput};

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

/// The commit point of a game's start.
pub(crate) const START_POINT: u8 = 0;
/// The commit point of the collision listeners.
pub(crate) const COLLISION_POINT: u8 = 3;

impl SystemPhase {
    /// Its commit point within a tick.
    pub fn point(self) -> u8 {
        match self {
            SystemPhase::Fixed => 1,
            SystemPhase::PrePhysics => 2,
            SystemPhase::PostPhysics => 4,
        }
    }
}

/// A system written in Rust.
///
/// It keeps its game state in components, never in itself: a snapshot, a
/// rollback and a replay see only the world, so a system holding state of
/// its own would not rewind with them. It reads the committed components and
/// writes commands, which commit at the end of its phase after the `.vs`
/// systems' and before those of the Rust systems registered after it. An
/// error discards what it wrote that tick.
///
/// The Rust systems of one phase may run side by side on several threads
/// ([`Scheduler::set_threads`](crate::Scheduler::set_threads)): each reads
/// the same committed store and writes its own commands, spawns take
/// pending ids and each draws from a random stream of its own, seeded
/// before the phase's `.vs` hooks draw, so the result is bit for bit the
/// serial one. With threads to spare they also run beside those hooks,
/// which read the same committed world: all but a system writing in place a
/// record component the hooks may read. A phase's Rust systems run even when
/// its hooks ran out of the tick's budget.
pub trait RustSystem: Send + Sync + 'static {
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

    /// What it reads and what it writes in place, by the store's ids: asked
    /// once its component types are registered, again when the world
    /// rebuilds or restores. Systems whose accesses conflict run one after
    /// the other in registration order, the rest side by side; a system
    /// reading what another of its phase writes in place without saying so
    /// finds it absent. In-place writes are not discarded by a fault.
    fn access(&self, components: &ComponentStore) -> Access {
        let _ = components;
        Access::default()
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
/// committed components and bodies, its commands and its random stream.
pub struct SystemCx<'a> {
    pub(crate) tick: u64,
    /// The commit point it runs before.
    pub(crate) point: u8,
    pub(crate) dt: f64,
    pub(crate) players: &'a [TickInput],
    /// Its random stream's state.
    pub(crate) rng: u64,
    pub(crate) writer: Writer<'a>,
    /// The columns it writes in place.
    pub(crate) lent: &'a mut Lent,
    /// The committed bodies.
    pub(crate) bodies: BodyView<'a>,
    /// Its body commands, which join the world's at the commit.
    pub(crate) body_commands: &'a mut Vec<Command>,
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

    /// Player `player`'s input of the tick: the first 64 actions.
    pub fn input(&self, player: usize) -> Option<TickInput> {
        self.players.get(player).copied()
    }

    /// The committed components.
    pub fn components(&self) -> &'a ComponentStore {
        self.writer.store()
    }

    /// The `event`s it reads this run: those that landed since the same
    /// point of the previous tick, so each exactly once, in landing order.
    pub fn events(&self, event: EventId) -> impl Iterator<Item = &'a [Token]> + 'a {
        let now = Moment::new(self.tick, self.point);
        self.components().events(event, now.tick_before(), now)
    }

    /// The `event`s it reads this run as the Rust record `T`; a value of
    /// another shape is skipped.
    pub fn events_of<T: Component + 'a>(&self, event: EventId) -> impl Iterator<Item = T> + 'a {
        self.events(event).filter_map(T::read)
    }

    /// The values of `field` in `chunk`'s table, written in place: a
    /// component its [`access`](RustSystem::access) writes. Every row counts
    /// as changed this tick. `None` for a component it does not write.
    pub fn write<T: FieldType>(&mut self, chunk: &Chunk<'_>, field: Field<T>) -> Option<&mut [T]> {
        self.lent.values(chunk, field)
    }

    /// Several fields of one type at once, as [`write`](Self::write).
    pub fn write_n<T: FieldType, const N: usize>(
        &mut self,
        chunk: &Chunk<'_>,
        fields: [Field<T>; N],
    ) -> Option<[&mut [T]; N]> {
        self.lent.values_n(chunk, fields)
    }

    /// Its component commands.
    pub fn commands(&mut self) -> &mut Writer<'a> {
        &mut self.writer
    }

    /// The committed bodies: their kinds, tags, colliders and motion, by
    /// the same entity ids as the components.
    pub fn bodies(&self) -> BodyView<'a> {
        self.bodies
    }

    /// Spawns a body, as `.vs` `world.spawn` does: an entity holding the
    /// [`BODY`] component, its id pending until the commit like any spawn
    /// of a Rust system. Components may be added to it at once.
    ///
    /// # Errors
    ///
    /// Every entity index is taken.
    pub fn spawn_body(&mut self, desc: SpawnDesc) -> Result<EntityId, String> {
        let id = self
            .writer
            .spawn(&[(BODY, &[])])
            .map_err(|_| String::from("the world has no free entity slot"))?;
        self.body_commands.push(Command::Spawn(id, desc));
        Ok(id)
    }

    /// Adds `(x, z)` to the walk body `id` takes in the next step.
    pub fn walk(&mut self, id: EntityId, x: f32, z: f32) {
        self.body_commands.push(Command::Walk(id, x, z));
    }

    /// Adds `speed` to the upward speed body `id` jumps with in the next
    /// step.
    pub fn jump(&mut self, id: EntityId, speed: f32) {
        self.body_commands.push(Command::Jump(id, speed));
    }

    /// Puts body `id` at `to`, at rest.
    pub fn teleport(&mut self, id: EntityId, to: [f32; 3]) {
        self.body_commands.push(Command::Teleport(id, to));
    }

    /// The next 64 bits of its random stream: seeded each run from the
    /// world's random state, the tick, the phase and the system, and drawn
    /// by it alone.
    pub fn random_bits(&mut self) -> u64 {
        splitmix(&mut self.rng)
    }

    /// A uniform `F64` in `[0, 1)` from its random stream.
    pub fn random(&mut self) -> f64 {
        (self.random_bits() >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
    }

    /// A uniform integer in `[low, high)` from its random stream, without
    /// bias.
    ///
    /// # Errors
    ///
    /// The range is empty.
    pub fn random_range(&mut self, low: i64, high: i64) -> Result<i64, String> {
        if low >= high {
            return Err(alloc::format!("the range {low}..{high} is empty"));
        }
        let span = (i128::from(high) - i128::from(low)) as u64;
        let floor = span.wrapping_neg() % span;
        loop {
            let wide = u128::from(self.random_bits()) * u128::from(span);
            if (wide as u64) >= floor {
                return Ok((i128::from(low) + (wide >> 64) as i128) as i64);
            }
        }
    }
}

fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// The seed of writer `writer`'s random stream at `point` of `tick`, from
/// the world's random state `world`.
pub(crate) fn stream_seed(world: u64, tick: u64, point: u8, writer: usize) -> u64 {
    let mut state = world ^ tick.wrapping_mul(0xd6e8_feb8_6659_fd93);
    let mixed = splitmix(&mut state) ^ (u64::from(point) << 56) ^ writer as u64;
    let mut state = mixed;
    splitmix(&mut state)
}

/// The hash of a build running `rust` beside `build`'s module: the module's
/// own when there is none.
pub(crate) fn build_with(build: u64, rust: &[Arc<dyn RustSystem>]) -> u64 {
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
