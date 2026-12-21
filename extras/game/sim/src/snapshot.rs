//! Game snapshots: the world's revision, the random state and the
//! Simulation state of every system at a tick boundary.
//!
//! A [`GameSnapshot`] holds a revision of the store, which shares every page
//! with the world until one of them writes it, and the states' values, which
//! are immutable and shared, so taking one in memory (for rollback or rewind
//! debugging) copies no state, only references. [`GameSnapshot::encode`]
//! writes it as a canonical Ende blob (the store's canonical encoding, the
//! physics engine's own state, systems and states in stable-identity order,
//! floats by their bits) for saves, tapes and snapshot hashes. A snapshot of
//! an engine that cannot save its state is degraded: it restores the bodies,
//! and the engine starts afresh over them.

use alloc::borrow::Cow;
use alloc::boxed::Box;
use alloc::collections::BTreeSet;
use alloc::rc::Rc;
use alloc::vec::Vec;

use viso_ende::{Decode, DecodeError, Decoder, Encode, Encoder, ProtocolTag};

use super::physics::{EngineBlob, HeldPhysics};
use super::storage::{ComponentId, RegionGrid, Segment, Store, engine_key, segments};
use alloc::sync::Arc;

use viso_behavior::StableId;
use viso_behavior::Value;
use viso_behavior::codec::{
    malformed, read_list, read_stable_id, read_value, write_list, write_stable_id, write_value,
};

/// The Simulation state of a game at a tick boundary.
///
/// Systems and their states are keyed by stable identity, each state with
/// the hash of its type's schema, so a snapshot taken by one build restores
/// into another that kept them, as across a logic-only reload. The world and
/// the random state restore whole.
#[derive(Clone)]
pub struct GameSnapshot {
    pub(super) build: u64,
    pub(super) tick: u64,
    pub(super) rng: u64,
    /// The world's revision.
    pub(super) world: Store,
    /// The revision's encoding when the snapshot was decoded: what restores
    /// into a live world, by name, with the resources only its build knows.
    pub(super) blob: Option<Rc<[u8]>>,
    /// What the physics engine keeps between steps; `None` when it cannot
    /// save it, which makes the snapshot degraded.
    pub(super) physics: Option<EngineState>,
    pub(super) systems: Box<[SystemState]>,
    /// The data of the static cells resident in the revision, which the
    /// world keeps while the snapshot holds it; empty when decoded, whose
    /// cells the host or a streaming level provides.
    /// The resident static cells' data, by content hash.
    pub(super) statics: Vec<(u64, alloc::sync::Arc<crate::level::StaticCell>)>,
}

impl core::fmt::Debug for GameSnapshot {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("GameSnapshot")
            .field("build", &self.build)
            .field("tick", &self.tick)
            .field("rng", &self.rng)
            .field("entities", &self.world.len())
            .field("states", &self.states())
            .finish_non_exhaustive()
    }
}

/// Two snapshots are equal when their blobs are: the same build, tick,
/// random state, world and states, bit for bit.
impl PartialEq for GameSnapshot {
    fn eq(&self, other: &GameSnapshot) -> bool {
        self.build == other.build
            && self.tick == other.tick
            && self.rng == other.rng
            && self.physics == other.physics
            && self.systems == other.systems
            && self.world_bytes() == other.world_bytes()
    }
}

/// What a snapshot keeps of the physics engine: the bytes it saved, or its
/// state held in memory, encoded only when the snapshot is.
#[derive(Clone)]
pub(super) enum EngineState {
    /// The bytes, and the blobs they name by ascending hash.
    Bytes(Rc<Vec<u8>>, Rc<[EngineBlob]>),
    Held(Rc<dyn HeldPhysics>),
}

impl EngineState {
    /// Its bytes: a held state encoded.
    pub(super) fn bytes(&self) -> Cow<'_, [u8]> {
        match self {
            EngineState::Bytes(bytes, _) => Cow::Borrowed(bytes),
            EngineState::Held(held) => {
                let mut out = Vec::new();
                held.encode(&mut out);
                Cow::Owned(out)
            }
        }
    }

    /// Its bytes and the blobs they name: a held state encoded.
    pub(super) fn encoded(&self) -> (Cow<'_, [u8]>, Cow<'_, [EngineBlob]>) {
        match self {
            EngineState::Bytes(bytes, blobs) => (Cow::Borrowed(bytes), Cow::Borrowed(blobs)),
            EngineState::Held(held) => {
                let (mut out, mut blobs) = (Vec::new(), Vec::new());
                held.encode_with(&mut out, &mut blobs);
                (Cow::Owned(out), Cow::Owned(blobs))
            }
        }
    }
}

/// Writes the blobs an engine state names: `held`, their bytes too, for an
/// encoding that reads alone; else their hashes, for a peer that keeps the
/// blobs.
fn write_blobs(enc: &mut Encoder, blobs: &[EngineBlob], held: bool) {
    enc.write_varint(blobs.len() as u64);
    enc.write_bool(held);
    for b in blobs {
        enc.write_u64(b.hash);
        if held {
            enc.write_bytes(&b.bytes);
        }
    }
}

/// Reads what [`write_blobs`] wrote, a blob only named found by `resolve`.
fn read_blobs(
    dec: &mut Decoder<'_>,
    resolve: &mut dyn FnMut(u64) -> Option<Arc<[u8]>>,
) -> Result<Vec<EngineBlob>, DecodeError> {
    let count = usize::try_from(dec.read_varint()?).map_err(|_| malformed(dec))?;
    let held = dec.read_bool()?;
    let mut blobs = Vec::with_capacity(count.min(dec.remaining() / 8));
    for _ in 0..count {
        let hash = dec.read_u64()?;
        let bytes = match held {
            true => Arc::from(dec.read_bytes()?),
            false => resolve(hash).ok_or_else(|| malformed(dec))?,
        };
        if blobs.last().is_some_and(|b: &EngineBlob| b.hash >= hash) {
            return Err(malformed(dec));
        }
        blobs.push(EngineBlob { hash, bytes });
    }
    Ok(blobs)
}

impl EngineState {
    /// Whether it is `other`'s, shared.
    pub(super) fn shares(&self, other: &EngineState) -> bool {
        match (self, other) {
            (EngineState::Bytes(a, _), EngineState::Bytes(b, _)) => Rc::ptr_eq(a, b),
            (EngineState::Held(a), EngineState::Held(b)) => Rc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// The bytes of memory it holds.
    pub(super) fn size(&self) -> usize {
        match self {
            EngineState::Bytes(bytes, _) => bytes.len(),
            EngineState::Held(held) => held.size(),
        }
    }
}

impl PartialEq for EngineState {
    fn eq(&self, other: &EngineState) -> bool {
        match (self, other) {
            _ if self.shares(other) => true,
            _ => self.bytes() == other.bytes(),
        }
    }
}

/// One system's Simulation states, by ascending identity.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SystemState {
    pub(super) id: StableId,
    pub(super) states: Box<[(StableId, u64, Value)]>,
}

/// What [`Scheduler::restore`](super::Scheduler::restore) did with a
/// snapshot's states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Restored {
    /// Simulation states set from the snapshot.
    pub states: u32,
    /// Simulation states the snapshot holds under another schema, which kept
    /// their current value.
    pub mismatched: u32,
    /// Simulation states the snapshot does not hold, which kept their current
    /// value.
    pub missing: u32,
    /// `@local` states a reload carried; a restore keeps them all.
    pub locals: u32,
    /// Whether the physics engine's state was not restored, the snapshot
    /// being degraded or the state not loading: the engine started afresh
    /// over the restored bodies, so the ticks that follow may differ from
    /// the run the snapshot was taken in.
    pub degraded: bool,
}

/// The tag a snapshot blob starts with after its protocol header.
const MAGIC: [u8; 4] = *b"GSN5";

impl GameSnapshot {
    /// A hash of the build that took it.
    pub fn build(&self) -> u64 {
        self.build
    }

    /// The tick it was taken before.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// The state of its random source.
    pub fn rng_state(&self) -> u64 {
        self.rng
    }

    /// The number of live entities in its world.
    pub fn entities(&self) -> usize {
        self.world.len()
    }

    /// Whether it lacks the physics engine's state, the engine being one that
    /// cannot save it: restoring it is then only approximate.
    pub fn degraded(&self) -> bool {
        self.physics.is_none()
    }

    /// The physics engine's saved state, `None` when it cannot save it.
    pub fn physics(&self) -> Option<Cow<'_, [u8]>> {
        self.physics.as_ref().map(EngineState::bytes)
    }

    /// The blobs the engine's saved state names, by ascending hash
    /// ([`Physics::load_with`](super::physics::Physics::load_with)).
    pub fn physics_blobs(&self) -> Vec<EngineBlob> {
        self.physics
            .as_ref()
            .map(|p| p.encoded().1.into_owned())
            .unwrap_or_default()
    }

    /// Its world's revision.
    pub fn store(&self) -> &Store {
        &self.world
    }

    /// The world's canonical encoding.
    pub(super) fn world_bytes(&self) -> Rc<[u8]> {
        match &self.blob {
            Some(blob) => blob.clone(),
            None => self.world.encode().into(),
        }
    }

    /// The number of Simulation states it holds.
    pub fn states(&self) -> usize {
        self.systems.iter().map(|s| s.states.len()).sum()
    }

    /// The snapshot as a canonical blob [`GameSnapshot::decode`] reads back.
    pub fn encode(&self) -> Vec<u8> {
        let mut enc = Encoder::new();
        ProtocolTag::current().encode(&mut enc);
        enc.write_raw(&MAGIC);
        enc.write_u64(self.build);
        enc.write_varint(self.tick);
        enc.write_u64(self.rng);
        enc.write_bytes(&self.world_bytes());
        self.write_rest(&mut enc, true);
        enc.into_bytes()
    }

    /// Encodes a held engine state into bytes it keeps: what every copy
    /// taken after shares, so encoding them encodes the engine's state no
    /// more. The state it held, which cutting it to a client's bodies
    /// starts from.
    pub(crate) fn settle_physics(&mut self) -> Option<Rc<dyn HeldPhysics>> {
        let Some(EngineState::Held(held)) = &self.physics else {
            return None;
        };
        let held = held.clone();
        let (mut out, mut blobs) = (Vec::new(), Vec::new());
        held.encode_with(&mut out, &mut blobs);
        self.physics = Some(EngineState::Bytes(Rc::new(out), blobs.into()));
        Some(held)
    }

    /// The regions it holds rows or static cells in.
    pub(crate) fn regions(&self) -> BTreeSet<u32> {
        let mut regions: BTreeSet<u32> = self.world.regions_with_rows().collect();
        if let Some(statics) = self.world.resource::<crate::world::StaticCells>() {
            regions.extend(
                statics
                    .cells()
                    .iter()
                    .filter_map(|c| c.cell.map(|(x, z)| RegionGrid::region(x, z))),
            );
        }
        regions
    }

    /// About the bytes the rows of `region` encode to.
    pub(crate) fn region_bytes(&self, region: u32) -> usize {
        self.world.region_bytes(region)
    }

    /// Takes `component` off its rows in every region `strip` names.
    pub(crate) fn strip(&mut self, component: ComponentId, strip: &dyn Fn(u32) -> bool) {
        self.world.strip_component(component, strip);
    }

    /// Empties `component`'s field `field` on its rows in every region
    /// `strip` names; false when it has no such field.
    pub(crate) fn clear_field(
        &mut self,
        component: ComponentId,
        field: &str,
        strip: &dyn Fn(u32) -> bool,
    ) -> bool {
        self.world.clear_field(component, field, strip)
    }

    /// Puts back `old`'s records on the rows in every region `stale` names
    /// that it holds too: those regions' values as `old` had them.
    pub(crate) fn keep_values_from(&mut self, old: &GameSnapshot, stale: &dyn Fn(u32) -> bool) {
        self.world.keep_values_from(&old.world, stale);
    }

    /// Keeps only the regions `keep` keeps (and the global one, which it
    /// always does): the others' rows taken out, their static cells and
    /// removal masks dropped, and the engine's state cut to the bodies left.
    /// The regions kept.
    /// The engine's state is cut from `held` where it is the state held
    /// before it was encoded ([`settle_physics`](Self::settle_physics)).
    pub(crate) fn keep_regions(
        &mut self,
        keep: impl Fn(u32) -> bool,
        engine: &dyn super::physics::Physics,
        held: Option<&dyn HeldPhysics>,
    ) -> BTreeSet<u32> {
        let mut kept = BTreeSet::new();
        let mut dropped = false;
        for region in self.regions() {
            if keep(region) {
                kept.insert(region);
                continue;
            }
            dropped = true;
            if self.world.regions_with_rows().any(|r| r == region) {
                drop(self.world.take_rows(Some(region)));
            }
        }
        if !dropped {
            return kept;
        }
        if let Some(statics) = self.world.resource_mut::<crate::world::StaticCells>() {
            statics.0.retain(|c| match c.cell {
                None => true,
                Some((x, z)) => kept.contains(&RegionGrid::region(x, z)),
            });
        }
        // The engine's state keeps the bodies of the rows kept alone: none
        // of what the client is not sent reaches it there.
        if let Some(state) = &self.physics {
            let world = &self.world;
            let keep = |id| world.contains(id);
            let only = match held {
                Some(held) => engine.only_held(held, &keep),
                None => engine.only(&state.bytes(), &keep),
            };
            self.physics = only.map(|bytes| {
                let mut blobs = Vec::new();
                engine.blobs_of(&bytes, &mut blobs);
                EngineState::Bytes(Rc::new(bytes), blobs.into())
            });
        }
        kept
    }

    /// [`encode`](Self::encode), cut into the [`Segment`]s its world's
    /// pages, the records of the engine's state `engine` cuts it into
    /// ([`Physics::cuts`](super::physics::Physics::cuts)) and the bytes
    /// about them make: what a delta against an earlier one lines up by.
    /// The engine's blobs are only named, so the bytes read back through
    /// [`decode_with`](Self::decode_with) given them; they come back
    /// beside the bytes, by ascending hash.
    pub fn encode_segments(
        &self,
        engine: &dyn super::physics::Physics,
    ) -> (Vec<u8>, Vec<Segment>, Rc<[EngineBlob]>) {
        let (world, mut pages) = match &self.blob {
            Some(blob) => (blob.to_vec(), Vec::new()),
            None => self.world.encode_pages(),
        };
        let physics = self.physics.as_ref().map(|p| match p {
            EngineState::Bytes(bytes, blobs) => (Cow::Borrowed(&bytes[..]), blobs.clone()),
            EngineState::Held(_) => {
                let (bytes, blobs) = p.encoded();
                (bytes, Rc::from(blobs.into_owned()))
            }
        });
        // Room for it all at once: the world and the engine's state are
        // most of it.
        let room = world.len() + physics.as_ref().map_or(0, |p| p.0.len() + p.1.len() * 8) + 4096;
        let mut enc = Encoder::with_capacity(room);
        ProtocolTag::current().encode(&mut enc);
        enc.write_raw(&MAGIC);
        enc.write_u64(self.build);
        enc.write_varint(self.tick);
        enc.write_u64(self.rng);
        enc.write_varint(world.len() as u64);
        let at = enc.len() as u32;
        enc.write_raw(&world);
        for p in &mut pages {
            p.at += at;
        }
        enc.write_bool(physics.is_some());
        if let Some((bytes, blobs)) = &physics {
            enc.write_varint(bytes.len() as u64);
            let at = enc.len() as u32;
            enc.write_raw(bytes);
            // The engine's records, each a page of its own.
            engine.cuts(bytes, &mut |key, start, len| {
                pages.push(Segment {
                    key: engine_key(key),
                    at: at + start,
                    len,
                });
            });
            write_blobs(&mut enc, blobs, false);
        }
        self.write_systems(&mut enc);
        let bytes = enc.into_bytes();
        let cut = segments(&pages, bytes.len());
        let blobs = physics.map_or_else(|| Rc::from([]), |p| p.1);
        (bytes, cut, blobs)
    }

    /// Reads a blob [`GameSnapshot::encode`] wrote.
    ///
    /// # Errors
    ///
    /// A [`DecodeError`] when the bytes are malformed, from another wire
    /// version, or not a snapshot.
    pub fn decode(bytes: &[u8]) -> Result<GameSnapshot, DecodeError> {
        GameSnapshot::decode_with(bytes, &mut |_| None)
    }

    /// [`decode`](Self::decode), the engine's blobs that the bytes only name
    /// found by `resolve`, from their hashes.
    ///
    /// # Errors
    ///
    /// As [`decode`](Self::decode)'s; a blob named that `resolve` lacks.
    pub fn decode_with(
        bytes: &[u8],
        resolve: &mut dyn FnMut(u64) -> Option<Arc<[u8]>>,
    ) -> Result<GameSnapshot, DecodeError> {
        let mut dec = Decoder::new(bytes);
        let offset = dec.position();
        if !ProtocolTag::decode(&mut dec)?.is_compatible() || dec.read_raw(MAGIC.len())? != MAGIC {
            return Err(DecodeError::Malformed { offset });
        }
        let build = dec.read_u64()?;
        let tick = dec.read_varint()?;
        let rng = dec.read_u64()?;
        let blob: Rc<[u8]> = Rc::from(dec.read_bytes()?);
        let (like, _) = super::world::fresh_store();
        let world = Store::adopt(&like, &blob)?;
        let physics = if dec.read_bool()? {
            let bytes = dec.read_bytes()?.to_vec();
            let blobs = read_blobs(&mut dec, resolve)?;
            Some(EngineState::Bytes(Rc::new(bytes), blobs.into()))
        } else {
            None
        };
        let systems = read_list(&mut dec, |dec| {
            let id = read_stable_id(dec)?;
            let states = read_list(dec, |dec| {
                Ok((read_stable_id(dec)?, dec.read_u64()?, read_value(dec)?))
            })?;
            if states.windows(2).any(|w| w[0].0 >= w[1].0) {
                return Err(malformed(dec));
            }
            Ok(SystemState {
                id,
                states: states.into(),
            })
        })?;
        if systems.windows(2).any(|w| w[0].id >= w[1].id) {
            return Err(malformed(&dec));
        }
        dec.finish()?;
        Ok(GameSnapshot {
            build,
            tick,
            rng,
            world,
            blob: Some(blob),
            physics,
            systems: systems.into(),
            statics: Vec::new(),
        })
    }

    /// The snapshot hash, a content hash: the world's ([`Store::hash`],
    /// whose pages cache theirs, so after a tick only the pages it wrote are
    /// hashed again) with the tick, random state, engine state and
    /// Simulation states. It leaves out the build and every stamp: two runs
    /// agree on it exactly when their worlds, random states and Simulation
    /// states hold the same content, and a change to the module's encoding
    /// moves it not. A snapshot checks its build on its own.
    pub fn hash(&self) -> u64 {
        self.hash_with(&mut Encoder::new(), &mut Vec::new())
    }

    /// [`hash`](Self::hash), writing into `enc`, which it clears, and hashing
    /// pages through `scratch`: a caller
    /// hashing often keeps one and allocates nothing once it is large enough.
    pub fn hash_with(&self, enc: &mut Encoder, scratch: &mut Vec<u8>) -> u64 {
        enc.clear();
        enc.write_raw(&MAGIC);
        enc.write_varint(self.tick);
        enc.write_u64(self.rng);
        enc.write_u64(self.world.hash_with(scratch));
        self.write_rest(enc, false);
        viso_ende::content_hash(enc.as_bytes())
    }

    /// The snapshot hash with the build and the world's stamps
    /// ([`Store::full_hash`]): where two runs' snapshot hashes agree and
    /// their next ticks part, this finds the stamp that differed. For tools.
    pub fn full_hash(&self) -> u64 {
        let mut enc = Encoder::new();
        enc.write_u64(self.hash());
        enc.write_u64(self.build);
        enc.write_u64(self.world.full_hash());
        viso_ende::content_hash(enc.as_bytes())
    }

    /// The engine state, its blobs `held`, and the Simulation states, as
    /// the blob ends; not `held`, for the hash, the blobs' hashes alone, and
    /// nothing of them for an engine state naming none, so a state with no
    /// blobs hashes as one before blobs did.
    fn write_rest(&self, enc: &mut Encoder, held: bool) {
        enc.write_bool(self.physics.is_some());
        if let Some(physics) = &self.physics {
            let (bytes, blobs) = physics.encoded();
            enc.write_bytes(&bytes);
            if held || !blobs.is_empty() {
                write_blobs(enc, &blobs, held);
            }
        }
        self.write_systems(enc);
    }

    fn write_systems(&self, enc: &mut Encoder) {
        write_list(enc, &self.systems, |enc, system| {
            write_stable_id(enc, system.id);
            write_list(enc, &system.states, |enc, (id, schema, value)| {
                write_stable_id(enc, *id);
                enc.write_u64(*schema);
                debug_assert!(
                    !matches!(value, Value::Handle(_) | Value::Closure(_)),
                    "a Simulation state holds plain data"
                );
                write_value(enc, value);
            });
        });
    }
}
