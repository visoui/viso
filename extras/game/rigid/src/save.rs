//! The bytes of a [`Rigid`] server: its Box3D world's snapshot image, the
//! geometry its shapes share and what it knows of the game's entities and
//! static cells, cut into records each keyed by what it holds (a body, a
//! shape, a contact, a tree node, a geometry, an entity's entry), so two
//! states line up and differ record by record. A world loaded from them
//! steps on bit for bit as the saved one.
//!
//! A record is its length, doubled, with the low bit set when its key
//! follows (a varint each); a clear bit keys it one past the record
//! before. Then its bytes.

use std::sync::{Arc, Mutex, PoisonError};
use viso_box3d::body::{body_get_shape_count, body_get_shapes, body_set_user_data, destroy_body};
use viso_box3d::id::{BodyId, JointId, ShapeId};
use viso_box3d::joint::destroy_joint;
use viso_box3d::physics_world::World;
use viso_box3d::physics_world::joint_is_valid;

use viso_box3d::recording::{GeometryCache, GeometryEntry, RecBuffer, Recording};
use viso_box3d::recording::{geometry_kind_from_u8, hash64_blob};
use viso_box3d::recording_replay::{RecReader, RegistrySlot, decode_geometry};
use viso_box3d::shape::shape_set_user_data;
use viso_box3d::world_fork::{WorldState, world_copy, world_load_state};
use viso_box3d::world_snapshot::{
    ImageRecord, SNAP_FLAG_VALIDATION, apply_records, deserialize_into_shell, serialize_world_with,
};
use viso_game::{BodyKind, EngineBlob, EntityId, HeldPhysics};

use crate::convert::{STATIC, data};
use crate::server::joints::JOINT_BITS;
use crate::server::{Cell, Entry, JointEntry, new_world};

const MAGIC: &[u8; 4] = b"RGD6";

/// The kinds of the records past the image's, whose kinds are below them:
/// a geometry of the registry, keyed by its content hash (its kind, whether
/// it is held, its hash, then its bytes when held); the registry's
/// query tags; an entity's entry and a joint's, keyed by entity index; a
/// static cell, by its place; the characters touching; the anchor.
const REG_SLOT: u8 = 40;
const REG_TAGS: u8 = 41;
const ENTRY: u8 = 50;
const CELL: u8 = 51;
const TOUCHING: u8 = 52;
const JOINT: u8 = 53;
const ANCHOR: u8 = 54;

/// The key of the record `index` of `kind`.
fn key(kind: u8, index: u64) -> u64 {
    u64::from(kind) << 56 | (index & 0x00ff_ffff_ffff_ffff)
}

/// The kind of the record keyed `key`.
fn kind(key: u64) -> u8 {
    (key >> 56) as u8
}

/// What a server knows beside its world: the entities' bodies, the static
/// cells, the characters touching, the joints and the static body joints to
/// the world hold to.
#[derive(Debug, Clone, Default)]
pub(crate) struct Known {
    pub(crate) entries: Vec<Option<Entry>>,
    pub(crate) live: Vec<u32>,
    pub(crate) cells: Vec<Cell>,
    pub(crate) touching: Vec<(EntityId, EntityId)>,
    pub(crate) joints: Vec<Option<JointEntry>>,
    pub(crate) joint_live: Vec<u32>,
    pub(crate) anchor: Option<BodyId>,
}

/// What a server knows, held: the entries and joints of the live indices
/// alone, in their order, so holding costs what is live, not the highest
/// entity index there was.
#[derive(Debug, Clone, Default)]
pub(crate) struct HeldKnown {
    pub(crate) live: Vec<u32>,
    /// The entry of each of `live`.
    pub(crate) entries: Vec<Entry>,
    pub(crate) cells: Vec<Cell>,
    pub(crate) touching: Vec<(EntityId, EntityId)>,
    pub(crate) joint_live: Vec<u32>,
    /// The joint of each of `joint_live`.
    pub(crate) joints: Vec<JointEntry>,
    pub(crate) anchor: Option<BodyId>,
    /// The world's edits stamp it was held at; `None` before the first.
    pub(crate) edits: Option<u64>,
}

impl HeldKnown {
    fn parts(&self) -> Parts<'_> {
        Parts {
            entries: Live::Dense(&self.entries),
            live: &self.live,
            cells: &self.cells,
            touching: &self.touching,
            joints: Live::Dense(&self.joints),
            joint_live: &self.joint_live,
            anchor: self.anchor,
        }
    }
}

/// The entries of the live indices: in a table by index, or one each in
/// the live order.
pub(crate) enum Live<'a, T> {
    Sparse(&'a [Option<T>]),
    Dense(&'a [T]),
}

impl<T> Clone for Live<'_, T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Live<'_, T> {}

impl<'a, T> Live<'a, T> {
    /// The entry of `index`, the `k`th live one.
    fn get(self, k: usize, index: u32) -> &'a T {
        match self {
            Live::Sparse(all) => all[index as usize].as_ref().expect("a live entry"),
            Live::Dense(live) => &live[k],
        }
    }
}

/// Geometry this long or longer is named by its content hash in a state,
/// its blob kept apart ([`EngineBlob`]); shorter, it is held in the state.
const NAMED: usize = 4096;

/// A geometry of a state's registry: its kind and content hash, and its
/// bytes when the state holds them.
struct Slot<'a> {
    kind: u8,
    hash: u64,
    bytes: Option<&'a [u8]>,
}

impl<'a> Slot<'a> {
    /// The geometry a registry record holds or names.
    fn of(record: &'a [u8]) -> Option<Slot<'a>> {
        let (&kind, rest) = record.split_first()?;
        let (&held, rest) = rest.split_first()?;
        let hash = u64::from_le_bytes(rest.get(..8)?.try_into().ok()?);
        let bytes = match held {
            0 => (rest.len() == 8).then_some(None)?,
            1 => Some(&rest[8..]),
            _ => return None,
        };
        Some(Slot { kind, hash, bytes })
    }
}

/// The geometry registry of the last state read: a state that names the
/// same geometry, as the states a server sends do while no shape is added,
/// reads its geometry from it, and geometry read once, kept by `cache`
/// while a world holds it, is not decoded again.
#[derive(Debug, Default)]
pub(crate) struct Registry {
    /// The last registry's geometry, by kind and content hash.
    last: Vec<(u8, u64)>,
    reader: Option<RecReader>,
}

impl Registry {
    /// The reader of the registry the records `slots` of `state` hold or
    /// name, a blob named found in `blobs` or `cache`; and whether it is
    /// not the last state's. `None` when a geometry does not read, or a
    /// blob named is missing or not of its hash.
    fn of(
        &mut self,
        state: &[u8],
        slots: &[Record],
        blobs: &dyn Fn(u64) -> Option<Arc<[u8]>>,
        cache: &mut GeometryCache,
    ) -> Option<(&RecReader, bool)> {
        let slots: Vec<Slot<'_>> = slots
            .iter()
            .map(|r| Slot::of(r.bytes(state)))
            .collect::<Option<_>>()?;
        let same = self.reader.is_some()
            && self.last.len() == slots.len()
            && self
                .last
                .iter()
                .zip(&slots)
                .all(|(&(k, h), s)| k == s.kind && h == s.hash);
        if !same {
            self.reader = None;
            self.last.clear();
            let mut read = Vec::with_capacity(slots.len());
            for s in &slots {
                let kind = geometry_kind_from_u8(s.kind)?;
                let geometry = match cache.geometry(s.hash, kind) {
                    Some(g) => g,
                    None => {
                        let bytes: Arc<[u8]> = match s.bytes {
                            Some(b) => Arc::from(b),
                            None => blobs(s.hash).or_else(|| cache.blob(s.hash).cloned())?,
                        };
                        if hash64_blob(&bytes) != s.hash {
                            return None;
                        }
                        let geometry = decode_geometry(kind, &bytes)?;
                        cache.adopt(&geometry, s.hash, bytes);
                        geometry
                    }
                };
                read.push(RegistrySlot { kind, geometry });
                self.last.push((s.kind, s.hash));
            }
            self.reader = Some(RecReader {
                slots: read,
                tags: Vec::new(),
                tag_map: Default::default(),
                slot_bytes: Vec::new(),
            });
            // The geometry of the registry before, when no world holds it.
            cache.prune();
        }
        Some((self.reader.as_ref()?, !same))
    }
}

/// What a server and the states it holds share: the blobs of the geometry
/// written or read before, each kept once, and the world held states are
/// loaded into to be written.
#[derive(Default)]
pub(crate) struct Shared {
    geometry: GeometryCache,
    scratch: Option<World>,
    registry: Registry,
}

impl core::fmt::Debug for Shared {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Shared")
            .field("geometry", &self.geometry.len())
            .finish_non_exhaustive()
    }
}

/// [`Shared`], shared.
pub(crate) type SharedCell = Arc<Mutex<Shared>>;

/// `shared`, locked.
pub(crate) fn lock(shared: &SharedCell) -> std::sync::MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    /// The cache of geometry blobs.
    pub(crate) fn geometry(&mut self) -> &mut GeometryCache {
        &mut self.geometry
    }
}

/// A server's state held in memory: its world's arrays, cloned, and what
/// it knows.
#[derive(Debug, Default)]
pub(crate) struct Held {
    pub(crate) world: WorldState,
    pub(crate) known: HeldKnown,
    /// What the server that held it shares with it.
    pub(crate) shared: Option<SharedCell>,
}

impl HeldPhysics for Held {
    fn encode(&self, out: &mut Vec<u8>) {
        self.encode_with(out, &mut Vec::new());
    }

    fn encode_with(&self, out: &mut Vec<u8>, blobs: &mut Vec<EngineBlob>) {
        match &self.shared {
            Some(shared) => {
                let mut shared = lock(shared);
                let Shared {
                    geometry, scratch, ..
                } = &mut *shared;
                let world = scratch.get_or_insert_with(new_world);
                world_load_state(world, &self.world);
                write(world, self.known.parts(), out, geometry, blobs);
            }
            None => {
                let mut world = new_world();
                world_load_state(&mut world, &self.world);
                write(
                    &world,
                    self.known.parts(),
                    out,
                    &mut GeometryCache::new(),
                    blobs,
                );
            }
        }
    }

    fn size(&self) -> usize {
        // The world's arrays, roughly, by its bodies; and the entries.
        let k = &self.known;
        let bodies = k.live.len() + k.cells.len();
        bodies * HELD_BODY + k.entries.len() * core::mem::size_of::<Entry>()
    }
}

/// About what a held world keeps per body: the encoded size, which its
/// arrays come near.
const HELD_BODY: usize = 2400;

/// What a server knows, borrowed, for a save.
pub(crate) struct Parts<'a> {
    pub(crate) entries: Live<'a, Entry>,
    pub(crate) live: &'a [u32],
    pub(crate) cells: &'a [Cell],
    pub(crate) touching: &'a [(EntityId, EntityId)],
    pub(crate) joints: Live<'a, JointEntry>,
    pub(crate) joint_live: &'a [u32],
    pub(crate) anchor: Option<BodyId>,
}

/// A record of a state: its key, where its header starts, where its bytes
/// start and end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Record {
    pub(crate) key: u64,
    pub(crate) at: u32,
    pub(crate) body: u32,
    pub(crate) end: u32,
}

impl Record {
    /// Its bytes in `state`.
    pub(crate) fn bytes(self, state: &[u8]) -> &[u8] {
        &state[self.body as usize..self.end as usize]
    }
}

/// The records of `state` into `out`, in order; false when it is not a
/// state this build saved.
pub(crate) fn records(state: &[u8], out: &mut Vec<Record>) -> bool {
    out.clear();
    if state.get(..4) != Some(MAGIC) || u32::try_from(state.len()).is_err() {
        return false;
    }
    let mut at = 4;
    let mut last: Option<u64> = None;
    while at < state.len() {
        let start = at;
        let Some(head) = varint(state, &mut at) else {
            return false;
        };
        let key = if head & 1 == 1 {
            varint(state, &mut at)
        } else {
            last.and_then(|k| k.checked_add(1))
        };
        let Some(key) = key else {
            return false;
        };
        let Some(end) = usize::try_from(head >> 1)
            .ok()
            .and_then(|n| at.checked_add(n))
            .filter(|&end| end <= state.len())
        else {
            return false;
        };
        out.push(Record {
            key,
            at: start as u32,
            body: at as u32,
            end: end as u32,
        });
        last = Some(key);
        at = end;
    }
    true
}

fn varint(bytes: &[u8], at: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    for shift in (0..64).step_by(7) {
        let b = *bytes.get(*at)?;
        *at += 1;
        v |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// Writes records, each keyed one past the last unless its key says else.
struct Frames<'a> {
    out: &'a mut Vec<u8>,
    last: Option<u64>,
}

impl Frames<'_> {
    fn record(&mut self, key: u64, parts: &[&[u8]]) {
        let len = parts.iter().map(|p| p.len() as u64).sum::<u64>();
        if self.last.and_then(|k| k.checked_add(1)) == Some(key) {
            put_varint(self.out, len << 1);
        } else {
            put_varint(self.out, (len << 1) | 1);
            put_varint(self.out, key);
        }
        for p in parts {
            self.out.extend_from_slice(p);
        }
        self.last = Some(key);
    }
}

/// Appends the bytes of a server's `world` and `parts` to `out`, its
/// geometry's blobs from `cache` where it holds them, and the blobs the
/// bytes name to `blobs` by ascending hash.
pub(crate) fn write(
    world: &World,
    parts: Parts<'_>,
    out: &mut Vec<u8>,
    cache: &mut GeometryCache,
    blobs: &mut Vec<EngineBlob>,
) {
    // Every zero written +0: the same state saves to the same bytes on
    // every target and in every build, so peers hash alike.
    let mut image = RecBuffer::new();
    image.canonical_zeros = true;
    image.marks = Some(Vec::new());
    let mut rec = Recording::new();
    serialize_world_with(world, &mut image, &mut rec, Some(&mut *cache));
    // The flags word of the image's header marks a debug build's: cleared,
    // the bytes and the snapshot hash are the same in every build.
    if let Some(flags) = image.data.get_mut(12) {
        *flags &= !(SNAP_FLAG_VALIDATION as u8);
    }
    let marks = image.marks.take().unwrap_or_default();
    // About its length, so the bytes are not moved as they grow: each
    // record's header a few bytes, an entry's bytes under 200.
    // The registry's entries' bytes, which the cache holds.
    let slot = |e: &GeometryEntry| {
        cache
            .slot_blob(e.id)
            .map(|(hash, b)| (hash, Arc::clone(b)))
            .unwrap_or_else(|| (e.content_hash, Arc::from(&e.bytes[..])))
    };
    let slots: Vec<(u8, u64, Arc<[u8]>)> = rec
        .registry
        .entries
        .iter()
        .map(|e| {
            let (hash, bytes) = slot(e);
            (e.kind as u8, hash, bytes)
        })
        .collect();
    let registry: usize = slots
        .iter()
        .map(|(_, _, b)| if b.len() < NAMED { b.len() } else { 0 } + 20)
        .sum();
    out.reserve(
        MAGIC.len()
            + image.data.len()
            + marks.len() * 4
            + registry
            + (parts.live.len() + parts.cells.len() + parts.joint_live.len()) * 200
            + parts.touching.len() * 16
            + 64,
    );
    out.extend_from_slice(MAGIC);
    let mut f = Frames { out, last: None };
    for (k, &(key, at)) in marks.iter().enumerate() {
        let end = marks.get(k + 1).map_or(image.data.len(), |m| m.1 as usize);
        f.record(key, &[&image.data[at as usize..end]]);
    }
    let first = blobs.len();
    for (kind, hash, bytes) in &slots {
        let hash_bytes = hash.to_le_bytes();
        if bytes.len() < NAMED {
            f.record(key(REG_SLOT, *hash), &[&[*kind, 1], &hash_bytes, bytes]);
        } else {
            f.record(key(REG_SLOT, *hash), &[&[*kind, 0], &hash_bytes]);
            blobs.push(EngineBlob {
                hash: *hash,
                bytes: Arc::clone(bytes),
            });
        }
    }
    blobs[first..].sort_unstable_by_key(|b| b.hash);
    let mut named = blobs.split_off(first);
    named.dedup_by_key(|b| b.hash);
    merge_blobs(blobs, named);
    // The query tags: none in a snapshot.
    f.record(key(REG_TAGS, 0), &[&0u32.to_le_bytes()]);
    let Parts {
        entries,
        live,
        cells,
        touching,
        joints,
        joint_live,
        anchor,
    } = parts;
    let mut scratch = Vec::new();
    for (k, &index) in live.iter().enumerate() {
        let e = entries.get(k, index);
        scratch.clear();
        let mut w = Writer(&mut scratch);
        w.entity(e.id);
        w.body(e.body);
        w.u8(e.kind as u8);
        w.u8(u8::from(e.child));
        w.u64(e.parts);
        for &b in e.collider.iter().chain(&e.at).chain(&e.turn).chain(&e.vel) {
            w.u32(b);
        }
        for &f in e.pos.iter().chain(&e.speed).chain(&e.walk) {
            w.f32(f);
        }
        w.f32(e.jump);
        w.f32(e.floor_cos);
        w.f32(e.step);
        w.u8(u8::from(e.on_floor));
        match e.ground {
            Some((body, point)) => {
                w.u8(1);
                w.body(body);
                for f in point {
                    w.f32(f);
                }
            }
            None => w.u8(0),
        }
        f.record(key(ENTRY, u64::from(index)), &[&scratch]);
    }
    for (k, c) in cells.iter().enumerate() {
        scratch.clear();
        let mut w = Writer(&mut scratch);
        w.u64(c.hash);
        w.u32(c.removed.len() as u32);
        for &i in &c.removed {
            w.u32(i);
        }
        w.body(c.body);
        match c.voxel {
            Some((key, content)) => {
                w.u8(1);
                for k in key {
                    w.u32(k as u32);
                }
                w.u64(content);
            }
            None => w.u8(0),
        }
        f.record(key(CELL, k as u64), &[&scratch]);
    }
    scratch.clear();
    let mut w = Writer(&mut scratch);
    w.u32(touching.len() as u32);
    for &(a, b) in touching {
        w.entity(a);
        w.entity(b);
    }
    f.record(key(TOUCHING, 0), &[&scratch]);
    for (k, &index) in joint_live.iter().enumerate() {
        let j = joints.get(k, index);
        scratch.clear();
        let mut w = Writer(&mut scratch);
        w.entity(j.id);
        match j.joint {
            Some(id) => {
                w.u8(1);
                w.bytes(&id.index1.to_le_bytes());
                w.bytes(&id.world0.to_le_bytes());
                w.bytes(&id.generation.to_le_bytes());
            }
            None => w.u8(0),
        }
        for &b in &j.bits {
            w.u32(b);
        }
        f.record(key(JOINT, u64::from(j.id.index())), &[&scratch]);
    }
    scratch.clear();
    let mut w = Writer(&mut scratch);
    match anchor {
        Some(body) => {
            w.u8(1);
            w.body(body);
        }
        None => w.u8(0),
    }
    f.record(key(ANCHOR, 0), &[&scratch]);
    cache.prune();
}

/// `blobs` and `more`, both by ascending hash, as one.
fn merge_blobs(blobs: &mut Vec<EngineBlob>, more: Vec<EngineBlob>) {
    if blobs.is_empty() {
        *blobs = more;
        return;
    }
    blobs.extend(more);
    blobs.sort_unstable_by_key(|b| b.hash);
    blobs.dedup_by_key(|b| b.hash);
}

/// The blobs `state` names, by ascending hash, that `cache` holds.
pub(crate) fn blobs_of(state: &[u8], cache: &GeometryCache, out: &mut Vec<EngineBlob>) {
    let mut all = Vec::new();
    if !records(state, &mut all) {
        return;
    }
    let mut named: Vec<EngineBlob> = all
        .iter()
        .filter(|r| kind(r.key) == REG_SLOT)
        .filter_map(|r| Slot::of(r.bytes(state)))
        .filter(|s| s.bytes.is_none())
        .filter_map(|s| {
            Some(EngineBlob {
                hash: s.hash,
                bytes: Arc::clone(cache.blob(s.hash)?),
            })
        })
        .collect();
    named.sort_unstable_by_key(|b| b.hash);
    named.dedup_by_key(|b| b.hash);
    merge_blobs(out, named);
}

/// The blob of `hash` among `blobs`, by ascending hash.
pub(crate) fn find_blob(blobs: &[EngineBlob], hash: u64) -> Option<Arc<[u8]>> {
    let i = blobs.binary_search_by_key(&hash, |b| b.hash).ok()?;
    Some(Arc::clone(&blobs[i].bytes))
}

/// `state` keeping only the bodies of the entities `keep` keeps, the
/// joints `keep` keeps between bodies both left, and the touching pairs
/// among them; `None` when it is not one this build saved.
pub(crate) fn only(
    state: &[u8],
    keep: &dyn Fn(EntityId) -> bool,
    shared: &mut Shared,
) -> Option<Vec<u8>> {
    let mut world = new_world();
    let Shared {
        geometry, registry, ..
    } = shared;
    let known = read(state, &mut world, registry, &|_| None, geometry)?;
    let parts = Parts {
        entries: Live::Sparse(&known.entries),
        live: &known.live,
        cells: &known.cells,
        touching: &known.touching,
        joints: Live::Sparse(&known.joints),
        joint_live: &known.joint_live,
        anchor: known.anchor,
    };
    Some(write_part(&mut world, parts, keep, geometry))
}

/// [`only`] of the state `held` holds, loaded into a world kept for it
/// rather than read from bytes.
pub(crate) fn only_held(
    held: &Held,
    keep: &dyn Fn(EntityId) -> bool,
    shared: &mut Shared,
) -> Vec<u8> {
    let Shared {
        geometry, scratch, ..
    } = shared;
    let world = scratch.get_or_insert_with(new_world);
    world_load_state(world, &held.world);
    write_part(world, held.known.parts(), keep, geometry)
}

/// The bytes of the part of the server's `world` and `parts` that `keep`
/// keeps: the bodies of the others' entities destroyed in `world`, and the
/// joints to them.
fn write_part(
    world: &mut World,
    parts: Parts<'_>,
    keep: &dyn Fn(EntityId) -> bool,
    geometry: &mut GeometryCache,
) -> Vec<u8> {
    let mut live = Vec::with_capacity(parts.live.len());
    let mut entries = Vec::with_capacity(parts.live.len());
    for (k, &index) in parts.live.iter().enumerate() {
        let e = parts.entries.get(k, index);
        if keep(e.id) {
            live.push(index);
            entries.push(e.clone());
        } else {
            destroy_body(world, e.body);
        }
    }
    let mut joint_live = Vec::with_capacity(parts.joint_live.len());
    let mut joints = Vec::with_capacity(parts.joint_live.len());
    for (k, &index) in parts.joint_live.iter().enumerate() {
        let j = parts.joints.get(k, index);
        let valid = j.joint.is_some_and(|id| joint_is_valid(world, id));
        if !keep(j.id) {
            if let Some(id) = j.joint.filter(|_| valid) {
                destroy_joint(world, id, false);
            }
            continue;
        }
        let mut j = j.clone();
        if !valid {
            // A body it joined went with its entity: it waits for one again.
            j.joint = None;
        }
        joint_live.push(index);
        joints.push(j);
    }
    let touching: Vec<(EntityId, EntityId)> = parts
        .touching
        .iter()
        .copied()
        .filter(|&(a, b)| keep(a) && keep(b))
        .collect();
    let mut out = Vec::new();
    let parts = Parts {
        entries: Live::Dense(&entries),
        live: &live,
        cells: parts.cells,
        touching: &touching,
        joints: Live::Dense(&joints),
        joint_live: &joint_live,
        anchor: parts.anchor,
    };
    write(world, parts, &mut out, geometry, &mut Vec::new());
    out
}

/// The last state a client loaded, as read: a world holding it, and its
/// image's records, which the next state's are compared with.
#[derive(Default)]
pub(crate) struct Mirror {
    world: Option<World>,
    /// The image's records' bytes, end to end, and each record's key and
    /// end in them; none when the world holds no state read.
    image: Vec<u8>,
    marks: Vec<(u64, u32)>,
    /// Scratch: the state's records.
    records: Vec<Record>,
}

impl core::fmt::Debug for Mirror {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Mirror")
            .field("records", &self.marks.len())
            .finish_non_exhaustive()
    }
}

/// Loads the server `state` holds into `live`, whatever it held before,
/// through `mirror`, which holds the last state loaded: only the records
/// of the image that changed since are read into its world, which `live`
/// then takes a copy of. What the server knows; `None` when it is not a
/// state this build saved, `live` then holding anything.
pub(crate) fn load(
    state: &[u8],
    live: &mut World,
    registry: &mut Registry,
    blobs: &[EngineBlob],
    cache: &mut GeometryCache,
    mirror: &mut Mirror,
) -> Option<Known> {
    let known = load_mirror(state, registry, blobs, cache, mirror);
    if known.is_none() {
        mirror.marks.clear();
    }
    let known = known?;
    let world = mirror.world.as_ref()?;
    world_copy(live, world);
    clear_events(live);
    Some(known)
}

fn load_mirror(
    state: &[u8],
    registry: &mut Registry,
    blobs: &[EngineBlob],
    cache: &mut GeometryCache,
    mirror: &mut Mirror,
) -> Option<Known> {
    let Mirror {
        world,
        image,
        marks,
        records,
    } = mirror;
    let world = world.get_or_insert_with(new_world);
    if !self::records(state, records) {
        return None;
    }
    let image_end = records.partition_point(|r| kind(r.key) < REG_SLOT);
    let rest = &records[image_end..];
    let slots = rest.iter().take_while(|r| kind(r.key) == REG_SLOT).count();
    let tags = *rest.get(slots).filter(|r| kind(r.key) == REG_TAGS)?;
    if tags.bytes(state) != 0u32.to_le_bytes() {
        return None;
    }
    let (rdr, fresh) = registry.of(state, &rest[..slots], &|h| find_blob(blobs, h), cache)?;
    // A registry decoded anew numbers its geometry anew: the shapes are
    // read again with it.
    let mut applied = false;
    if !marks.is_empty() && !fresh {
        let mut next = 0;
        let mut by_key: Option<Vec<(u64, u32)>> = None;
        let image_records: Vec<ImageRecord<'_>> = records[..image_end]
            .iter()
            .map(|r| {
                let bytes = r.bytes(state);
                // The record of the same key in the last image, looked for
                // where the last one found left off, else by key.
                let found = match marks.get(next) {
                    Some(&(k, _)) if k == r.key => Some(next),
                    _ => {
                        let sorted = by_key.get_or_insert_with(|| {
                            let mut keys: Vec<(u64, u32)> = marks
                                .iter()
                                .enumerate()
                                .map(|(i, &(k, _))| (k, i as u32))
                                .collect();
                            keys.sort_unstable();
                            keys
                        });
                        let i = sorted.partition_point(|&(k, _)| k < r.key);
                        sorted
                            .get(i)
                            .filter(|&&(k, _)| k == r.key)
                            .map(|&(_, i)| i as usize)
                    }
                };
                let changed = match found {
                    Some(i) => {
                        let from = if i == 0 { 0 } else { marks[i - 1].1 };
                        next = i + 1;
                        image[from as usize..marks[i].1 as usize] != *bytes
                    }
                    None => true,
                };
                ImageRecord {
                    key: r.key,
                    bytes,
                    changed,
                }
            })
            .collect();
        applied = apply_records(world, &image_records, rdr);
    }
    let image_bytes: usize = records[..image_end]
        .iter()
        .map(|r| (r.end - r.body) as usize)
        .sum();
    image.clear();
    image.reserve(image_bytes);
    marks.clear();
    for r in &records[..image_end] {
        image.extend_from_slice(r.bytes(state));
        marks.push((r.key, image.len() as u32));
    }
    if !applied && !deserialize_into_shell(image, world, rdr) {
        return None;
    }
    clear_events(world);
    read_known(state, &rest[slots + 1..], world)
}

/// Clears what a step leaves for the next to read, which no image holds: a
/// world read into steps on as a fresh one would.
fn clear_events(world: &mut World) {
    world.body_move_events.clear();
    world.sensor_begin_events.clear();
    world.contact_begin_events.clear();
    world.sensor_end_events.iter_mut().for_each(Vec::clear);
    world.contact_end_events.iter_mut().for_each(Vec::clear);
    world.contact_hit_events.clear();
    world.joint_events.clear();
}

/// Reads the server `state` holds into `world`, whatever it held before,
/// its geometry through `registry`: what the server knows. `None` when it
/// is not one this build saved, `world` then holding anything.
pub(crate) fn read(
    state: &[u8],
    world: &mut World,
    registry: &mut Registry,
    blobs: &dyn Fn(u64) -> Option<Arc<[u8]>>,
    cache: &mut GeometryCache,
) -> Option<Known> {
    let mut all = Vec::new();
    if !records(state, &mut all) {
        return None;
    }
    let image_end = all.partition_point(|r| kind(r.key) < REG_SLOT);
    let mut image = Vec::with_capacity(state.len());
    for r in &all[..image_end] {
        image.extend_from_slice(r.bytes(state));
    }
    let rest = &all[image_end..];
    let slots = rest.iter().take_while(|r| kind(r.key) == REG_SLOT).count();
    let tags = *rest.get(slots).filter(|r| kind(r.key) == REG_TAGS)?;
    if tags.bytes(state) != 0u32.to_le_bytes() {
        return None;
    }
    let (rdr, _) = registry.of(state, &rest[..slots], blobs, cache)?;
    if !deserialize_into_shell(&image, world, rdr) {
        return None;
    }
    clear_events(world);
    read_known(state, &rest[slots + 1..], world)
}

/// What the server knows, from the records past the registry's, its
/// bodies tagged in `world`.
fn read_known(state: &[u8], records: &[Record], world: &mut World) -> Option<Known> {
    let mut at = 0;
    let mut next = |want: u8| {
        let r = records.get(at).filter(|r| kind(r.key) == want)?;
        at += 1;
        Some((r.key, Reader(r.bytes(state))))
    };
    let mut entries: Vec<Option<Entry>> = Vec::new();
    let mut live = Vec::new();
    while let Some((key, mut r)) = next(ENTRY) {
        let id = r.entity()?;
        let body = r.body()?;
        let kind = BodyKind::from_index(i64::from(r.u8()?))?;
        let child = r.u8()? != 0;
        let parts = r.u64()?;
        let mut collider = [0; 10];
        let mut at = [0; 3];
        let mut turn = [0; 4];
        let mut vel = [0; 6];
        for b in collider
            .iter_mut()
            .chain(&mut at)
            .chain(&mut turn)
            .chain(&mut vel)
        {
            *b = r.u32()?;
        }
        let mut pos = [0.0; 3];
        let mut speed = [0.0; 3];
        let mut walk = [0.0; 3];
        for f in pos.iter_mut().chain(&mut speed).chain(&mut walk) {
            *f = r.f32()?;
        }
        let (jump, floor_cos, step) = (r.f32()?, r.f32()?, r.f32()?);
        let on_floor = r.u8()? != 0;
        let ground = match r.u8()? {
            0 => None,
            _ => Some((r.body()?, [r.f32()?, r.f32()?, r.f32()?])),
        };
        let index = id.index();
        if key != self::key(ENTRY, u64::from(index)) || !r.0.is_empty() {
            return None;
        }
        let i = index as usize;
        if i >= entries.len() {
            entries.resize(i + 1, None);
        }
        if entries[i].is_some() {
            return None;
        }
        // The image keeps no user data: the bodies learn their entity again.
        tag(world, body, data(id));
        entries[i] = Some(Entry {
            id,
            body,
            kind,
            collider,
            parts,
            child,
            at,
            turn,
            vel,
            pos,
            speed,
            walk,
            jump,
            floor_cos,
            step,
            on_floor,
            ground,
        });
        live.push(index);
    }
    let mut cells = Vec::new();
    while let Some((key, mut r)) = next(CELL) {
        if key != self::key(CELL, cells.len() as u64) {
            return None;
        }
        let hash = r.u64()?;
        let n = r.u32()? as usize;
        let mut removed = Vec::with_capacity(n.min(r.0.len() / 4));
        for _ in 0..n {
            removed.push(r.u32()?);
        }
        let body = r.body()?;
        tag(world, body, STATIC);
        let voxel = match r.u8()? {
            0 => None,
            _ => {
                let key = [r.u32()? as i32, r.u32()? as i32, r.u32()? as i32];
                Some((key, r.u64()?))
            }
        };
        if !r.0.is_empty() {
            return None;
        }
        cells.push(Cell {
            hash,
            removed,
            body,
            voxel,
        });
    }
    let (_, mut r) = next(TOUCHING)?;
    let count = r.u32()? as usize;
    let mut touching = Vec::with_capacity(count.min(r.0.len() / 16));
    for _ in 0..count {
        touching.push((r.entity()?, r.entity()?));
    }
    if !r.0.is_empty() {
        return None;
    }
    let mut joints: Vec<Option<JointEntry>> = Vec::new();
    let mut joint_live = Vec::new();
    while let Some((key, mut r)) = next(JOINT) {
        let id = r.entity()?;
        let joint = match r.u8()? {
            0 => None,
            _ => Some(JointId {
                index1: r.array().map(i32::from_le_bytes)?,
                world0: r.u16()?,
                generation: r.u16()?,
            }),
        };
        let mut bits = [0; JOINT_BITS];
        for b in &mut bits {
            *b = r.u32()?;
        }
        if key != self::key(JOINT, u64::from(id.index())) || !r.0.is_empty() {
            return None;
        }
        let i = id.index() as usize;
        if i >= joints.len() {
            joints.resize(i + 1, None);
        }
        if joints[i].is_some() {
            return None;
        }
        joints[i] = Some(JointEntry { id, joint, bits });
        joint_live.push(id.index());
    }
    let (_, mut r) = next(ANCHOR)?;
    let anchor = match r.u8()? {
        0 => None,
        _ => Some(r.body()?),
    };
    if !r.0.is_empty() {
        return None;
    }
    if let Some(body) = anchor {
        tag(world, body, STATIC);
    }
    (at == records.len()).then_some(Known {
        entries,
        live,
        cells,
        touching,
        joints,
        joint_live,
        anchor,
    })
}

/// Sets the user data of `body` and its shapes.
fn tag(world: &mut World, body: BodyId, user: u64) {
    if !viso_box3d::physics_world::body_is_valid(world, body) {
        return;
    }
    body_set_user_data(world, body, user);
    let mut shapes = vec![ShapeId::default(); body_get_shape_count(world, body) as usize];
    body_get_shapes(world, body, &mut shapes);
    for shape in shapes {
        shape_set_user_data(world, shape, user);
    }
}

struct Writer<'a>(&'a mut Vec<u8>);

impl Writer<'_> {
    fn bytes(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b);
    }
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u32(&mut self, v: u32) {
        self.bytes(&v.to_le_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.bytes(&v.to_le_bytes());
    }
    fn f32(&mut self, v: f32) {
        self.u32((v + 0.0).to_bits());
    }
    fn entity(&mut self, id: EntityId) {
        self.u32(id.index());
        self.u32(id.generation());
    }
    fn body(&mut self, b: BodyId) {
        self.bytes(&b.index1.to_le_bytes());
        self.bytes(&b.world0.to_le_bytes());
        self.bytes(&b.generation.to_le_bytes());
    }
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (head, rest) = self.0.split_at(n);
        self.0 = rest;
        Some(head)
    }
    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.array().map(u16::from_le_bytes)
    }
    fn u32(&mut self) -> Option<u32> {
        self.array().map(u32::from_le_bytes)
    }
    fn u64(&mut self) -> Option<u64> {
        self.array().map(u64::from_le_bytes)
    }
    fn f32(&mut self) -> Option<f32> {
        self.u32().map(f32::from_bits)
    }
    fn entity(&mut self) -> Option<EntityId> {
        Some(EntityId::new(self.u32()?, self.u32()?))
    }
    fn body(&mut self) -> Option<BodyId> {
        Some(BodyId {
            index1: self.array().map(i32::from_le_bytes)?,
            world0: self.u16()?,
            generation: self.u16()?,
        })
    }
}
