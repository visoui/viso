//! The bytes of a [`Rigid`] server: its Box3D world's snapshot image and
//! geometry registry, then what it knows of the game's entities and static
//! cells. A world loaded from them steps on bit for bit as the saved one.

use viso_box3d::body::{body_get_shape_count, body_get_shapes, body_set_user_data, destroy_body};
use viso_box3d::id::{BodyId, JointId, ShapeId};
use viso_box3d::joint::destroy_joint;
use viso_box3d::physics_world::World;
use viso_box3d::physics_world::joint_is_valid;
use viso_box3d::recording::{RecBuffer, Recording, write_registry};
use viso_box3d::recording_replay::{RecReader, load_registry};
use viso_box3d::shape::shape_set_user_data;
use viso_box3d::world_fork::{WorldState, world_load_state};
use viso_box3d::world_snapshot::{SNAP_FLAG_VALIDATION, deserialize_into_shell, serialize_world};
use viso_game::{BodyKind, EntityId, HeldPhysics};

use crate::convert::{STATIC, data};
use crate::server::joints::JOINT_BITS;
use crate::server::{Cell, Entry, JointEntry, new_world};

const MAGIC: &[u8; 4] = b"RGD4";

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

/// The geometry registry of the last state read, decoded: a state that
/// carries the same registry, as the states a server sends do while no
/// shape is added, reads its geometry from it instead of decoding it again.
#[derive(Debug, Default)]
pub(crate) struct Registry {
    bytes: Vec<u8>,
    reader: Option<RecReader>,
}

impl Registry {
    /// The reader of `bytes`, decoded only where they are not the last.
    fn of(&mut self, bytes: &[u8]) -> Option<&RecReader> {
        if self.reader.is_none() || self.bytes != bytes {
            self.reader = None;
            let reader = load_registry(bytes)?;
            self.bytes.clear();
            self.bytes.extend_from_slice(bytes);
            self.reader = Some(reader);
        }
        self.reader.as_ref()
    }
}

/// A server's state held in memory: its world's arrays, cloned, and what
/// it knows.
#[derive(Debug, Default)]
pub(crate) struct Held {
    pub(crate) world: WorldState,
    pub(crate) known: HeldKnown,
}

impl HeldPhysics for Held {
    fn encode(&self, out: &mut Vec<u8>) {
        let mut world = new_world();
        world_load_state(&mut world, &self.world);
        write(&world, self.known.parts(), out);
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

/// Appends the bytes of a server's `world` and `parts` to `out`.
pub(crate) fn write(world: &World, parts: Parts<'_>, out: &mut Vec<u8>) {
    // Every zero written +0: the same state saves to the same bytes on
    // every target and in every build, so peers hash alike.
    let mut image = RecBuffer::new();
    image.canonical_zeros = true;
    let mut rec = Recording::new();
    rec.buffer.canonical_zeros = true;
    serialize_world(world, &mut image, &mut rec);
    // The flags word of the image's header marks a debug build's: cleared,
    // the bytes and the snapshot hash are the same in every build.
    if let Some(flags) = image.data.get_mut(12) {
        *flags &= !(SNAP_FLAG_VALIDATION as u8);
    }
    write_registry(&mut rec);
    let mut w = Writer(out);
    w.bytes(MAGIC);
    w.blob(&image.data);
    w.blob(&rec.buffer.data);
    let Parts {
        entries,
        live,
        cells,
        touching,
        joints,
        joint_live,
        anchor,
    } = parts;
    w.u32(live.len() as u32);
    for (k, &index) in live.iter().enumerate() {
        w.u32(index);
        let e = entries.get(k, index);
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
    }
    w.u32(cells.len() as u32);
    for c in cells {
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
    }
    w.u32(touching.len() as u32);
    for &(a, b) in touching {
        w.entity(a);
        w.entity(b);
    }
    w.u32(joint_live.len() as u32);
    for (k, &index) in joint_live.iter().enumerate() {
        let j = joints.get(k, index);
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
    }
    match anchor {
        Some(body) => {
            w.u8(1);
            w.body(body);
        }
        None => w.u8(0),
    }
}

/// `state` keeping only the bodies of the entities `keep` keeps, the
/// joints `keep` keeps between bodies both left, and the touching pairs
/// among them; `None` when it is not one this build saved.
pub(crate) fn only(state: &[u8], keep: &dyn Fn(EntityId) -> bool) -> Option<Vec<u8>> {
    let mut world = new_world();
    let known = read(state, &mut world, &mut Registry::default())?;
    let Known {
        mut entries,
        mut live,
        cells,
        mut touching,
        mut joints,
        mut joint_live,
        anchor,
    } = known;
    for &i in &live {
        let slot = &mut entries[i as usize];
        if slot.as_ref().is_some_and(|e| !keep(e.id)) {
            let e = slot.take().expect("a live entry");
            destroy_body(&mut world, e.body);
        }
    }
    live.retain(|&i| entries[i as usize].is_some());
    for &i in &joint_live {
        let slot = &mut joints[i as usize];
        let Some(j) = slot.as_mut() else { continue };
        let valid = j.joint.is_some_and(|id| joint_is_valid(&world, id));
        if !keep(j.id) {
            if let Some(id) = j.joint.filter(|_| valid) {
                destroy_joint(&mut world, id, false);
            }
            *slot = None;
        } else if !valid {
            // A body it joined went with its entity: it waits for one again.
            j.joint = None;
        }
    }
    joint_live.retain(|&i| joints[i as usize].is_some());
    touching.retain(|&(a, b)| keep(a) && keep(b));
    let mut out = Vec::new();
    let parts = Parts {
        entries: Live::Sparse(&entries),
        live: &live,
        cells: &cells,
        touching: &touching,
        joints: Live::Sparse(&joints),
        joint_live: &joint_live,
        anchor,
    };
    write(&world, parts, &mut out);
    Some(out)
}

/// Reads the server `state` holds into `world`, whatever it held before,
/// its geometry through `registry`: what the server knows. `None` when it
/// is not one this build saved, `world` then holding anything.
pub(crate) fn read(state: &[u8], world: &mut World, registry: &mut Registry) -> Option<Known> {
    let mut r = Reader(state);
    if r.take(4)? != MAGIC {
        return None;
    }
    let image = r.blob()?;
    let rdr = registry.of(r.blob()?)?;
    if !deserialize_into_shell(image, world, rdr) {
        return None;
    }
    // What a step leaves for the next to read, which no image holds: a
    // world read into steps on as a fresh one would.
    world.body_move_events.clear();
    world.sensor_begin_events.clear();
    world.contact_begin_events.clear();
    world.sensor_end_events.iter_mut().for_each(Vec::clear);
    world.contact_end_events.iter_mut().for_each(Vec::clear);
    world.contact_hit_events.clear();
    world.joint_events.clear();
    let mut entries: Vec<Option<Entry>> = Vec::new();
    let count = r.u32()? as usize;
    let mut live = Vec::with_capacity(count.min(state.len()));
    for _ in 0..count {
        let index = r.u32()?;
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
        if id.index() != index {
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
    let count = r.u32()? as usize;
    let mut cells = Vec::with_capacity(count.min(state.len()));
    for _ in 0..count {
        let hash = r.u64()?;
        let n = r.u32()? as usize;
        let mut removed = Vec::with_capacity(n.min(state.len()));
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
        cells.push(Cell {
            hash,
            removed,
            body,
            voxel,
        });
    }
    let count = r.u32()? as usize;
    let mut touching = Vec::with_capacity(count.min(state.len()));
    for _ in 0..count {
        touching.push((r.entity()?, r.entity()?));
    }
    let count = r.u32()? as usize;
    let mut joints: Vec<Option<JointEntry>> = Vec::new();
    let mut joint_live = Vec::with_capacity(count.min(state.len()));
    for _ in 0..count {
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
    let anchor = match r.u8()? {
        0 => None,
        _ => Some(r.body()?),
    };
    if let Some(body) = anchor {
        tag(world, body, STATIC);
    }
    r.0.is_empty().then_some(Known {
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
    fn blob(&mut self, b: &[u8]) {
        self.u32(b.len() as u32);
        self.bytes(b);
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
    fn blob(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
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
