//! The Native World of `viso::game`: entities, their bodies and tags, the
//! command buffer Simulation hooks write through, the physics step and the
//! seeded random source.
//!
//! A hook reads the world as it was committed and writes commands: `spawn`,
//! `walk`, `jump`, `teleport` and `remove` are buffered under the issuing
//! system, and a faulting hook's commands are discarded with its state writes.
//! The scheduler commits the buffer at fixed points of a tick, merged in
//! `(system, sequence)` order, so the result depends on system order alone,
//! never on which hook ran first:
//!
//! - `walk` and `jump` add up;
//! - `teleport` sets the position, the last one winning, and puts the body at
//!   rest; the frame does not interpolate across it;
//! - `remove` ends the entity, and every later command naming it is skipped;
//! - `spawn` returns the entity's [`EntityId`] at once; the body exists from
//!   the commit, so reads before it see nothing.
//!
//! An `EntityId` is a slot and a generation: a removed entity's slot is reused
//! with the next generation, so a stale id never names a new entity. Queries
//! list entities in allocation (commit) order.
//!
//! The physics step is the world's [`Physics`] engine's, [`Kinematic`]
//! unless the host installed another: behaviors steer first, the engine
//! moves the bodies, and the world reports the contacts that began, between
//! a character and a sensor or another character, earlier allocation first.
//!
//! The committed state is shared with snapshots and copied only when a commit
//! or step changes it.

use alloc::borrow::ToOwned;
use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::{Cell, Ref, RefCell};
use core::fmt;

use super::ecs::{self, Commands, ComponentId, ComponentStore, Hierarchy, Moment, Propagation};
use super::kit::Model;
use super::kit::steer::{self, Control};
use super::physics::{Kinematic, Physics, PhysicsError, StepBodies};
use viso_behavior::codec::{canonical_f32_bits, malformed, read_list, read_u32_varint, write_list};
use viso_behavior::native::{
    Determinism, NativeError, NativeFunction, NativeObject, NativeValue, Obj, SchemaTy, Vec3,
};
use viso_behavior::schema_enum;
use viso_behavior::{Aggregate, Value};
use viso_ende::{DecodeError, Decoder, Encoder};

mod records;

pub(crate) use records::FIELD_TYPES;
pub use records::{COMPONENT_DERIVE, EVENT_DERIVE};

/// Gravity, in metres per second squared.
pub const GRAVITY: f32 = 9.81;

/// How far apart two touching bodies may sit and still count as touching
/// across the other axes, absorbing rounding at a resolved contact.
const SKIN: f32 = 1e-3;

/// The highest ledge a character standing on the floor walks up onto, in
/// metres: a terrain terrace or a kerb, not a wall. A character lower than
/// twice this steps at most half its height.
pub const STEP_UP: f32 = 0.55;

/// An entity: its slot and the generation of the slot's current occupant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
#[repr(C)]
pub struct EntityId {
    index: u32,
    generation: u32,
}

impl EntityId {
    /// The full path of its native value type.
    pub const PATH: &'static str = "viso::game::EntityId";

    /// The entity in slot `index` of generation `generation`, for a host that
    /// names entities, as a host-side simulation reporting contacts does.
    pub const fn new(index: u32, generation: u32) -> EntityId {
        EntityId { index, generation }
    }

    /// Its slot.
    pub fn index(self) -> u32 {
        self.index
    }

    /// The generation of its slot.
    pub fn generation(self) -> u32 {
        self.generation
    }
}

impl fmt::Display for EntityId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.index, self.generation)
    }
}

impl NativeValue for EntityId {
    const TY: SchemaTy = SchemaTy::Value(EntityId::PATH);

    /// One integer, the generation over the slot: an id is passed, stored
    /// and compared without an allocation.
    fn from_value(value: &Value) -> Option<EntityId> {
        let Value::Int(bits) = *value else {
            return None;
        };
        let bits = bits as u64;
        Some(EntityId {
            index: bits as u32,
            generation: (bits >> 32) as u32,
        })
    }

    fn into_value(self) -> Value {
        Value::Int(((u64::from(self.generation) << 32) | u64::from(self.index)) as i64)
    }
}

/// A game tag: a variant index of the package's tag enum, below 64.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Tag(pub u32);

impl Tag {
    /// The most variants a tag enum has.
    pub const MAX: u32 = 64;

    pub(super) fn bit(self) -> u64 {
        1 << self.0
    }
}

impl NativeValue for Tag {
    const TY: SchemaTy = SchemaTy::Derived(GAME_TAG_DERIVE);

    fn from_value(value: &Value) -> Option<Tag> {
        value
            .as_int()
            .and_then(|i| u32::try_from(i).ok())
            .filter(|&i| i < Tag::MAX)
            .map(Tag)
    }

    fn into_value(self) -> Value {
        Value::Int(i64::from(self.0))
    }
}

schema_enum! {
    /// The default tags, used when a package derives no `GameTag` enum.
    GameTag = "viso::game::GameTag" {
        Player = "player", Enemy = "enemy", Ally = "ally", Coin = "coin",
        Pickup = "pickup", Hazard = "hazard", Goal = "goal",
        Projectile = "projectile", Platform = "platform", Trigger = "trigger",
    }
}

/// The derive that makes a unit-only enum the package's tags.
pub const GAME_TAG_DERIVE: &str = "GameTag";

/// What a body is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum BodyKind {
    /// A moving body that walks, jumps, falls and stands on blocks.
    #[default]
    Character,
    /// A solid that stops characters and never moves by itself.
    Block,
    /// A volume that stops nothing and reports characters entering it.
    Sensor,
}

impl BodyKind {
    fn from_index(index: i64) -> Option<BodyKind> {
        [BodyKind::Character, BodyKind::Block, BodyKind::Sensor]
            .get(usize::try_from(index).ok()?)
            .copied()
    }
}

/// What to spawn: a body's kind, place, half extents, tags and model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpawnDesc {
    kind: BodyKind,
    at: [f32; 3],
    half: [f32; 3],
    tags: u64,
    model: Model,
}

impl SpawnDesc {
    /// The full path of its native value type.
    pub const PATH: &'static str = "viso::game::SpawnDesc";

    /// A body of `kind` and full `size` at the origin, without tags; a
    /// negative size counts as its magnitude.
    pub fn new(kind: BodyKind, size: Vec3) -> SpawnDesc {
        let half = |v: f32| v.abs() * 0.5;
        SpawnDesc {
            kind,
            at: [0.0; 3],
            half: [half(size.x), half(size.y), half(size.z)],
            tags: 0,
            model: Model::Auto,
        }
    }

    /// The player-sized character: 0.8 × 1.8 × 0.8.
    pub fn player() -> SpawnDesc {
        SpawnDesc::new(BodyKind::Character, Vec3::new(0.8, 1.8, 0.8))
    }

    /// Placed with its centre at `at`.
    pub fn at(self, at: Vec3) -> SpawnDesc {
        SpawnDesc {
            at: at.to_array(),
            ..self
        }
    }

    /// Carrying `tag` as well.
    pub fn tag(self, tag: Tag) -> SpawnDesc {
        SpawnDesc {
            tags: self.tags | tag.bit(),
            ..self
        }
    }

    /// Drawn as `model`.
    pub fn model(self, model: Model) -> SpawnDesc {
        SpawnDesc { model, ..self }
    }
}

impl NativeValue for SpawnDesc {
    const TY: SchemaTy = SchemaTy::Value(SpawnDesc::PATH);

    fn from_value(value: &Value) -> Option<SpawnDesc> {
        let Value::Agg(agg) = value else {
            return None;
        };
        let [kind, ax, ay, az, hx, hy, hz, tags, model] = &agg.fields[..] else {
            return None;
        };
        let f = |v: &Value| v.as_float().map(|v| v as f32);
        Some(SpawnDesc {
            kind: BodyKind::from_index(kind.as_int()?)?,
            at: [f(ax)?, f(ay)?, f(az)?],
            half: [f(hx)?, f(hy)?, f(hz)?],
            tags: tags.as_int()? as u64,
            model: Model::from_index(model.as_int()?)?,
        })
    }

    fn into_value(self) -> Value {
        let f = |v: f32| Value::Float(f64::from(v));
        let [ax, ay, az] = self.at;
        let [hx, hy, hz] = self.half;
        Value::Agg(Rc::new(Aggregate {
            tag: 0,
            fields: viso_behavior::Fields::from([
                Value::Int(self.kind as i64),
                f(ax),
                f(ay),
                f(az),
                f(hx),
                f(hy),
                f(hz),
                Value::Int(self.tags as i64),
                Value::Int(self.model as i64),
            ]),
        }))
    }
}

/// The committed state of a world, column by slot.
#[derive(Debug, Clone, PartialEq, Default)]
pub(super) struct Bodies {
    /// The entity each slot's body is, or was: the slot is the entity's
    /// index, which the component store allocates.
    pub(super) ids: Vec<EntityId>,
    /// Whether the slot holds a live body.
    pub(super) alive: Vec<bool>,
    pub(super) kind: Vec<BodyKind>,
    pub(super) tags: Vec<u64>,
    pub(super) half: Vec<[f32; 3]>,
    pub(super) pos: Vec<[f32; 3]>,
    pub(super) prev: Vec<[f32; 3]>,
    pub(super) vel: Vec<[f32; 3]>,
    /// The committed `walk` (x, z) and `jump` (y) the next step consumes.
    pub(super) push: Vec<[f32; 3]>,
    pub(super) floor: Vec<bool>,
    /// The model each body is drawn as.
    pub(super) model: Vec<Model>,
    /// The horizontal direction each body faces, a unit `(x, z)`.
    pub(super) facing: Vec<[f32; 2]>,
    /// What steers each body besides its systems' `walk`.
    pub(super) control: Vec<Control>,
    /// Live slots in allocation order.
    pub(super) order: Vec<u32>,
    /// The pairs in contact after the last step, ascending.
    pub(super) contacts: Vec<(EntityId, EntityId)>,
}

impl Bodies {
    pub(super) fn slots(&self) -> usize {
        self.ids.len()
    }

    /// The slot of `id` if it names a live entity.
    fn live(&self, id: EntityId) -> Option<usize> {
        let slot = id.index as usize;
        (slot < self.slots() && self.alive[slot] && self.ids[slot] == id).then_some(slot)
    }

    pub(super) fn id(&self, slot: usize) -> EntityId {
        self.ids[slot]
    }

    /// Makes room for `slots` entity slots, the new ones empty.
    pub(super) fn grow(&mut self, slots: usize) {
        for slot in self.slots()..slots {
            self.ids.push(EntityId::new(slot as u32, 0));
            self.alive.push(false);
            self.kind.push(BodyKind::Character);
            self.tags.push(0);
            self.half.push([0.0; 3]);
            self.pos.push([0.0; 3]);
            self.prev.push([0.0; 3]);
            self.vel.push([0.0; 3]);
            self.push.push([0.0; 3]);
            self.floor.push(false);
            self.model.push(Model::Auto);
            self.facing.push(FORWARD);
            self.control.push(Control::None);
        }
    }

    /// Whether the slots overlap by more than nothing on `axis` and more than
    /// [`SKIN`] on the others.
    pub(super) fn overlap(&self, a: usize, b: usize, axis: usize) -> bool {
        (0..3).all(|i| {
            let reach = self.half[a][i] + self.half[b][i];
            let reach = if i == axis { reach } else { reach - SKIN };
            (self.pos[a][i] - self.pos[b][i]).abs() < reach
        })
    }

    /// Stops `slot`, moving at `speed` along `axis`, at the face of block
    /// `other`; a block below sets `on_floor`.
    pub(super) fn resolve(&mut self, slot: usize, other: usize, axis: usize, speed: f32) {
        let reach = self.half[slot][axis] + self.half[other][axis];
        if speed > 0.0 {
            self.pos[slot][axis] = self.pos[other][axis] - reach;
        } else {
            self.pos[slot][axis] = self.pos[other][axis] + reach;
            if axis == 1 {
                self.floor[slot] = true;
            }
        }
        self.vel[slot][axis] = 0.0;
    }

    /// Lifts `slot`, standing on the floor and moving along the horizontal
    /// `axis` into block `other`, onto the block's top when the ledge is no
    /// higher than [`STEP_UP`] (or half the character's height) and no block
    /// in `order` would overlap it there; whether it did.
    pub(super) fn step_up(
        &mut self,
        slot: usize,
        other: usize,
        axis: usize,
        order: &[u32],
    ) -> bool {
        // Over the ledge by no more than the skin, it would not stand on it.
        let reach = self.half[slot][axis] + self.half[other][axis];
        let depth = reach - (self.pos[slot][axis] - self.pos[other][axis]).abs();
        if !self.floor[slot] || depth <= SKIN {
            return false;
        }
        let half = self.half[slot][1];
        let feet = self.pos[slot][1] - half;
        let rise = self.pos[other][1] + self.half[other][1] - feet;
        if !(rise > 0.0 && rise <= STEP_UP.min(half)) {
            return false;
        }
        let from = self.pos[slot][1];
        self.pos[slot][1] = self.pos[other][1] + (half + self.half[other][1]);
        let blocked = order.iter().any(|&o| {
            let o = o as usize;
            self.kind[o] == BodyKind::Block && self.overlap(slot, o, axis)
        });
        if blocked {
            self.pos[slot][1] = from;
            return false;
        }
        self.vel[slot][1] = 0.0;
        true
    }

    /// Whether the slots overlap at all.
    pub(super) fn touch(&self, a: usize, b: usize) -> bool {
        (0..3).all(|i| (self.pos[a][i] - self.pos[b][i]).abs() < self.half[a][i] + self.half[b][i])
    }

    /// Checks the columns agree: equal lengths, each slot's entity of its
    /// index, and every live slot in order exactly once.
    pub(super) fn is_consistent(&self) -> bool {
        let n = self.slots();
        let lengths = [
            self.alive.len(),
            self.kind.len(),
            self.tags.len(),
            self.half.len(),
            self.pos.len(),
            self.prev.len(),
            self.vel.len(),
            self.push.len(),
            self.floor.len(),
            self.model.len(),
            self.facing.len(),
            self.control.len(),
        ];
        if lengths.iter().any(|&l| l != n) {
            return false;
        }
        let mut seen = vec![false; n];
        for &slot in &self.order {
            let slot = slot as usize;
            if slot >= n || seen[slot] || !self.alive[slot] {
                return false;
            }
            seen[slot] = true;
        }
        seen == self.alive
            && self
                .ids
                .iter()
                .enumerate()
                .all(|(slot, id)| id.index as usize == slot)
            && self.contacts.windows(2).all(|w| w[0] < w[1])
    }
}

impl Bodies {
    /// Writes the bodies canonically: slot by slot, floats by their bits.
    pub(super) fn encode(&self, enc: &mut Encoder) {
        let f = |enc: &mut Encoder, v: &[f32; 3]| {
            for &c in v {
                enc.write_u32(canonical_f32_bits(c));
            }
        };
        enc.write_varint(self.slots() as u64);
        for slot in 0..self.slots() {
            enc.write_varint(u64::from(self.ids[slot].generation));
            enc.write_bool(self.alive[slot]);
            enc.write_u8(self.kind[slot] as u8);
            enc.write_u64(self.tags[slot]);
            f(enc, &self.half[slot]);
            f(enc, &self.pos[slot]);
            f(enc, &self.prev[slot]);
            f(enc, &self.vel[slot]);
            f(enc, &self.push[slot]);
            enc.write_bool(self.floor[slot]);
            enc.write_u8(self.model[slot] as u8);
            for c in self.facing[slot] {
                enc.write_u32(canonical_f32_bits(c));
            }
            self.control[slot].encode(enc);
        }
        let id = |enc: &mut Encoder, id: &EntityId| {
            enc.write_varint(u64::from(id.index));
            enc.write_varint(u64::from(id.generation));
        };
        write_list(enc, &self.order, |enc, &s| enc.write_varint(u64::from(s)));
        write_list(enc, &self.contacts, |enc, (a, b)| {
            id(enc, a);
            id(enc, b);
        });
    }

    /// Reads bodies [`Bodies::encode`] wrote, checking they agree.
    pub(super) fn decode(dec: &mut Decoder<'_>) -> Result<Bodies, DecodeError> {
        fn f(dec: &mut Decoder<'_>) -> Result<[f32; 3], DecodeError> {
            let mut v = [0.0; 3];
            for c in &mut v {
                *c = f32::from_bits(dec.read_u32()?);
            }
            Ok(v)
        }
        fn id(dec: &mut Decoder<'_>) -> Result<EntityId, DecodeError> {
            Ok(EntityId {
                index: read_u32_varint(dec)?,
                generation: read_u32_varint(dec)?,
            })
        }
        let mut b = Bodies::default();
        for slot in 0..dec.read_varint()? {
            let slot = u32::try_from(slot).map_err(|_| malformed(dec))?;
            b.ids.push(EntityId::new(slot, read_u32_varint(dec)?));
            b.alive.push(dec.read_bool()?);
            let kind = BodyKind::from_index(i64::from(dec.read_u8()?));
            b.kind.push(kind.ok_or_else(|| malformed(dec))?);
            b.tags.push(dec.read_u64()?);
            b.half.push(f(dec)?);
            b.pos.push(f(dec)?);
            b.prev.push(f(dec)?);
            b.vel.push(f(dec)?);
            b.push.push(f(dec)?);
            b.floor.push(dec.read_bool()?);
            let model = Model::from_index(i64::from(dec.read_u8()?));
            b.model.push(model.ok_or_else(|| malformed(dec))?);
            let facing = [
                f32::from_bits(dec.read_u32()?),
                f32::from_bits(dec.read_u32()?),
            ];
            b.facing.push(facing);
            b.control.push(Control::decode(dec)?);
        }
        b.order = read_list(dec, read_u32_varint)?;
        b.contacts = read_list(dec, |dec| Ok((id(dec)?, id(dec)?)))?;
        if !b.is_consistent() {
            return Err(malformed(dec));
        }
        Ok(b)
    }
}

/// A buffered world command.
#[derive(Debug, Clone)]
pub(crate) enum Command {
    Spawn(EntityId, SpawnDesc),
    Walk(EntityId, f32, f32),
    Jump(EntityId, f32),
    Teleport(EntityId, [f32; 3]),
    /// Steers the entity by a behavior from the commit on, or stops one.
    Control(EntityId, Control),
    /// Adds to a vehicle's throttle and steer, making the entity one.
    Drive(EntityId, f32, f32),
}

/// The committed bodies as a Rust system reads them, by entity: every
/// body is an entity of the component store, so components and bodies
/// share ids. A body spawned this tick appears from its commit on.
#[derive(Debug, Clone, Copy)]
pub struct BodyView<'a> {
    b: &'a Bodies,
}

impl<'a> BodyView<'a> {
    pub(crate) fn new(b: &'a Bodies) -> BodyView<'a> {
        BodyView { b }
    }

    /// The live bodies.
    pub fn len(&self) -> usize {
        self.b.order.len()
    }

    /// Whether no body lives.
    pub fn is_empty(&self) -> bool {
        self.b.order.is_empty()
    }

    /// The live bodies' entities, in allocation order.
    pub fn ids(&self) -> impl ExactSizeIterator<Item = EntityId> + 'a {
        let b = self.b;
        b.order.iter().map(move |&slot| b.ids[slot as usize])
    }

    /// Whether `id` is a live body.
    pub fn contains(&self, id: EntityId) -> bool {
        self.b.live(id).is_some()
    }

    /// What `id` is, if it is a live body.
    pub fn kind(&self, id: EntityId) -> Option<BodyKind> {
        self.b.live(id).map(|s| self.b.kind[s])
    }

    /// Its tags, one bit per tag variant.
    pub fn tags(&self, id: EntityId) -> Option<u64> {
        self.b.live(id).map(|s| self.b.tags[s])
    }

    /// Whether it is a live body tagged `tag`.
    pub fn has_tag(&self, id: EntityId, tag: Tag) -> bool {
        self.tags(id).is_some_and(|t| t & tag.bit() != 0)
    }

    /// Its half extents, the collider's.
    pub fn half_extents(&self, id: EntityId) -> Option<[f32; 3]> {
        self.b.live(id).map(|s| self.b.half[s])
    }

    /// Its committed position.
    pub fn position(&self, id: EntityId) -> Option<[f32; 3]> {
        self.b.live(id).map(|s| self.b.pos[s])
    }

    /// Its velocity after the last step.
    pub fn velocity(&self, id: EntityId) -> Option<[f32; 3]> {
        self.b.live(id).map(|s| self.b.vel[s])
    }

    /// Whether it stood on something after the last step.
    pub fn on_floor(&self, id: EntityId) -> bool {
        self.b.live(id).is_some_and(|s| self.b.floor[s])
    }

    /// The horizontal direction it faces, a unit `(x, z)`.
    pub fn facing(&self, id: EntityId) -> Option<[f32; 2]> {
        self.b.live(id).map(|s| self.b.facing[s])
    }
}

/// Where a hook's commands start, to discard them when it faults.
#[derive(Debug, Clone, Copy)]
pub(super) struct Mark {
    commands: usize,
    reserved: u32,
    rng: u64,
    /// The writer marked and its component commands; none for a mark at a
    /// commit point, which a rollback returns to with no component command.
    components: Option<(usize, ecs::Mark)>,
}

/// A live entity as the frame draws it: [`GameWorld::extract`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Extracted {
    /// The entity.
    pub id: EntityId,
    /// Its body.
    pub kind: BodyKind,
    /// Its tags, one bit per tag variant.
    pub tags: u64,
    /// Its centre, interpolated between the last two ticks.
    pub position: Vec3,
    /// Its half extents.
    pub half_extents: Vec3,
    /// What it is drawn as.
    pub model: Model,
    /// The horizontal direction it faces, a unit `(x, z)`.
    pub facing: [f32; 2],
}

/// A game world, behind a `viso::game::GameWorld` handle.
#[derive(Debug)]
pub struct GameWorld {
    bodies: RefCell<Rc<Bodies>>,
    commands: RefCell<Vec<(usize, Command)>>,
    rng: Cell<u64>,
    /// The system whose hook is running, while one may write.
    writer: Cell<Option<usize>>,
    skipped: Cell<u64>,
    /// The engine stepping the bodies.
    physics: RefCell<Box<dyn Physics>>,
    contacts: RefCell<ContactScratch>,
    /// The component every body entity holds, which queries filter by.
    body: ComponentId,
    /// The committed components, shared with the snapshots holding them;
    /// the store allocates every entity, a body's among them.
    components: RefCell<Rc<ComponentStore>>,
    component_commands: RefCell<Commands>,
    /// The moment a commit lands at: what it changes is stamped with its
    /// tick, the events it sends land at it.
    moment: Cell<Moment>,
    /// The package's component and event records, bound to the store.
    records: RefCell<records::Records>,
    /// The tokens a record native lays a value out in, kept between calls.
    record_tokens: RefCell<Vec<ecs::Token>>,
}

/// The component every body entity holds.
pub const BODY: ComponentId = ComponentId(0);

/// The component type every body entity holds.
pub const BODY_COMPONENT: &str = "viso::game::Body";

/// A store holding no entity, with the body component registered first.
fn fresh_components() -> ComponentStore {
    let mut store = ComponentStore::new();
    let body = store
        .register(BODY_COMPONENT, &[])
        .expect("an empty store registers anything");
    debug_assert_eq!(body, BODY);
    store
}

impl Default for GameWorld {
    fn default() -> GameWorld {
        GameWorld::with_physics(0, Box::new(Kinematic::default()))
    }
}

/// Every live character's stable key and slot, `(tags, rank, slot)`, by
/// key.
fn character_keys(b: &Bodies) -> Vec<(u64, u32, usize)> {
    let mut characters: Vec<(u64, usize)> = b
        .order
        .iter()
        .map(|&slot| slot as usize)
        .filter(|&slot| b.kind[slot] == BodyKind::Character)
        .map(|slot| (b.tags[slot], slot))
        .collect();
    // A stable sort keeps allocation order among equal tags.
    characters.sort_by_key(|c| c.0);
    let mut keys: Vec<(u64, u32, usize)> = Vec::with_capacity(characters.len());
    for (tags, slot) in characters {
        let rank = match keys.last() {
            Some(&(last, rank, _)) if last == tags => rank + 1,
            _ => 0,
        };
        keys.push((tags, rank, slot));
    }
    keys
}

impl NativeObject for GameWorld {
    const PATH: &'static str = "viso::game::GameWorld";
}

impl GameWorld {
    /// An empty world drawing random numbers from `seed`, stepped by the
    /// built-in [`Kinematic`] engine.
    pub fn new(seed: u64) -> GameWorld {
        GameWorld::with_physics(seed, Box::new(Kinematic::default()))
    }

    /// An empty world drawing random numbers from `seed`, stepped by
    /// `physics`.
    pub fn with_physics(seed: u64, physics: Box<dyn Physics>) -> GameWorld {
        GameWorld {
            bodies: RefCell::default(),
            commands: RefCell::default(),
            rng: Cell::new(seed),
            writer: Cell::new(None),
            skipped: Cell::new(0),
            physics: RefCell::new(physics),
            contacts: RefCell::default(),
            body: BODY,
            components: RefCell::new(Rc::new(fresh_components())),
            component_commands: RefCell::default(),
            moment: Cell::new(Moment::default()),
            records: RefCell::default(),
            record_tokens: RefCell::default(),
        }
    }

    /// The engine's name and tier.
    pub fn physics(&self) -> (String, Determinism) {
        let physics = self.physics.borrow();
        (physics.name().to_owned(), physics.determinism())
    }

    /// A fresh engine of the kind stepping this world.
    pub(super) fn fork_physics(&self) -> Box<dyn Physics> {
        self.physics.borrow().fork()
    }

    /// What the engine keeps between steps, `None` when it cannot save it.
    pub(super) fn save_physics(&self) -> Option<alloc::rc::Rc<[u8]>> {
        self.physics.borrow().save().map(Into::into)
    }

    /// Whether `id` names a live entity.
    pub fn is_alive(&self, id: EntityId) -> bool {
        self.components.borrow().is_alive(id)
    }

    /// The position of `id` at the last tick, if it is alive.
    pub fn position(&self, id: EntityId) -> Option<Vec3> {
        let bodies = self.bodies.borrow();
        bodies
            .live(id)
            .map(|slot| Vec3::from_array(bodies.pos[slot]))
    }

    /// The position of `id` drawn `alpha` of the way from the previous tick
    /// to the last, if it is alive.
    pub fn interpolated(&self, id: EntityId, alpha: f32) -> Option<Vec3> {
        let bodies = self.bodies.borrow();
        bodies.live(id).map(|slot| {
            Vec3::from_array(bodies.prev[slot]).lerp(Vec3::from_array(bodies.pos[slot]), alpha)
        })
    }

    /// The live entities in allocation order.
    pub fn entities(&self) -> Vec<EntityId> {
        let bodies = self.bodies.borrow();
        bodies
            .order
            .iter()
            .map(|&s| bodies.id(s as usize))
            .collect()
    }

    /// Every live entity, in allocation order, as drawn `alpha` of the way
    /// from the previous tick to the last, into `out`, which it clears.
    pub fn extract(&self, alpha: f32, out: &mut Vec<Extracted>) {
        out.clear();
        let bodies = self.bodies.borrow();
        out.extend(bodies.order.iter().map(|&slot| {
            let slot = slot as usize;
            Extracted {
                id: bodies.id(slot),
                kind: bodies.kind[slot],
                tags: bodies.tags[slot],
                position: Vec3::from_array(bodies.prev[slot])
                    .lerp(Vec3::from_array(bodies.pos[slot]), alpha),
                half_extents: Vec3::from_array(bodies.half[slot]),
                model: bodies.model[slot],
                facing: bodies.facing[slot],
            }
        }));
    }

    /// Commands skipped because the entity they named was not alive at their
    /// commit.
    pub fn skipped_commands(&self) -> u64 {
        self.skipped.get() + self.components.borrow().skipped()
    }

    /// Lets `system`'s hook write.
    pub(super) fn open(&self, system: usize) {
        self.writer.set(Some(system));
    }

    /// Ends the running hook's writes.
    pub(super) fn close(&self) {
        self.writer.set(None);
    }

    /// A mark at a commit point.
    pub(super) fn mark(&self) -> Mark {
        Mark {
            commands: self.commands.borrow().len(),
            reserved: self.component_commands.borrow().reserved(),
            rng: self.rng.get(),
            components: None,
        }
    }

    /// A mark before `writer` runs.
    pub(super) fn mark_for(&self, writer: usize) -> Mark {
        Mark {
            components: Some((writer, self.component_commands.borrow().mark(writer))),
            ..self.mark()
        }
    }

    /// Discards the commands and draws since `mark`.
    pub(super) fn rollback(&self, mark: Mark) {
        self.commands.borrow_mut().truncate(mark.commands);
        self.rng.set(mark.rng);
        let mut components = self.component_commands.borrow_mut();
        components.set_reserved(mark.reserved);
        match mark.components {
            Some((writer, at)) => components.discard(writer, at),
            None => components.clear(),
        }
    }

    /// The committed components.
    pub fn components(&self) -> Ref<'_, ComponentStore> {
        Ref::map(self.components.borrow(), |c| &**c)
    }

    /// Starts the components afresh, as a rebuilt world does: only the
    /// body component registered.
    pub(super) fn reset_components(&self) {
        self.restore_components(Rc::new(fresh_components()));
    }

    /// The committed components, shared.
    pub(super) fn component_store(&self) -> Rc<ComponentStore> {
        self.components.borrow().clone()
    }

    /// Replaces the committed components, dropping any buffered component
    /// command.
    pub(super) fn restore_components(&self, components: Rc<ComponentStore>) {
        *self.components.borrow_mut() = components;
        self.component_commands.borrow_mut().clear();
    }

    /// Runs `f` on the committed components, as a start registering
    /// component types does.
    pub(super) fn with_components_mut<R>(&self, f: impl FnOnce(&mut ComponentStore) -> R) -> R {
        f(Rc::make_mut(&mut self.components.borrow_mut()))
    }

    /// Discards what writer `writer` wrote of components since `mark`.
    pub(super) fn discard_components(&self, writer: usize, mark: ecs::Mark) {
        self.component_commands.borrow_mut().discard(writer, mark);
    }

    /// Runs `f` with the component commands over the committed components.
    pub(super) fn with_commands<R>(
        &self,
        f: impl FnOnce(&ComponentStore, &mut Commands) -> R,
    ) -> R {
        let store = self.components.borrow();
        let mut commands = self.component_commands.borrow_mut();
        f(&store, &mut commands)
    }

    pub(super) fn rng(&self) -> u64 {
        self.rng.get()
    }

    /// The committed state, shared.
    pub(super) fn bodies(&self) -> Rc<Bodies> {
        self.bodies.borrow().clone()
    }

    /// Runs `f` on the committed state, as a test checks it.
    #[cfg(test)]
    pub(super) fn with_bodies<R>(&self, f: impl FnOnce(&mut Bodies) -> R) -> R {
        self.physics.borrow_mut().statics_changed();
        f(Rc::make_mut(&mut self.bodies.borrow_mut()))
    }

    /// Replaces the committed state, the random state and what the engine
    /// keeps, dropping any buffered command; without the engine's state (a
    /// snapshot of an engine that cannot save, or a fresh world) the engine
    /// starts afresh over the restored bodies.
    ///
    /// # Errors
    ///
    /// The engine's state did not load: the engine starts afresh.
    pub(super) fn restore(
        &self,
        bodies: Rc<Bodies>,
        rng: u64,
        physics: Option<&[u8]>,
    ) -> Result<(), PhysicsError> {
        let loaded = {
            let mut engine = self.physics.borrow_mut();
            let loaded = match physics {
                Some(state) => engine.load(state),
                None => Ok(()),
            };
            if physics.is_none() || loaded.is_err() {
                *engine = engine.fork();
            }
            engine.statics_changed();
            loaded
        };
        *self.bodies.borrow_mut() = bodies;
        self.rng.set(rng);
        self.commands.borrow_mut().clear();
        self.component_commands.borrow_mut().clear();
        loaded
    }

    /// Puts each character with a counterpart in `old` where that one was:
    /// its position, previous position, velocity and floor contact. A
    /// character's stable key is its tags and its rank among the live
    /// characters with the same tags, in allocation order. Returns the
    /// characters moved.
    pub(super) fn carry_characters(&self, old: &Bodies) -> u32 {
        let from = character_keys(old);
        let to = character_keys(&self.bodies.borrow());
        let mut bodies = self.bodies.borrow_mut();
        let b = Rc::make_mut(&mut bodies);
        let mut moved = 0;
        for (tags, rank, slot) in to {
            let Ok(i) = from.binary_search_by_key(&(tags, rank), |k| (k.0, k.1)) else {
                continue;
            };
            let at = from[i].2;
            b.pos[slot] = old.pos[at];
            b.prev[slot] = old.prev[at];
            b.vel[slot] = old.vel[at];
            b.floor[slot] = old.floor[at];
            b.facing[slot] = old.facing[at];
            moved += 1;
        }
        moved
    }

    fn writer(&self) -> Result<usize, NativeError> {
        self.writer
            .get()
            .ok_or_else(|| NativeError::new("the world changes only in a Simulation hook"))
    }

    /// Buffers `control` for `id`: a behavior steering it from the commit
    /// on, or none.
    pub(super) fn control(&self, id: EntityId, control: Control) -> Result<(), NativeError> {
        self.push(Command::Control(id, control))
    }

    /// Buffers a vehicle's throttle and steer for `id`.
    pub(super) fn drive(&self, id: EntityId, throttle: f32, steer: f32) -> Result<(), NativeError> {
        let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
        self.push(Command::Drive(id, finite(throttle), finite(steer)))
    }

    pub(super) fn push(&self, command: Command) -> Result<(), NativeError> {
        let system = self.writer()?;
        self.commands.borrow_mut().push((system, command));
        Ok(())
    }

    /// Buffers `commands` as writer `writer`'s, in order: a Rust system's.
    pub(super) fn extend_commands(&self, writer: usize, commands: &mut Vec<Command>) {
        self.commands
            .borrow_mut()
            .extend(commands.drain(..).map(|c| (writer, c)));
    }

    /// Reserves the next free slot and buffers its spawn.
    pub(super) fn spawn(&self, desc: SpawnDesc) -> Result<EntityId, NativeError> {
        let system = self.writer()?;
        let id = {
            let store = self.components.borrow();
            let mut commands = self.component_commands.borrow_mut();
            commands
                .spawn_now(&store, system, &[(self.body, &[])])
                .map_err(|_| NativeError::new("the world has no free entity slot"))?
        };
        self.commands
            .borrow_mut()
            .push((system, Command::Spawn(id, desc)));
        Ok(id)
    }

    /// Reserves the next free slot for an entity with no body and no
    /// component: what `set` gives components.
    pub(super) fn create(&self) -> Result<EntityId, NativeError> {
        let system = self.writer()?;
        let store = self.components.borrow();
        self.component_commands
            .borrow_mut()
            .spawn_now(&store, system, &[])
            .map_err(|_| NativeError::new("the world has no free entity slot"))
    }

    /// Ends `id`, its body and its components, at the commit.
    pub(super) fn remove(&self, id: EntityId) -> Result<(), NativeError> {
        let system = self.writer()?;
        let store = self.components.borrow();
        self.component_commands
            .borrow_mut()
            .writer(&store, system)
            .despawn(id);
        Ok(())
    }

    /// The next random 64 bits.
    fn next(&self) -> Result<u64, NativeError> {
        self.writer()?;
        Ok(draw(&self.rng))
    }

    /// The facing of `id`, if it is alive.
    pub fn facing(&self, id: EntityId) -> Option<[f32; 2]> {
        let bodies = self.bodies.borrow();
        bodies.live(id).map(|slot| bodies.facing[slot])
    }

    /// A uniform `F64` in `[0, 1)`.
    pub(super) fn random(&self) -> Result<f64, NativeError> {
        Ok((self.next()? >> 11) as f64 * (1.0 / (1u64 << 53) as f64))
    }

    /// A uniform integer in `[low, high)`, without bias.
    pub(super) fn random_range(&self, low: i64, high: i64) -> Result<i64, NativeError> {
        if low >= high {
            return Err(NativeError::new(format!(
                "the range {low}..{high} is empty"
            )));
        }
        let span = (i128::from(high) - i128::from(low)) as u64;
        let floor = span.wrapping_neg() % span;
        loop {
            let wide = u128::from(self.next()?) * u128::from(span);
            if (wide as u64) >= floor {
                return Ok((i128::from(low) + (wide >> 64) as i128) as i64);
            }
        }
    }

    /// Makes the next commits land at `point` of `tick`.
    pub(super) fn stamp(&self, tick: u64, point: u8) {
        self.moment.set(Moment::new(tick, point));
    }

    /// Makes the next commits land at `point` of the tick running.
    pub(super) fn enter(&self, point: u8) {
        let tick = self.moment.get().tick;
        self.moment.set(Moment::new(tick, point));
    }

    /// Recomputes the global poses of the entity hierarchy, if the
    /// components hold one, stamped with the tick running.
    pub(super) fn propagate(&self, p: &mut Propagation) {
        let mut components = self.components.borrow_mut();
        let Some(h) = Hierarchy::find(&components) else {
            return;
        };
        if components.globals_differ(&h, p) {
            let tick = self.moment.get().tick as u32;
            Rc::make_mut(&mut components).apply_globals(&h, p, tick);
        }
    }

    /// The moment the next commit lands at.
    pub(super) fn moment(&self) -> Moment {
        self.moment.get()
    }

    /// Starts tick `tick`: every body's previous position becomes its
    /// current one.
    pub(super) fn begin_tick(&self, tick: u64, point: u8) {
        self.stamp(tick, point);
        // No reader reads an event older than a tick.
        let oldest = Moment::new(tick, 0).tick_before();
        let mut components = self.components.borrow_mut();
        if components.has_events_before(oldest) {
            Rc::make_mut(&mut components).prune_events(oldest);
        }
        drop(components);
        let mut bodies = self.bodies.borrow_mut();
        if bodies.prev != bodies.pos {
            let bodies = Rc::make_mut(&mut bodies);
            bodies.prev.copy_from_slice(&bodies.pos);
        }
    }

    /// Commits the buffered commands in `(system, sequence)` order.
    pub(super) fn commit(&self) {
        let committed = {
            let mut commands = self.component_commands.borrow_mut();
            let any = !commands.is_empty();
            if any {
                let mut store = self.components.borrow_mut();
                Rc::make_mut(&mut store).commit(&mut commands, self.moment.get());
            }
            any
        };
        let store = self.components.borrow();
        let despawned = if committed { store.despawned() } else { &[] };
        let mut commands = self.commands.borrow_mut();
        if commands.is_empty() && despawned.is_empty() {
            return;
        }
        // A stable sort keeps each system's issue order.
        commands.sort_by_key(|&(system, _)| system);
        let mut bodies = self.bodies.borrow_mut();
        let b = Rc::make_mut(&mut bodies);
        b.grow(store.slots());
        let mut removed = false;
        let mut blocks_moved = false;
        let mut skipped = 0;
        // An entity the commit ended takes its body with it.
        for &id in despawned {
            if let Some(slot) = b.live(id) {
                blocks_moved |= b.kind[slot] == BodyKind::Block;
                b.alive[slot] = false;
                b.control[slot] = Control::None;
                removed = true;
            }
        }
        for (_, mut command) in commands.drain(..) {
            // A Rust system names the bodies it spawns by pending ids.
            match &mut command {
                Command::Spawn(id, _)
                | Command::Walk(id, ..)
                | Command::Jump(id, _)
                | Command::Teleport(id, _)
                | Command::Control(id, _)
                | Command::Drive(id, ..) => *id = store.resolve_spawned(*id),
            }
            let target = match command {
                Command::Spawn(id, desc) => {
                    // Spawned and ended in one commit, it never lives.
                    if !store.is_alive(id) {
                        continue;
                    }
                    blocks_moved |= desc.kind == BodyKind::Block;
                    let slot = id.index as usize;
                    b.ids[slot] = id;
                    b.alive[slot] = true;
                    b.kind[slot] = desc.kind;
                    b.tags[slot] = desc.tags;
                    b.half[slot] = desc.half;
                    b.pos[slot] = desc.at;
                    b.prev[slot] = desc.at;
                    b.vel[slot] = [0.0; 3];
                    b.push[slot] = [0.0; 3];
                    b.floor[slot] = false;
                    b.model[slot] = desc.model;
                    b.facing[slot] = FORWARD;
                    b.control[slot] = Control::None;
                    b.order.push(id.index);
                    continue;
                }
                Command::Walk(id, ..)
                | Command::Jump(id, _)
                | Command::Teleport(id, _)
                | Command::Control(id, _)
                | Command::Drive(id, ..) => id,
            };
            let Some(slot) = b.live(target) else {
                skipped += 1;
                continue;
            };
            if matches!(command, Command::Teleport(..)) {
                blocks_moved |= b.kind[slot] == BodyKind::Block;
            }
            match command {
                Command::Spawn(..) => unreachable!("spawns commit above"),
                Command::Walk(_, x, z) => {
                    b.push[slot][0] += x;
                    b.push[slot][2] += z;
                }
                Command::Jump(_, speed) => b.push[slot][1] += speed,
                Command::Teleport(_, to) => {
                    b.pos[slot] = to;
                    b.prev[slot] = to;
                    b.vel[slot] = [0.0; 3];
                    b.floor[slot] = false;
                    b.control[slot].halt();
                }
                Command::Control(_, control) => {
                    b.control[slot] = control.anchored(b.pos[slot]);
                }
                Command::Drive(_, throttle, steer) => match &mut b.control[slot] {
                    Control::Vehicle(v) => {
                        v.throttle += throttle;
                        v.steer += steer;
                    }
                    other => {
                        *other = Control::Vehicle(steer::Vehicle {
                            speed: 0.0,
                            throttle,
                            steer,
                        });
                    }
                },
            }
        }
        if removed {
            let Bodies { order, alive, .. } = b;
            order.retain(|&s| alive[s as usize]);
        }
        self.skipped.set(self.skipped.get() + skipped);
        if blocks_moved {
            self.physics.borrow_mut().statics_changed();
        }
    }

    /// Steps the bodies `dt` seconds with the world's physics and appends
    /// the contacts that began to `began`, earlier allocation first in each
    /// pair and pairs in allocation order. Behaviors steer the characters
    /// first; then the physics moves the bodies and reports what overlaps;
    /// then each mover faces its motion.
    pub(super) fn step(&self, dt: f32, began: &mut Vec<(EntityId, EntityId)>) {
        let mut bodies = self.bodies.borrow_mut();
        if bodies.order.is_empty() {
            return;
        }
        let b = Rc::make_mut(&mut bodies);
        let order = core::mem::take(&mut b.order);
        steer::steer(b, &order, dt, &self.rng);
        let scratch = &mut *self.contacts.borrow_mut();
        scratch.pairs.clear();
        self.physics.borrow_mut().step(
            &mut StepBodies { b, order: &order },
            dt,
            &mut scratch.pairs,
        );
        steer::settle(b, &order);
        scratch.began(b, &order, began);
        b.order = order;
    }
}

/// Scratch for finding the contacts of a step that began.
#[derive(Debug, Default)]
struct ContactScratch {
    /// The overlapping pairs by allocation order.
    pairs: Vec<(u32, u32)>,
    /// Each contact's identity and place in `pairs`.
    sorted: Vec<((EntityId, EntityId), u32)>,
    /// Whether each of `pairs` began.
    new: Vec<bool>,
}

impl ContactScratch {
    /// Orders `pairs`, appends the ones the last step's contacts lack to
    /// `began` and makes them `b`'s contacts.
    fn began(&mut self, b: &mut Bodies, order: &[u32], began: &mut Vec<(EntityId, EntityId)>) {
        for pair in &mut self.pairs {
            *pair = (pair.0.min(pair.1), pair.0.max(pair.1));
        }
        self.pairs.sort_unstable();
        self.pairs.dedup();
        // The contacts by identity, merged with the last step's to mark the
        // ones that began, which are reported in allocation order.
        let id = |r: u32| b.id(order[r as usize] as usize);
        self.sorted.clear();
        self.sorted.extend(
            self.pairs
                .iter()
                .zip(0..)
                .map(|(&(i, j), n)| ((id(i), id(j)), n)),
        );
        self.sorted.sort_unstable_by_key(|e| e.0);
        self.new.clear();
        self.new.resize(self.pairs.len(), false);
        let mut last = b.contacts.iter().peekable();
        for &(pair, n) in &self.sorted {
            while last.next_if(|&&old| old < pair).is_some() {}
            self.new[n as usize] = last.next_if(|&&old| old == pair).is_none();
        }
        began.extend(
            self.pairs
                .iter()
                .zip(&self.new)
                .filter(|&(_, &new)| new)
                .map(|(&(i, j), _)| (id(i), id(j))),
        );
        b.contacts.clear();
        b.contacts.extend(self.sorted.iter().map(|&(pair, _)| pair));
    }
}

/// The way a body faces until it moves: `-z`, away from a default camera.
const FORWARD: [f32; 2] = [0.0, -1.0];

/// The next 64 bits of the SplitMix64 sequence at `state`.
pub(super) fn draw(state: &Cell<u64>) -> u64 {
    let next = state.get().wrapping_add(0x9e37_79b9_7f4a_7c15);
    state.set(next);
    let mut z = next;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn dead(id: EntityId) -> NativeError {
    NativeError::new(format!("entity {id} is not alive"))
}

fn live(this: &GameWorld, id: EntityId) -> Result<usize, NativeError> {
    this.bodies.borrow().live(id).ok_or_else(|| dead(id))
}

/// A world native: it reads or writes the world, so it is not
/// `deterministic`, yet it reproduces on every target.
const fn world(f: NativeFunction) -> NativeFunction {
    f.reproducible(Determinism::CrossPlatform)
}

pub(super) static GAME_WORLD_METHODS: [NativeFunction; 22] = [
    records::RECORD_METHODS[0],
    records::RECORD_METHODS[1],
    records::RECORD_METHODS[2],
    records::RECORD_METHODS[3],
    records::RECORD_METHODS[4],
    records::RECORD_METHODS[5],
    records::RECORD_METHODS[6],
    world(
        viso_behavior::native!(fn "is_alive" |_cx, this: Obj<GameWorld>, id: EntityId| -> bool {
            Ok(this.is_alive(id))
        }),
    ),
    world(
        viso_behavior::native!(fn "position" |_cx, this: Obj<GameWorld>, id: EntityId| -> Vec3 {
            this.position(id).ok_or_else(|| dead(id))
        }),
    ),
    world(
        viso_behavior::native!(fn "velocity" |_cx, this: Obj<GameWorld>, id: EntityId| -> Vec3 {
            let slot = live(&this, id)?;
            Ok(Vec3::from_array(this.bodies.borrow().vel[slot]))
        }),
    ),
    world(
        viso_behavior::native!(fn "on_floor" |_cx, this: Obj<GameWorld>, id: EntityId| -> bool {
            let bodies = this.bodies.borrow();
            Ok(bodies.live(id).is_some_and(|slot| bodies.floor[slot]))
        }),
    ),
    world(
        viso_behavior::native!(fn "has_tag" |_cx, this: Obj<GameWorld>, id: EntityId, tag: Tag| -> bool {
            let bodies = this.bodies.borrow();
            Ok(bodies.live(id).is_some_and(|slot| bodies.tags[slot] & tag.bit() != 0))
        }),
    ),
    world(
        viso_behavior::native!(fn "query" |_cx, this: Obj<GameWorld>, tag: Tag| -> Vec<EntityId> {
            let bodies = this.bodies.borrow();
            Ok(bodies
                .order
                .iter()
                .map(|&s| s as usize)
                .filter(|&s| bodies.tags[s] & tag.bit() != 0)
                .map(|s| bodies.id(s))
                .collect())
        }),
    ),
    world(
        viso_behavior::native!(fn "entities" |_cx, this: Obj<GameWorld>| -> Vec<EntityId> {
            Ok(this.entities())
        }),
    ),
    world(
        viso_behavior::native!(action "spawn" |_cx, this: Obj<GameWorld>, desc: SpawnDesc| -> EntityId {
            this.spawn(desc)
        }),
    ),
    world(
        viso_behavior::native!(action "create" |_cx, this: Obj<GameWorld>| -> EntityId {
            this.create()
        }),
    ),
    world(
        viso_behavior::native!(action "walk" |_cx, this: Obj<GameWorld>, id: EntityId, x: f64, z: f64| -> () {
            this.push(Command::Walk(id, x as f32, z as f32))
        }),
    ),
    world(
        viso_behavior::native!(action "jump" |_cx, this: Obj<GameWorld>, id: EntityId, speed: f64| -> () {
            this.push(Command::Jump(id, speed as f32))
        }),
    ),
    world(
        viso_behavior::native!(action "teleport" |_cx, this: Obj<GameWorld>, id: EntityId, to: Vec3| -> () {
            this.push(Command::Teleport(id, to.to_array()))
        }),
    ),
    world(
        viso_behavior::native!(action "remove" |_cx, this: Obj<GameWorld>, id: EntityId| -> () {
            this.remove(id)
        }),
    ),
    world(
        viso_behavior::native!(action "random" |_cx, this: Obj<GameWorld>| -> f64 {
            this.random()
        }),
    ),
    world(
        viso_behavior::native!(action "random_range" |_cx, this: Obj<GameWorld>, low: i64, high: i64| -> i64 {
            this.random_range(low, high)
        }),
    ),
];

pub(super) static SPAWN_DESC_METHODS: [NativeFunction; 8] = [
    viso_behavior::native!(fn "player" |_cx| -> SpawnDesc { Ok(SpawnDesc::player()) }).constant(),
    viso_behavior::native!(fn "prefab" |_cx, prefab: super::kit::Prefab| -> SpawnDesc {
        Ok(prefab.desc())
    })
    .constant(),
    viso_behavior::native!(fn "character" |_cx, size: Vec3| -> SpawnDesc {
        Ok(SpawnDesc::new(BodyKind::Character, size))
    })
    .constant(),
    viso_behavior::native!(fn "block" |_cx, size: Vec3| -> SpawnDesc {
        Ok(SpawnDesc::new(BodyKind::Block, size))
    })
    .constant(),
    viso_behavior::native!(fn "sensor" |_cx, size: Vec3| -> SpawnDesc {
        Ok(SpawnDesc::new(BodyKind::Sensor, size))
    })
    .constant(),
    viso_behavior::native!(fn "at" |_cx, this: SpawnDesc, at: Vec3| -> SpawnDesc { Ok(this.at(at)) })
        .deterministic(),
    viso_behavior::native!(fn "tag" |_cx, this: SpawnDesc, tag: Tag| -> SpawnDesc { Ok(this.tag(tag)) })
        .deterministic(),
    viso_behavior::native!(fn "model" |_cx, this: SpawnDesc, model: Model| -> SpawnDesc {
        Ok(this.model(model))
    })
    .deterministic(),
];
