//! The physics a game world steps its bodies with: the
//! [`Physics`] contract an engine implements, and [`Arcade`], the
//! built-in engine.
//!
//! The world owns the entities, their commands and the contacts' events; an
//! engine owns the motion. Each tick, after the world commits its commands
//! and its behaviors steer, the engine moves the bodies over the step and
//! reports which overlap; the world then reports the contacts that began. An
//! engine declares the determinism tier its step reaches, which a game whose
//! profile demands more rejects (`E9104`), and whether it can save and
//! restore what it keeps between steps: without that, a snapshot of its
//! world is degraded, and restoring it may diverge from an uninterrupted run.

use alloc::borrow::ToOwned;
use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use alloc::sync::Arc;

use super::grid::{Bounds, Grid, LiveGrid, bounds, cell_at};
use super::level::StaticCell;
use core::cell::Cell;

use super::kit::VoxelSync;
use super::storage::Store;
use super::voxel::VoxelField;
use super::world::{
    BlockBox, Bodies, BodyKind, CollisionShape, ContactScratch, EntityId, GRAVITY, Ids, Removed,
    ResidentStatic, SKIN, STEP_UP,
};
use viso_behavior::native::Determinism;

mod query;

pub use query::{PhysicsHit, PhysicsQuery, QueryShape};

/// A blob an engine's state names by its content hash rather than holding:
/// large geometry, kept once and shared by every state naming it. A
/// snapshot keeps the blobs its engine state names; encoded for a save it
/// holds them, and for a client, which keeps the blobs of the states it
/// has, it names them, the server sending each blob a client lacks once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineBlob {
    /// The content hash the engine names it by, its own to fix.
    pub hash: u64,
    pub bytes: Arc<[u8]>,
}

/// A physics server: it keeps the bodies in its own layout and steps them.
///
/// The body components (`Transform`, `Body`, `Collider`, `Velocity`,
/// `Character`, `Steer`, …) are requests: a server reads them at
/// [`sync`](Self::sync), on the pages stamped since its last sync, with the
/// static cells added or removed. [`step`](Self::step) steps its own data;
/// [`write_back`](Self::write_back) writes the bodies it moved back to their
/// components, awake and moved ones only; [`contacts`](Self::contacts)
/// reports the pairs whose contact began, a character with a sensor or
/// another character, earlier in query order first in each pair and pairs in
/// query order. A world calls the four in this order once a tick.
pub trait Physics: fmt::Debug {
    /// The engine's name, for diagnostics.
    fn name(&self) -> &str;

    /// How far its step reproduces: on one binary, on every Tier-1 target,
    /// or not at all.
    fn determinism(&self) -> Determinism;

    /// Reads the requests: the body components on the pages stamped since
    /// its last sync, all of them after [`reset`](Self::reset).
    fn sync(&mut self, world: &PhysicsSync<'_>);

    /// Steps its bodies [`dt`](PhysicsStep::dt) seconds.
    fn step(&mut self, step: &mut PhysicsStep<'_>);

    /// Writes the bodies the last step moved back to their components.
    fn write_back(&mut self, world: &mut PhysicsWrite<'_>);

    /// Appends the pairs whose contact began in the last step.
    fn contacts(&mut self, began: &mut Vec<(EntityId, EntityId)>);

    /// Answers `query` over the bodies and static cells as the last step
    /// left them, less the bodies despawned since
    /// ([`PhysicsQuery::alive`]): a ray or a cast appends its nearest hit,
    /// if any, an overlap every body it meets in query order. No query
    /// meets a sensor, nor what the ray or the box starts inside; a
    /// direction is a unit vector and a distance finite. Which of hits as
    /// near is kept is the engine's to fix, the same on every run: `arcade`
    /// keeps the static boxes first, by cell and box, then the bodies in
    /// query order.
    fn query(&mut self, query: &PhysicsQuery<'_>, hits: &mut Vec<PhysicsHit>);

    /// Forgets what it read and derived from the world: the bodies were
    /// replaced (a restore, another engine), so the next sync reads them all.
    fn reset(&mut self);

    /// The world's origin moved: every body and static cell stands `by`
    /// from where it stood, each static cell's content hash renamed as
    /// `cells` pairs them (old, new). By default it forgets what it read,
    /// as [`reset`](Self::reset); an engine that keeps contacts or sleep
    /// moves its own state instead.
    fn rebase(&mut self, by: [f32; 3], cells: &[(u64, u64)]) {
        let _ = (by, cells);
        self.reset();
    }

    /// What it keeps between steps, for a snapshot to restore; `None` when it
    /// cannot be saved, which makes the snapshot degraded.
    fn save(&self) -> Option<Vec<u8>> {
        None
    }

    /// [`save`](Self::save) appended to `out`; false when it cannot save.
    /// An engine whose state is large writes it here to spare the copy.
    fn save_into(&self, out: &mut Vec<u8>) -> bool {
        match self.save() {
            Some(bytes) => {
                out.extend_from_slice(&bytes);
                true
            }
            None => false,
        }
    }

    /// The blobs the state [`save`](Self::save) wrote names, appended to
    /// `out` by ascending hash, as it holds them. By default none.
    fn blobs_of(&self, state: &[u8], out: &mut Vec<EngineBlob>) {
        let _ = (state, out);
    }

    /// [`load`](Self::load), the blobs it names among `blobs`, by ascending
    /// hash, or held by the engine.
    ///
    /// # Errors
    ///
    /// As [`load`](Self::load)'s; a blob named that is not given or held.
    fn load_with(&mut self, state: &[u8], blobs: &[EngineBlob]) -> Result<(), PhysicsError> {
        let _ = blobs;
        self.load(state)
    }

    /// Puts back what [`save`](Self::save) wrote.
    ///
    /// # Errors
    ///
    /// State it cannot read, which leaves it as after [`reset`](Self::reset).
    fn load(&mut self, state: &[u8]) -> Result<(), PhysicsError> {
        let _ = state;
        Err(PhysicsError::new("this engine keeps no state to restore"))
    }

    /// What it keeps between steps, held in memory: a copy of its arrays,
    /// for a snapshot taken every tick when encoding them costs too much.
    /// `None` when it holds none, and a snapshot takes [`save`](Self::save)'s
    /// bytes.
    fn hold(&self) -> Option<Box<dyn HeldPhysics>> {
        None
    }

    /// [`hold`](Self::hold) into `into`, reusing what it holds; false when
    /// `into` is not a state it holds, and the snapshot holds anew.
    fn hold_into(&self, into: &mut dyn HeldPhysics) -> bool {
        let _ = into;
        false
    }

    /// Puts back what [`hold`](Self::hold) kept.
    ///
    /// # Errors
    ///
    /// A state it does not hold, which leaves it as after
    /// [`reset`](Self::reset).
    fn load_held(&mut self, held: &dyn HeldPhysics) -> Result<(), PhysicsError> {
        let _ = held;
        Err(PhysicsError::new("this engine holds no state to restore"))
    }

    /// `state`, which [`save`](Self::save) wrote, keeping only the bodies
    /// of the entities `keep` keeps and what joins them: the engine state of
    /// a client sent part of the world. `None` when it cannot cut its state:
    /// that client is sent none, and its engine reads its rows anew.
    fn only(&self, state: &[u8], keep: &dyn Fn(EntityId) -> bool) -> Option<Vec<u8>> {
        let _ = (state, keep);
        None
    }

    /// [`only`](Self::only) of the state `held` holds, which
    /// [`hold`](Self::hold) kept: by default its bytes cut.
    fn only_held(
        &self,
        held: &dyn HeldPhysics,
        keep: &dyn Fn(EntityId) -> bool,
    ) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        held.encode(&mut bytes);
        self.only(&bytes, keep)
    }

    /// Cuts `state`, which [`save`](Self::save) wrote, into the records two
    /// states of the engine line up by: `cut` each record's key, where it
    /// starts and how long it is, in order, the records not overlapping. A
    /// state sent as a delta against an earlier one is then compared record
    /// by record, a record found by its key wherever it moved. By default
    /// it cuts none, and the state is compared whole.
    fn cuts(&self, state: &[u8], cut: &mut dyn FnMut(u64, u32, u32)) {
        let _ = (state, cut);
    }

    /// A new engine of the same kind and settings, keeping nothing: the one
    /// a rebuilt game steps with.
    fn fork(&self) -> Box<dyn Physics>;
}

/// An engine's state held in memory by [`Physics::hold`]: its own type,
/// which it downcasts to load.
pub trait HeldPhysics: core::any::Any + fmt::Debug {
    /// The bytes [`Physics::save`] writes for this state, for a snapshot
    /// encoded or hashed.
    fn encode(&self, out: &mut Vec<u8>);

    /// [`encode`](Self::encode), and the blobs the bytes name appended to
    /// `blobs` by ascending hash.
    fn encode_with(&self, out: &mut Vec<u8>, blobs: &mut Vec<EngineBlob>) {
        let _ = blobs;
        self.encode(out);
    }

    /// The bytes of memory it holds, for a history's budget.
    fn size(&self) -> usize;
}

/// The world as a server reads it at its sync.
pub struct PhysicsSync<'a> {
    pub(super) store: &'a Store,
    pub(super) ids: Ids,
    pub(super) statics: &'a [ResidentStatic],
    pub(super) statics_epoch: u64,
    pub(super) geometry: &'a BTreeMap<u64, Arc<CollisionShape>>,
    pub(super) geometry_epoch: u64,
}

impl<'a> PhysicsSync<'a> {
    /// The collision geometry registered for `asset`.
    pub fn geometry(&self, asset: u64) -> Option<&'a CollisionShape> {
        self.geometry.get(&asset).map(|g| &**g)
    }

    /// Changes whenever any registered [`geometry`](Self::geometry) does.
    pub fn geometry_epoch(&self) -> u64 {
        self.geometry_epoch
    }

    /// The store: the body components, each page with its stamps.
    pub fn store(&self) -> &'a Store {
        self.store
    }

    /// The resident static cells, by cell: their boxes stop bodies, but for
    /// those removed.
    pub fn statics(&self) -> &'a [ResidentStatic] {
        self.statics
    }

    /// Changes whenever [`statics`](Self::statics) does.
    pub fn statics_epoch(&self) -> u64 {
        self.statics_epoch
    }
}

/// A step as a server takes it.
pub struct PhysicsStep<'a> {
    pub(super) dt: f32,
    pub(super) rng: &'a Cell<u64>,
    pub(super) statics: &'a [ResidentStatic],
    pub(super) statics_epoch: u64,
}

impl<'a> PhysicsStep<'a> {
    /// Its length in seconds.
    pub fn dt(&self) -> f32 {
        self.dt
    }

    /// The next draw of the world's random stream, which a snapshot keeps.
    pub fn random(&mut self) -> u64 {
        super::world::draw(self.rng)
    }

    /// The resident static cells, as at the sync.
    pub fn statics(&self) -> &'a [ResidentStatic] {
        self.statics
    }

    /// Changes whenever [`statics`](Self::statics) does.
    pub fn statics_epoch(&self) -> u64 {
        self.statics_epoch
    }
}

/// Where a server writes its moved bodies back.
pub struct PhysicsWrite<'a> {
    pub(super) store: &'a mut Store,
    pub(super) ids: Ids,
}

impl PhysicsWrite<'_> {
    /// The store, its writes stamped at the physics step.
    pub fn store(&mut self) -> &mut Store {
        self.store
    }
}

/// A physics engine's state that would not load.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhysicsError {
    message: String,
}

impl PhysicsError {
    /// An error reading `message`.
    pub fn new(message: impl Into<String>) -> PhysicsError {
        PhysicsError {
            message: message.into(),
        }
    }
}

impl fmt::Display for PhysicsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl core::error::Error for PhysicsError {}

/// A physics engine whose tier is below the one the game's profile demands
/// (`E9104`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhysicsTier {
    /// The engine.
    pub engine: String,
    /// The tier it reaches.
    pub has: Determinism,
    /// The tier the game demands.
    pub needs: Determinism,
}

impl PhysicsTier {
    /// The stable diagnostic code.
    pub fn code(&self) -> &'static str {
        "E9104"
    }

    /// Whether `engine` reaches `needs`, else why not.
    pub(super) fn check(engine: &dyn Physics, needs: Determinism) -> Result<(), PhysicsTier> {
        let has = engine.determinism();
        if has >= needs {
            return Ok(());
        }
        Err(PhysicsTier {
            engine: engine.name().to_owned(),
            has,
            needs,
        })
    }
}

impl fmt::Display for PhysicsTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the physics engine `{}` is reproducible at `{}`, below the `{}` the game's \
             Simulation needs",
            self.engine,
            self.has.name(),
            self.needs.name()
        )
    }
}

impl core::error::Error for PhysicsTier {}

/// How far below a one-way block's top a body's bottom may start a step
/// and still land on it, in metres.
const ONE_WAY_SLACK: f32 = 0.01;

/// The built-in engine: characters fall at [`GRAVITY`] and blocks stop them
/// axis by axis, vertical first, each against the blocks in allocation order;
/// a block below sets `on_floor`. A character on the floor walking into a
/// ledge no higher than [`STEP_UP`](super::world::STEP_UP) steps up onto it when nothing blocks it
/// there. A one-way block stops a body only falling onto its top from
/// above it. Every operation is single-precision IEEE
/// without fused operations, so it reproduces on every Tier-1 target.
///
/// A uniform grid finds each body's neighbours: the blocks a character's
/// sweep may meet, a block body leaving and entering it again as it
/// changes (each resident static cell has its own grid, made when the cell
/// becomes resident and dropped when it leaves), and the sensors and
/// characters it may touch, regridded when one enters other cells. It walks
/// the characters and sensors only; a character that came to rest among
/// blocks none of which changed near it rests again without a sweep, and
/// movers that did not move keep their contacts. The outcome is bit for bit that of testing
/// every pair in allocation order. What it keeps between steps derives from
/// the bodies, so it saves as nothing.
///
/// A world's voxel terrain ([`VoxelSync`]) stands the bodies on its
/// surface, as a terrain's heights do, and keeps them out of its walls: a
/// character walking into a rise steeper than it may climb stays where it
/// was across.
#[derive(Debug, Default)]
pub struct Arcade {
    bp: Broadphase,
    voxels: VoxelSync,
    /// Its mirror of the body components, synced page by page.
    bodies: Bodies,
    pairs: ContactScratch,
    /// The contacts the last step began, until reported.
    began: Vec<(EntityId, EntityId)>,
}

impl Physics for Arcade {
    fn name(&self) -> &str {
        "arcade"
    }

    fn determinism(&self) -> Determinism {
        Determinism::CrossPlatform
    }

    fn sync(&mut self, world: &PhysicsSync<'_>) {
        let b = &mut self.bodies;
        b.load(world.store, world.ids);
        let bp = &mut self.bp;
        // A field edited moves what rested on it.
        if self.voxels.update(world.store) {
            bp.rest.fill(None);
        }
        if b.blocks_reset {
            bp.forget_blocks();
        } else if b.statics_changed {
            bp.blocks_changed(&b.changed_blocks);
        }
    }

    /// A character meets only the blocks the grid finds near its sweep
    /// along an axis, in allocation order (should a block push it out of
    /// that sweep, every later block is tested, so the outcome is that of
    /// testing every block in allocation order).
    fn step(&mut self, step: &mut PhysicsStep<'_>) {
        let b = &mut self.bodies;
        let order = core::mem::take(&mut b.order);
        let movers = core::mem::take(&mut b.active);
        if order.is_empty() {
            b.contacts.clear();
            // With no body to step, the static cells are still there to query.
            let bp = &mut self.bp;
            if bp.cell == 0.0 {
                bp.cell = MIN_CELL;
            }
            bp.prepare_statics(step.statics, step.statics_epoch);
        } else {
            let dt = step.dt;
            self.pairs.pairs.clear();
            let epoch = b.order_epoch;
            let bp = &mut self.bp;
            bp.prepare(b, &order, &movers, epoch);
            bp.prepare_statics(step.statics, step.statics_epoch);
            // A world without static cells steps as one never given any.
            let contacts = &mut self.pairs.pairs;
            let voxels = self.voxels.field();
            if bp.static_count == 0 {
                Arcade::sweep::<false>(bp, b, &order, &movers, dt, voxels, contacts);
            } else {
                Arcade::sweep::<true>(bp, b, &order, &movers, dt, voxels, contacts);
            }
            self.pairs.began(b, &order, epoch, &mut self.began);
        }
        b.order = order;
        b.active = movers;
    }

    fn write_back(&mut self, world: &mut PhysicsWrite<'_>) {
        self.bodies.store_back(world.store, world.ids);
    }

    fn contacts(&mut self, began: &mut Vec<(EntityId, EntityId)>) {
        began.append(&mut self.began);
    }

    fn query(&mut self, query: &PhysicsQuery<'_>, hits: &mut Vec<PhysicsHit>) {
        self.answer(query, hits);
    }

    fn reset(&mut self) {
        self.bodies.invalidate();
        self.bp.forget_blocks();
        self.began.clear();
        self.voxels = VoxelSync::default();
    }

    fn save(&self) -> Option<Vec<u8>> {
        Some(Vec::new())
    }

    fn save_into(&self, _: &mut Vec<u8>) -> bool {
        true
    }

    fn load(&mut self, state: &[u8]) -> Result<(), PhysicsError> {
        self.bp.fresh = false;
        self.bp.gridded = None;
        if state.is_empty() {
            Ok(())
        } else {
            Err(PhysicsError::new("the built-in engine saves no state"))
        }
    }

    fn only(&self, state: &[u8], _: &dyn Fn(EntityId) -> bool) -> Option<Vec<u8>> {
        state.is_empty().then(Vec::new)
    }

    fn fork(&self) -> Box<dyn Physics> {
        Box::new(Arcade::default())
    }
}

impl Arcade {
    /// The step after the broadphase is prepared, `STATICS` whether any
    /// static box is resident.
    #[inline(never)]
    #[allow(clippy::too_many_arguments)]
    fn sweep<const STATICS: bool>(
        bp: &mut Broadphase,
        b: &mut Bodies,
        order: &[u32],
        movers: &[u32],
        dt: f32,
        voxels: Option<&VoxelField>,
        contacts: &mut Vec<(u32, u32)>,
    ) {
        // Static boxes take the first ranks, the block bodies the rest.
        let total = bp.static_count as usize + order.len();
        for &slot in movers {
            let slot = slot as usize;
            let kind = b.kind[slot];
            if b.follower[slot] {
                continue;
            }
            match kind {
                BodyKind::Character | BodyKind::Dynamic => {}
                // Moved by its velocity alone, through everything.
                BodyKind::Kinematic => {
                    let vel = b.vel[slot];
                    for (p, v) in b.pos[slot].iter_mut().zip(vel) {
                        *p += v * dt;
                    }
                    continue;
                }
                BodyKind::Block | BodyKind::Sensor => continue,
            }
            let walks = kind == BodyKind::Character;
            let push = core::mem::take(&mut b.push[slot]);
            // A character that came to rest last step, given nothing and
            // left where it was among the same blocks, rests again: the step
            // is a function of these alone, and it was a fixed point.
            let (pos_in, vel_in) = (b.pos[slot], b.vel[slot]);
            let still = push == [0.0; 3];
            if still
                && let Some(r) = bp.rest[slot]
                && r.id == b.ids[slot]
                && bits(r.pos) == bits(pos_in)
                && bits(r.vel) == bits(vel_in)
                && bits(r.half) == bits(b.half[slot])
                && r.dt.to_bits() == dt.to_bits()
                && bp.same_blocks::<STATICS>(b, order, slot, &r)
            {
                b.floor[slot] = r.floor;
                continue;
            }
            bp.rest[slot] = None;
            let vel = &mut b.vel[slot];
            // A character's horizontal speed is its walk; a rigid body keeps
            // its own.
            if walks {
                vel[0] = push[0];
                vel[2] = push[2];
            }
            vel[1] += push[1] - GRAVITY * dt;
            b.floor[slot] = false;
            let vel = b.vel[slot];
            if vel == [0.0; 3] {
                continue;
            }
            // One query covers the whole sweep: each axis moves within its
            // own range unless a block pushes it out, after which the axes
            // left test every block.
            let (half, from) = (b.half[slot], b.pos[slot]);
            let to: [f32; 3] = core::array::from_fn(|i| from[i] + vel[i] * dt);
            let (start, end) = (bounds(from, half), bounds(to, half));
            let region = (
                core::array::from_fn(|i| start.0[i].min(end.0[i])),
                core::array::from_fn(|i| start.1[i].max(end.1[i])),
            );
            bp.blocks_near::<STATICS>(b, order, region);
            let Broadphase {
                blocks,
                rank: ranks,
                found,
                near,
                lift,
                statics,
                flat,
                extents,
                coarse,
                static_count,
                scratch,
                ..
            } = &mut *bp;
            let all = Blocks::<STATICS> {
                grid: blocks,
                rank: ranks,
                statics,
                flat,
                extents,
                coarse,
                static_count: *static_count,
                order,
            };
            // A one-way block stops only what comes down onto its top from
            // above it.
            let through = |b: &Bodies, rank: u32, axis: usize, speed: f32| {
                all.one_way(b, rank) && {
                    let (at, top) = all.at(b, rank);
                    !(axis == 1
                        && speed < 0.0
                        && from[1] - half[1] >= at[1] + top[1] - ONE_WAY_SLACK)
                }
            };
            let mut swept = true;
            for axis in [1, 0, 2] {
                let speed = vel[axis];
                if speed == 0.0 {
                    continue;
                }
                b.pos[slot][axis] += speed * dt;
                let (low, high) = (from[axis].min(to[axis]), from[axis].max(to[axis]));
                let mut rest = 0;
                if swept {
                    rest = total;
                    for &rank in found.iter() {
                        if all.overlaps(b, slot, rank, axis) && !through(b, rank, axis, speed) {
                            let other = all.at(b, rank);
                            if walks
                                && axis != 1
                                && all.step_up(b, lift, scratch, slot, other, axis)
                            {
                                // Lifted clear of every block: the axes
                                // left test every block at the new height.
                                swept = false;
                                rest = total;
                                break;
                            }
                            b.resolve_box(slot, other, axis, speed);
                            if !(low..=high).contains(&b.pos[slot][axis]) {
                                swept = false;
                                rest = rank as usize + 1;
                                break;
                            }
                        }
                    }
                }
                // Every block from rank `rest` on, in order, as if each were
                // tested: between two stops the character stands still, so
                // the next block it meets is the lowest-ranked one of those
                // around it now.
                let mut cursor = rest;
                'scan: while cursor < total {
                    let around = bounds(b.pos[slot], b.half[slot]);
                    all.near(b, around, scratch, near);
                    let from = near.partition_point(|&r| (r as usize) < cursor);
                    for &rank in &near[from..] {
                        if all.overlaps(b, slot, rank, axis) && !through(b, rank, axis, speed) {
                            let other = all.at(b, rank);
                            if walks
                                && axis != 1
                                && all.step_up(b, lift, scratch, slot, other, axis)
                            {
                                swept = false;
                                break 'scan;
                            }
                            b.resolve_box(slot, other, axis, speed);
                            cursor = rank as usize + 1;
                            continue 'scan;
                        }
                    }
                    break;
                }
            }
            if !bp.ground.is_empty() {
                stand_on_ground(&bp.ground, b, slot, from, walks);
            }
            if let Some(field) = voxels {
                stand_on_voxels(field, b, slot, from, walks);
            }
            // A rigid body on the floor slides to a stop.
            if !walks && b.floor[slot] {
                let [x, _, z] = b.vel[slot];
                let speed = (x * x + z * z).sqrt();
                if speed > 0.0 {
                    let keep = (speed - b.friction[slot] * GRAVITY * dt).max(0.0) / speed;
                    b.vel[slot][0] = x * keep;
                    b.vel[slot][2] = z * keep;
                }
            }
            // Only a sweep no block pushed out of its range read no blocks
            // but those the query found.
            if still
                && swept
                && bits(b.pos[slot]) == bits(pos_in)
                && bits(b.vel[slot]) == bits(vel_in)
            {
                bp.rest[slot] = Some(Rest {
                    region,
                    id: b.ids[slot],
                    pos: pos_in,
                    vel: vel_in,
                    half: b.half[slot],
                    dt,
                    floor: b.floor[slot],
                    blocks: bp.blocks_gen,
                    near: bp.near_hash(b, order),
                });
            }
        }
        // The contacts are a function of the movers' kinds and boxes alone:
        // unchanged, they are the last step's pairs, in the order the ranks
        // put them now.
        if bp.regrid_movers(b, movers) {
            if bp.met_ranked != bp.ranked {
                let rank = &bp.rank;
                bp.met.clear();
                bp.met.extend(bp.met_slots.iter().map(|&(a, o)| {
                    let (a, o) = (rank[a as usize], rank[o as usize]);
                    (a.min(o), a.max(o))
                }));
                bp.met.sort_unstable();
                bp.met_ranked = bp.ranked;
            }
            contacts.extend_from_slice(&bp.met);
            return;
        }
        let first = contacts.len();
        let kinds = |a: usize, o: usize| {
            matches!(
                (b.kind[a], b.kind[o]),
                (
                    BodyKind::Character,
                    BodyKind::Character | BodyKind::Sensor | BodyKind::Dynamic
                ) | (
                    BodyKind::Sensor,
                    BodyKind::Character | BodyKind::Dynamic | BodyKind::Kinematic
                ) | (BodyKind::Dynamic, BodyKind::Character | BodyKind::Sensor)
                    | (BodyKind::Kinematic, BodyKind::Sensor)
            )
        };
        let rank = |slot: usize| bp.rank[slot];
        let ordered = |a: u32, o: u32| (a.min(o), a.max(o));
        bp.met_slots.clear();
        for (cell, run) in bp.movers.cells() {
            for (i, &(_, a)) in run.iter().enumerate() {
                let a = a as usize;
                for &(_, o) in &run[i + 1..] {
                    let o = o as usize;
                    if !kinds(a, o) {
                        continue;
                    }
                    // Counted in the cell of the overlap's lowest corner only.
                    let (la, lo) = (bp.low[a], bp.low[o]);
                    if (0..3).all(|k| la[k].max(lo[k]) == cell[k]) && b.touch(a, o) {
                        contacts.push(ordered(rank(a), rank(o)));
                        bp.met_slots.push((a as u32, o as u32));
                    }
                }
            }
        }
        // A body too wide for the grid meets every mover (a contact needs a
        // character or sensor on both sides): O(wide × movers). Earlier wide
        // ones counted their pairs already.
        let wide = bp.movers.wide();
        for (i, &w) in wide.iter().enumerate() {
            let w = w as usize;
            for &o in movers {
                let o = o as usize;
                let counted = o == w || wide[..i].contains(&(o as u32));
                if !counted && kinds(w, o) && b.touch(w, o) {
                    contacts.push(ordered(rank(w), rank(o)));
                    bp.met_slots.push((w as u32, o as u32));
                }
            }
        }
        // Sorted, so the world's sort of the same pairs next step is a scan.
        contacts[first..].sort_unstable();
        bp.met.clear();
        bp.met.extend_from_slice(&contacts[first..]);
        bp.met_ranked = bp.ranked;
    }
}

/// What the step keeps between ticks to find a body's neighbours: derived
/// from the bodies, never snapshotted, rebuilt when stale.
#[derive(Debug, Default)]
struct Broadphase {
    /// The cell size the grids are built at.
    cell: f32,
    /// The block bodies, valid while `fresh` once the `pending` slots are
    /// entered again.
    blocks: LiveGrid,
    fresh: bool,
    pending: Vec<u32>,
    /// Bumped whenever a block changes: a rest recorded at another looks
    /// again at the blocks around it, unless none of the `changes` since
    /// meets it.
    blocks_gen: u64,
    changes: Changes,
    /// The sensors and characters, regridded when one enters other cells.
    movers: Grid,
    /// Each live slot's place in allocation order.
    rank: Vec<u32>,
    /// The order epoch `rank` was computed at.
    ranked: Option<u64>,
    /// Scratch: a query's slots, then their ranks.
    found: Vec<u32>,
    /// Scratch: the ranks of the blocks around a character after a stop.
    near: Vec<u32>,
    /// Scratch: the blocks around a character lifted onto a ledge.
    lift: Vec<u32>,
    /// Each mover's lowest cell.
    low: Vec<[i32; 3]>,
    /// Each mover's highest cell.
    high: Vec<[i32; 3]>,
    /// The cell size the movers grid was built at.
    gridded: Option<u32>,
    /// Which movers the grid holds: by slot, the grid's generation when
    /// it took the slot, and how many it holds.
    in_grid: Vec<u32>,
    grid_gen: u32,
    grid_len: usize,
    /// Each mover's kind and box as last gridded, by its bits.
    placed: Vec<[u32; 7]>,
    /// The contacts found among the movers so placed, as rank pairs at the
    /// order epoch `met_ranked`, and as slot pairs.
    met: Vec<(u32, u32)>,
    met_ranked: Option<u64>,
    met_slots: Vec<(u32, u32)>,
    /// By slot: the step a character last came to rest in, while the
    /// blocks are those it rested among.
    rest: Vec<Option<Rest>>,
    /// The resident static cells' grids, by cell, at the epoch
    /// `statics_epoch` and the cell size `statics_cell`.
    statics: Vec<StaticGrid>,
    statics_epoch: Option<u64>,
    statics_cell: f32,
    /// How many static boxes there are: the block bodies' ranks start there.
    static_count: u32,
    /// Every static box by rank: a cell's arrival or departure copies them,
    /// sparing the step a search per block it meets.
    flat: Vec<BlockBox>,
    /// Each static grid's bounds, by cell, and past [`LINEAR`] grids the
    /// grids by their bounds at [`COARSE`] metres.
    extents: Vec<Bounds>,
    coarse: Grid,
    scratch: NearScratch,
    /// The resident static cells with terrain, which holds up what stands
    /// over it.
    ground: Vec<Arc<StaticCell>>,
}

/// The boxes the blocks changed in, by generation, merged by [`COARSE`]
/// tile: every change of the generations after `known_from`.
#[derive(Debug, Default)]
struct Changes {
    list: Vec<Change>,
    known_from: u64,
}

/// The box some blocks changed in at a generation, those of a [`COARSE`]
/// tile.
#[derive(Debug, Clone, Copy)]
struct Change {
    generation: u64,
    tile: [i32; 2],
    bounds: Bounds,
}

impl Changes {
    /// Keeps nothing before `generation`.
    fn forget(&mut self, generation: u64) {
        self.known_from = generation;
        self.list.clear();
    }

    /// Notes that blocks changed in `bounds` at `generation`, the latest.
    fn note(&mut self, generation: u64, bounds: Bounds) {
        let centre = |k: usize| 0.5 * (bounds.0[k] + bounds.1[k]);
        let tile = [centre(0), centre(2)].map(|v| (v * (1.0 / COARSE)).floor() as i32);
        for c in self.list.iter_mut().rev() {
            if c.generation != generation {
                break;
            }
            if c.tile == tile {
                c.bounds = (
                    core::array::from_fn(|k| c.bounds.0[k].min(bounds.0[k])),
                    core::array::from_fn(|k| c.bounds.1[k].max(bounds.1[k])),
                );
                return;
            }
        }
        self.list.push(Change {
            generation,
            tile,
            bounds,
        });
        if self.list.len() > CHANGES {
            let oldest = self.list[0].generation;
            let n = self.list.partition_point(|c| c.generation == oldest);
            self.list.drain(..n);
            self.known_from = oldest;
        }
    }

    /// Whether no block changed in `region` after generation `since`, as
    /// far as the changes kept tell.
    fn none_since(&self, since: u64, (lo, hi): Bounds) -> bool {
        since >= self.known_from
            && !self
                .list
                .iter()
                .rev()
                .take_while(|c| c.generation > since)
                .any(|c| (0..3).all(|k| lo[k] <= c.bounds.1[k] && c.bounds.0[k] <= hi[k]))
    }
}

/// The most changes kept: past it the oldest generations are forgotten,
/// and a rest recorded before them looks again.
const CHANGES: usize = 256;

/// The fewest changed block bodies that make the next step regrid them all.
const PENDING: usize = 1024;

/// The cell size of the grid over the static cells' grids.
const COARSE: f32 = 32.0;

/// The most resident static cells a query tests one by one rather than
/// through the coarse grid.
const LINEAR: usize = 64;

/// The smallest cell the grids are built at, in metres.
const MIN_CELL: f32 = 0.25;

/// Scratch for a query of every block: the static grids it meets, and one
/// grid's boxes.
#[derive(Debug, Default)]
struct NearScratch {
    grids: Vec<u32>,
    ids: Vec<u32>,
}

/// A resident static cell's boxes, gridded.
#[derive(Debug)]
struct StaticGrid {
    data: Arc<StaticCell>,
    /// Its boxes removed, and its boxes by index, those removed as
    /// [`REMOVED`].
    removed: Removed,
    flat: Vec<BlockBox>,
    grid: Grid,
    /// Its first box's rank.
    base: u32,
    /// The box holding its boxes' padded boxes.
    bounds: Bounds,
}

impl StaticGrid {
    fn new(data: Arc<StaticCell>, cell: f32) -> StaticGrid {
        let mut grid = Grid::default();
        grid.clear(cell);
        let mut all: Bounds = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        // Decor is drawn only: it is never in the grid and stands removed.
        for (i, b) in data.boxes.iter().enumerate().filter(|(_, b)| !b.decor) {
            let (lo, hi) = bounds(b.at, b.half);
            grid.insert(i as u32, (lo, hi));
            all = (
                core::array::from_fn(|k| all.0[k].min(lo[k])),
                core::array::from_fn(|k| all.1[k].max(hi[k])),
            );
        }
        grid.finish();
        let flat = data
            .boxes
            .iter()
            .map(|b| if b.decor { REMOVED } else { (b.at, b.half) })
            .collect();
        StaticGrid {
            data,
            removed: Removed::default(),
            flat,
            grid,
            base: 0,
            bounds: all,
        }
    }

    /// Removes the boxes in `removed`, and puts back the others.
    fn set_removed(&mut self, removed: &Removed) {
        for (i, (to, b)) in self.flat.iter_mut().zip(&self.data.boxes).enumerate() {
            *to = if removed.contains(i) || b.decor {
                REMOVED
            } else {
                (b.at, b.half)
            };
        }
        self.removed = removed.clone();
    }

    /// The ranks of its boxes near `region`, which meets its bounds, every
    /// box when the region is too large to query, appended to `out`
    /// unsorted.
    fn query(&self, region: Bounds, scratch: &mut Vec<u32>, out: &mut Vec<u32>) {
        scratch.clear();
        if self.grid.query(region, scratch) {
            out.extend(scratch.iter().map(|&i| self.base + i));
        } else {
            out.extend((0..self.data.boxes.len() as u32).map(|i| self.base + i));
        }
    }
}

/// Every block a character meets: the static boxes, ranked first by cell
/// and box, then the block bodies in allocation order; `STATICS` whether
/// there are static boxes.
struct Blocks<'s, const STATICS: bool> {
    grid: &'s LiveGrid,
    rank: &'s [u32],
    statics: &'s [StaticGrid],
    flat: &'s [BlockBox],
    extents: &'s [Bounds],
    coarse: &'s Grid,
    static_count: u32,
    order: &'s [u32],
}

impl<const STATICS: bool> Blocks<'_, STATICS> {
    /// The box of the block at `rank`.
    #[inline]
    fn at(&self, b: &Bodies, rank: u32) -> BlockBox {
        let s = self.static_count;
        if !STATICS || rank >= s {
            let slot = self.order[(rank - s) as usize] as usize;
            return (b.pos[slot], b.half[slot]);
        }
        self.flat[rank as usize]
    }

    /// Whether the block at `rank` is one-way.
    fn one_way(&self, b: &Bodies, rank: u32) -> bool {
        let s = self.static_count;
        if !STATICS || rank >= s {
            return b.one_way[self.order[(rank - s) as usize] as usize];
        }
        // The last cell starting at or before it holds it.
        let g = &self.statics[self.statics.partition_point(|g| g.base <= rank) - 1];
        g.data.boxes[(rank - g.base) as usize].one_way
    }

    /// Whether `slot`, moving along `axis`, overlaps the block at `rank`.
    #[inline]
    fn overlaps(&self, b: &Bodies, slot: usize, rank: u32, axis: usize) -> bool {
        let s = self.static_count;
        if !STATICS || rank >= s {
            b.overlap(slot, self.order[(rank - s) as usize] as usize, axis)
        } else {
            let (at, half) = &self.flat[rank as usize];
            b.overlap_at(slot, at, half, axis)
        }
    }

    /// The ranks of the blocks near `region`, every block when the region is
    /// too large to query, ascending and once each, into `out`.
    fn near(&self, b: &Bodies, region: Bounds, scratch: &mut NearScratch, out: &mut Vec<u32>) {
        if !STATICS {
            blocks_in(self.grid, self.rank, b, self.order, region, out);
            return;
        }
        out.clear();
        let NearScratch { grids, ids } = scratch;
        self.grids_meeting(region, grids);
        for &g in grids.iter() {
            self.statics[g as usize].query(region, ids, out);
        }
        out.sort_unstable();
        out.dedup();
        if self.grid.len() > 0 {
            blocks_in(self.grid, self.rank, b, self.order, region, ids);
            // The block bodies' ranks come sorted, after every static one.
            out.extend(ids.iter().map(|&r| r + self.static_count));
        }
    }

    /// The static grids whose bounds meet `region`, ascending, into `grids`.
    fn grids_meeting(&self, region: Bounds, grids: &mut Vec<u32>) {
        grids_meeting(self.statics.len(), self.extents, self.coarse, region, grids);
    }

    /// [`Bodies::step_up_box`], testing the blocks around the lifted
    /// character, every block when there are too many cells.
    fn step_up(
        &self,
        b: &mut Bodies,
        lift: &mut Vec<u32>,
        scratch: &mut NearScratch,
        slot: usize,
        other: BlockBox,
        axis: usize,
    ) -> bool {
        let grids = &mut scratch.grids;
        b.step_up_box(slot, other, axis, |b| {
            let around = bounds(b.pos[slot], b.half[slot]);
            if STATICS {
                self.grids_meeting(around, grids);
            }
            for g in grids
                .iter()
                .filter(|_| STATICS)
                .map(|&g| &self.statics[g as usize])
            {
                lift.clear();
                let hit = |i: u32| b.overlap_box(slot, self.flat[(g.base + i) as usize], axis);
                let blocked = if g.grid.query(around, lift) {
                    lift.iter().any(|&i| hit(i))
                } else {
                    (0..g.data.boxes.len() as u32).any(hit)
                };
                if blocked {
                    return true;
                }
            }
            lift.clear();
            let candidates: &[u32] = if self.grid.query(around, lift) {
                lift
            } else {
                self.order
            };
            candidates.iter().any(|&o| {
                let o = o as usize;
                b.kind[o] == BodyKind::Block && b.overlap(slot, o, axis)
            })
        })
    }
}

/// A character's step that left it as it found it: from `pos` at `vel`,
/// pushed by nothing, it ended at `pos` at `vel`, `floor` on the floor,
/// among the blocks in `region` that hashed to `near` (regridded at
/// `blocks`).
#[derive(Debug, Clone, Copy)]
struct Rest {
    id: EntityId,
    region: Bounds,
    blocks: u64,
    near: u64,
    pos: [f32; 3],
    vel: [f32; 3],
    half: [f32; 3],
    dt: f32,
    floor: bool,
}

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// The bits of a vector, for an exact comparison (`-0.0` is not `0.0`).
fn bits(v: [f32; 3]) -> [u32; 3] {
    v.map(f32::to_bits)
}

impl Broadphase {
    /// Forgets what it derived from the bodies that do not move: a block
    /// was spawned, moved or removed, or the bodies were replaced.
    fn forget_blocks(&mut self) {
        self.fresh = false;
        self.pending.clear();
    }

    /// Notes the block bodies at `slots` changed since the last step: each
    /// was spawned, moved, resized, removed or read again in another place.
    fn blocks_changed(&mut self, slots: &[u32]) {
        if !self.fresh {
            return;
        }
        self.pending.extend_from_slice(slots);
        // More than a rebuild costs: rebuild.
        if self.pending.len() > PENDING.max(self.blocks.len()) {
            self.forget_blocks();
        }
    }

    /// Ranks the live slots and, when the blocks moved or the cell size
    /// changed, regrids the blocks. The cell is the smallest power of two
    /// as wide as the widest character, so a character covers at most two
    /// cells an axis.
    fn prepare(&mut self, b: &Bodies, order: &[u32], movers: &[u32], epoch: u64) {
        // The ranks hold while the order does.
        if self.ranked != Some(epoch) || self.rank.len() < b.slots() {
            self.rank.resize(b.slots(), 0);
            for (i, &slot) in order.iter().enumerate() {
                self.rank[slot as usize] = i as u32;
            }
            self.ranked = Some(epoch);
        }
        let mut widest: f32 = 0.0;
        for &slot in movers {
            let slot = slot as usize;
            if b.kind[slot] == BodyKind::Character {
                widest = b.half[slot].iter().fold(widest, |w, &h| w.max(2.0 * h));
            }
        }
        let cell = if widest.is_finite() {
            widest.clamp(MIN_CELL, 4096.0).log2().ceil().exp2()
        } else {
            4096.0
        };
        self.rest.resize(b.slots(), None);
        if self.fresh && self.cell == cell {
            if self.pending.is_empty() {
                return;
            }
            // The changed blocks leave and enter again where they are now;
            // a rest among them looks again.
            let mut pending = core::mem::take(&mut self.pending);
            pending.sort_unstable();
            pending.dedup();
            self.blocks_gen += 1;
            for &slot in &pending {
                let s = slot as usize;
                if let Some(was) = self.blocks.remove(slot) {
                    self.changes.note(self.blocks_gen, was);
                }
                if s < b.slots() && b.alive[s] && b.kind[s] == BodyKind::Block {
                    let now = bounds(b.pos[s], b.half[s]);
                    self.blocks.insert(slot, now);
                    self.changes.note(self.blocks_gen, now);
                }
            }
            pending.clear();
            self.pending = pending;
            return;
        }
        // Other blocks: a rest checks those around it again.
        self.forget_changes();
        self.pending.clear();
        self.cell = cell;
        let blocks = order
            .iter()
            .filter(|&&slot| b.kind[slot as usize] == BodyKind::Block)
            .map(|&slot| (slot, bounds(b.pos[slot as usize], b.half[slot as usize])));
        self.blocks.rebuild(cell, blocks);
        self.fresh = true;
    }

    /// A new generation of the blocks that keeps no change before it: every
    /// rest looks again at its blocks.
    fn forget_changes(&mut self) {
        self.blocks_gen += 1;
        self.changes.forget(self.blocks_gen);
    }

    /// Grids the movers where they stand, unless the grid holds the same
    /// movers and none moved to other cells: the contacts are a set, so the
    /// grid's order does not matter. Whether none moved or changed kind at
    /// all, so the contacts last found among them stand. A body that joins
    /// or leaves, however far, regrids the movers but disturbs no rest.
    fn regrid_movers(&mut self, b: &Bodies, movers: &[u32]) -> bool {
        self.low.resize(b.slots(), [0; 3]);
        self.high.resize(b.slots(), [0; 3]);
        self.placed.resize(b.slots(), [0; 7]);
        self.in_grid.resize(b.slots(), 0);
        let gridded = self.gridded == Some(self.cell.to_bits()) && self.grid_len == movers.len();
        let (mut same, mut still) = (gridded, gridded);
        let inv = 1.0 / self.cell;
        for &slot in movers {
            let s = slot as usize;
            let [p, h] = [bits(b.pos[s]), bits(b.half[s])];
            let placed = [p[0], p[1], p[2], h[0], h[1], h[2], b.kind[s] as u32];
            same &= self.in_grid[s] == self.grid_gen;
            still &= self.placed[s] == placed;
            self.placed[s] = placed;
            let (lo, hi) = bounds(b.pos[s], b.half[s]);
            let (lo, hi) = (cell_at(inv, lo), cell_at(inv, hi));
            same &= self.low[s] == lo && self.high[s] == hi;
            self.low[s] = lo;
            self.high[s] = hi;
        }
        if same {
            return still;
        }
        self.movers.clear(self.cell);
        self.grid_gen = self.grid_gen.wrapping_add(1).max(1);
        for &slot in movers {
            let s = slot as usize;
            self.movers.insert(slot, bounds(b.pos[s], b.half[s]));
            self.in_grid[s] = self.grid_gen;
        }
        self.movers.finish();
        self.gridded = Some(self.cell.to_bits());
        self.grid_len = movers.len();
        false
    }

    /// Whether the blocks around a rest are those it was recorded among: at
    /// once if none was regridded since, else by looking again.
    fn same_blocks<const STATICS: bool>(
        &mut self,
        b: &Bodies,
        order: &[u32],
        slot: usize,
        r: &Rest,
    ) -> bool {
        if r.blocks == self.blocks_gen {
            return true;
        }
        if !self.changes.none_since(r.blocks, r.region) {
            self.blocks_near::<STATICS>(b, order, r.region);
            if self.near_hash(b, order) != r.near {
                return false;
            }
        }
        if let Some(rest) = &mut self.rest[slot] {
            rest.blocks = self.blocks_gen;
        }
        true
    }

    /// The ranks of the blocks near `region`, every block when the region is
    /// too large to query, ascending and once each, into `found`.
    fn blocks_near<const STATICS: bool>(&mut self, b: &Bodies, order: &[u32], region: Bounds) {
        let all = Blocks::<STATICS> {
            grid: &self.blocks,
            rank: &self.rank,
            statics: &self.statics,
            flat: &self.flat,
            extents: &self.extents,
            coarse: &self.coarse,
            static_count: self.static_count,
            order,
        };
        all.near(b, region, &mut self.scratch, &mut self.found);
    }

    /// A hash of the blocks at the ranks in `found`, in their order: which
    /// they are, where and how large, what a rest among them depends on.
    fn near_hash(&self, b: &Bodies, order: &[u32]) -> u64 {
        let mut h = FNV_OFFSET;
        let mut mix = |v: u64| h = (h ^ v).wrapping_mul(FNV_PRIME);
        let s = self.static_count;
        for &rank in &self.found {
            let (at, half) = if rank < s {
                // A static box is its box, wherever its rank: the cells
                // before it come and go.
                mix(u64::MAX);
                self.flat[rank as usize]
            } else {
                let slot = order[(rank - s) as usize] as usize;
                let id = b.ids[slot];
                mix(u64::from(id.index()) | (u64::from(id.generation()) << 32));
                (b.pos[slot], b.half[slot])
            };
            for v in bits(at).into_iter().chain(bits(half)) {
                mix(u64::from(v));
            }
        }
        h
    }

    /// Grids the resident static cells at the step's cell size: a cell kept
    /// resident keeps its grid, one that arrives is gridded, one that left
    /// is dropped. A change makes every rest look again at its blocks.
    fn prepare_statics(&mut self, statics: &[ResidentStatic], epoch: u64) {
        if self.statics_epoch == Some(epoch) && self.statics_cell == self.cell {
            return;
        }
        self.ground.clear();
        self.ground.extend(
            statics
                .iter()
                .filter(|r| !r.data.terrain.is_empty())
                .map(|r| r.data.clone()),
        );
        let cell = self.cell;
        let regrid = self.statics_cell != cell;
        self.statics_epoch = Some(epoch);
        self.statics_cell = cell;
        if regrid {
            self.forget_changes();
        } else {
            self.blocks_gen += 1;
        }
        // The same cells: only the boxes removed since are copied anew.
        let same_cells = !regrid
            && self.statics.len() == statics.len()
            && self
                .statics
                .iter()
                .zip(statics)
                .all(|(g, r)| Arc::ptr_eq(&g.data, &r.data));
        if same_cells {
            for (g, r) in self.statics.iter_mut().zip(statics) {
                if !g.removed.same(&r.removed) {
                    self.changes.note(self.blocks_gen, g.bounds);
                    g.set_removed(&r.removed);
                    let at = g.base as usize;
                    self.flat[at..at + g.flat.len()].copy_from_slice(&g.flat);
                }
            }
            return;
        }
        // Cells kept keep their grids and boxes, in the new places; a cell
        // that came or went, or whose removed boxes changed, is a change
        // where it is.
        // Two cells alike share their data.
        let mut old: BTreeMap<usize, Vec<StaticGrid>> = BTreeMap::new();
        for g in core::mem::take(&mut self.statics) {
            old.entry(Arc::as_ptr(&g.data) as usize)
                .or_default()
                .push(g);
        }
        let mut base = 0;
        self.flat.clear();
        for r in statics {
            let kept = if regrid {
                None
            } else {
                old.get_mut(&(Arc::as_ptr(&r.data) as usize))
                    .and_then(Vec::pop)
            };
            let mut g = match kept {
                Some(mut g) => {
                    if !g.removed.same(&r.removed) {
                        self.changes.note(self.blocks_gen, g.bounds);
                        g.set_removed(&r.removed);
                    }
                    g
                }
                None => {
                    let mut g = StaticGrid::new(r.data.clone(), cell);
                    g.set_removed(&r.removed);
                    self.changes.note(self.blocks_gen, g.bounds);
                    g
                }
            };
            g.base = base;
            base += r.data.boxes.len() as u32;
            self.flat.extend_from_slice(&g.flat);
            self.statics.push(g);
        }
        for g in old.values().flatten() {
            self.changes.note(self.blocks_gen, g.bounds);
        }
        self.static_count = base;
        self.extents.clear();
        self.extents.extend(self.statics.iter().map(|g| g.bounds));
        self.coarse.clear(COARSE);
        if self.statics.len() > LINEAR {
            for (i, g) in self.statics.iter().enumerate() {
                if !g.data.boxes.is_empty() {
                    self.coarse.insert(i as u32, g.bounds);
                }
            }
        }
        self.coarse.finish();
    }
}

/// How steep a slope of terrain a character walks up: a rise of this much a
/// metre across, about 50°.
const MAX_SLOPE: f32 = 1.2;

/// Stands body `slot`, which moved from `from`, on the terrain of `ground`
/// under it: one sunk into it rises to its surface, comes to rest on it and
/// is on the floor. A character does not climb a rise past a step and
/// [`MAX_SLOPE`] of its move across, staying where it was across instead;
/// walking down, it keeps to the surface as far as the slope falls.
fn stand_on_ground(
    ground: &[Arc<StaticCell>],
    b: &mut Bodies,
    slot: usize,
    from: [f32; 3],
    walks: bool,
) {
    let half = b.half[slot];
    let under = |p: [f32; 3]| {
        let (lo, hi) = (
            [p[0] - half[0], p[2] - half[2]],
            [p[0] + half[0], p[2] + half[2]],
        );
        ground
            .iter()
            .filter_map(|c| c.ground_over(lo, hi))
            .reduce(f32::max)
    };
    let Some(mut top) = under(b.pos[slot]) else {
        return;
    };
    let p = b.pos[slot];
    let run = ((p[0] - from[0]).powi(2) + (p[2] - from[2]).powi(2)).sqrt();
    if walks {
        let rise = top - (from[1] - half[1]);
        if rise > STEP_UP.min(half[1]) + run * MAX_SLOPE {
            b.pos[slot][0] = from[0];
            b.pos[slot][2] = from[2];
            match under(b.pos[slot]) {
                Some(t) => top = t,
                None => return,
            }
        }
    }
    let feet = b.pos[slot][1] - half[1];
    // Above the surface it falls, but for a character walking down it.
    let follows = walks && b.vel[slot][1] <= 0.0 && feet - top <= run * MAX_SLOPE + SKIN;
    if feet > top && !follows {
        return;
    }
    b.pos[slot][1] = top + half[1];
    if b.vel[slot][1] < 0.0 {
        b.vel[slot][1] = 0.0;
    }
    b.floor[slot] = true;
}

/// Stands body `slot`, which moved from `from`, on voxel terrain `field`
/// as [`stand_on_ground`] stands it on a terrain's heights (its floor the
/// highest of the surface under its middle and its foot's corners), then
/// pushes it out of the walls its sides sink into, across, and stops its
/// speed into them.
fn stand_on_voxels(field: &VoxelField, b: &mut Bodies, slot: usize, from: [f32; 3], walks: bool) {
    let half = b.half[slot];
    let cell = field.cell();
    // The floor under `(x, z)` from height `y` down to `low`: the field
    // stepped along the upright to where it reads nothing (up, out of the
    // solid), facing up there.
    let floor_at = |x: f32, z: f32, y: f32, low: f32| -> Option<f32> {
        let mut h = y;
        for _ in 0..12 {
            let d = field.distance([x, h, z]);
            if d.abs() < 1e-3 * cell {
                break;
            }
            h -= d;
            if h < low {
                return None;
            }
        }
        let p = [x, h, z];
        (field.distance(p).abs() < 0.05 * cell && field.normal(p)[1] > 0.0).then_some(h)
    };
    let under = |p: [f32; 3], low: f32| {
        let (ix, iz) = (half[0] * 0.9, half[2] * 0.9);
        [(0.0, 0.0), (-ix, -iz), (ix, -iz), (-ix, iz), (ix, iz)]
            .into_iter()
            .filter_map(|(dx, dz)| floor_at(p[0] + dx, p[2] + dz, p[1], low))
            .reduce(f32::max)
    };
    let p = b.pos[slot];
    let run =
        libm::sqrtf((p[0] - from[0]) * (p[0] - from[0]) + (p[2] - from[2]) * (p[2] - from[2]));
    let reach = run * MAX_SLOPE + SKIN;
    let low = |p: [f32; 3]| p[1] - half[1] - reach - cell;
    if let Some(mut top) = under(p, low(p)) {
        let mut stands = true;
        if walks {
            let rise = top - (from[1] - half[1]);
            if rise > STEP_UP.min(half[1]) + run * MAX_SLOPE {
                b.pos[slot][0] = from[0];
                b.pos[slot][2] = from[2];
                match under(b.pos[slot], low(b.pos[slot])) {
                    Some(t) => top = t,
                    None => stands = false,
                }
            }
        }
        let feet = b.pos[slot][1] - half[1];
        // Above the surface it falls, but for a character walking down it.
        let follows = walks && b.vel[slot][1] <= 0.0 && feet - top <= reach;
        if stands && (feet <= top || follows) {
            b.pos[slot][1] = top + half[1];
            if b.vel[slot][1] < 0.0 {
                b.vel[slot][1] = 0.0;
            }
            b.floor[slot] = true;
        }
    }
    // Its sides, above what it may step over, out of the walls.
    let p = b.pos[slot];
    let above = (p[1] - half[1] + STEP_UP.min(half[1]) + SKIN).min(p[1] + half[1]);
    for y in [above, p[1] + half[1] * 0.9] {
        for (dx, dz) in [
            (half[0], 0.0),
            (-half[0], 0.0),
            (0.0, half[2]),
            (0.0, -half[2]),
        ] {
            let q = [b.pos[slot][0] + dx, y, b.pos[slot][2] + dz];
            let d = field.distance(q);
            if d >= 0.0 {
                continue;
            }
            let n = field.normal(q);
            let l = libm::sqrtf(n[0] * n[0] + n[2] * n[2]);
            if l < 1e-6 {
                continue;
            }
            let (nx, nz) = (n[0] / l, n[2] / l);
            b.pos[slot][0] -= nx * d;
            b.pos[slot][2] -= nz * d;
            let into = b.vel[slot][0] * nx + b.vel[slot][2] * nz;
            if into < 0.0 {
                b.vel[slot][0] -= nx * into;
                b.vel[slot][2] -= nz * into;
            }
        }
    }
}

/// The static grids of the `statics` with bounds `extents`, gridded at
/// [`COARSE`] metres in `coarse` past [`LINEAR`], whose bounds meet `region`,
/// ascending, into `grids`.
fn grids_meeting(
    statics: usize,
    extents: &[Bounds],
    coarse: &Grid,
    region: Bounds,
    grids: &mut Vec<u32>,
) {
    grids.clear();
    let (lo, hi) = region;
    let meets = |e: &Bounds| (0..3).all(|k| lo[k] <= e.1[k] && e.0[k] <= hi[k]);
    if statics <= LINEAR {
        let hits = extents.iter().enumerate().filter(|(_, e)| meets(e));
        grids.extend(hits.map(|(i, _)| i as u32));
    } else {
        if !coarse.query(region, grids) {
            grids.clear();
            grids.extend(0..statics as u32);
        }
        grids.sort_unstable();
        grids.dedup();
        grids.retain(|&g| meets(&extents[g as usize]));
    }
}

/// A removed static box: no box overlaps it.
const REMOVED: BlockBox = ([0.0; 3], [f32::NEG_INFINITY; 3]);

/// The ranks of the blocks of `blocks` near `region`, every block when the
/// region is too large to query, ascending and once each, into `out`.
fn blocks_in(
    blocks: &LiveGrid,
    rank: &[u32],
    b: &Bodies,
    order: &[u32],
    region: Bounds,
    out: &mut Vec<u32>,
) {
    out.clear();
    if blocks.query(region, out) {
        for slot in out.iter_mut() {
            *slot = rank[*slot as usize];
        }
    } else {
        let all = order
            .iter()
            .enumerate()
            .filter(|&(_, &s)| b.kind[s as usize] == BodyKind::Block);
        out.extend(all.map(|(i, _)| i as u32));
    }
    out.sort_unstable();
    out.dedup();
}
