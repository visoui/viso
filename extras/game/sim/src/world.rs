//! The Native World of `viso::game`: one entity space in a paged store, the
//! physics state among its components, the physics step and the seeded
//! random source.
//!
//! A Simulation hook is a transaction over the store:
//!
//! - component writes go in place and are logged: `walk` and `jump` add to
//!   the `Character`'s `walk` and `jump`, `teleport` sets the `Transform`,
//!   `set` replaces a component the entity holds; a later system of the
//!   phase reads what an earlier one wrote;
//! - structural commands (`spawn`, `create`, `remove`, `set` of a component
//!   the entity lacks, `unset`) go into the hook's command buffer and commit
//!   at the phase's commit point, merged in system order;
//! - `spawn` returns the entity's [`EntityId`] at once; it is alive from the
//!   commit;
//! - a faulting hook's writes are undone from the log, newest first, and
//!   its commands, reservations and draws are dropped.
//!
//! An `EntityId` is a slot and a generation: a removed entity's slot is
//! reused with the next generation, so a stale id never names a new entity.
//! Queries list entities in query order: by component set (the sets by
//! their sorted component ids), then region, then row.
//!
//! The physics step loads the bodies (entities holding a `Transform`, a
//! `Body` and a `Collider`) into the engine's scratch, steps them with the
//! world's [`Physics`] engine, [`Arcade`] unless the host installed
//! another, and writes back what moved; the world reports the contacts that
//! began, between a character and a sensor or another character, earlier in
//! query order first.

use alloc::boxed::Box;
use alloc::format;
use alloc::rc::Rc;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::{Cell, Ref, RefCell};

use viso_behavior::Value;
use viso_behavior::native::{
    Determinism, Generic, ModelRef, NativeError, NativeFunction, NativeObject, NativeValue, Obj,
    SchemaTy, TypeKey, TypeParam, Vec3,
};
use viso_behavior::schema_enum;
use viso_ende::{Decoder, Encoder};
use viso_math::{Quat, Vec2};

pub use super::entity::EntityId;
use super::kit::{Model, Sprite};
use super::physics::{Arcade, Physics, PhysicsError, PhysicsStep, PhysicsSync, PhysicsWrite};
use super::scene::SceneKey;
use super::snapshot::EngineState;
use crate::storage::{
    Commands, Component, ComponentId, RegionGrid, Resource, ResourceId, RowTemplate, Stamp, Store,
    TableId, Txn, UndoLog,
};
use alloc::sync::Arc;

mod activity;
mod bodies;
pub(crate) mod components;
mod cursor;
mod fork;
mod geometry;
mod handle;
pub(crate) mod motion;
pub(crate) mod nav;
pub(crate) mod origin;
mod query;
mod records;
mod shape;
mod slots;
mod statics;
mod stream;

pub use activity::ActivityConfig;
pub use motion::{Play, Playing};
pub use nav::{NavAgent, NavAgentShape, NavLink, NavLinkKind, NavState, NavStats, Paths};
pub use slots::{RenderSlot, RenderSlots};
pub(crate) use statics::static_key;
pub use statics::{Removed, ResidentCell, ResidentStatic, StaticCellKey, StaticCells};
pub use stream::{
    LevelReload, StreamCell, StreamCells, StreamConfig, StreamError, StreamStats, Streamed,
};

pub(crate) use bodies::{BlockBox, Bodies};
pub use components::{
    Appearance, AssetModel, Body, Bone, Carve, Carved, Character, Collider, Facing,
    GlobalTransform, Joint, Keyed, NOBODY, Parent, Ragdoll, Tags, Transform, Tube, Vehicle,
    Velocity, VoxelEdit, VoxelTerrain,
};
pub(crate) use cursor::CURSOR_METHODS;
pub use geometry::CollisionShape;
pub(crate) use handle::PHYSICS;
pub use handle::WorldPhysics;
pub(crate) use query::QUERY_METHODS;
pub(crate) use records::FIELD_TYPES;
pub use records::{COMPONENT_DERIVE, EVENT_DERIVE};
pub use shape::{Shape, ShapeKind};

/// Gravity, in metres per second squared.
pub const GRAVITY: f32 = 9.81;

/// How far apart two touching bodies may sit and still count as touching
/// across the other axes, absorbing rounding at a resolved contact.
pub(crate) const SKIN: f32 = 1e-3;

/// The highest ledge a character standing on the floor walks up onto, in
/// metres: a terrain terrace or a kerb, not a wall. A character lower than
/// twice this steps at most half its height.
pub const STEP_UP: f32 = 0.55;

/// The phases of a tick, as stamps number them.
pub(crate) const START_PHASE: u8 = 0;
pub(crate) const FIXED_PHASE: u8 = 1;
pub(crate) const PRE_PHASE: u8 = 2;
pub(crate) const PHYSICS_PHASE: u8 = 3;
pub(crate) const COLLISION_PHASE: u8 = 4;
pub(crate) const POST_PHASE: u8 = 5;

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

schema_enum! {
    /// What a joint lets its bodies do: turn about its axis (`hinge`), turn
    /// every way about its anchor (`ball`), keep their distance
    /// (`distance`), hold together (`weld`), slide along its axis
    /// (`slider`), spin about its axis on a sprung axle (`wheel`), or be
    /// driven toward each other's pose (`motor`).
    JointKind = "viso::game::physics::JointKind" {
        Hinge = "hinge", Ball = "ball", Distance = "distance", Weld = "weld",
        Slider = "slider", Wheel = "wheel", Motor = "motor",
    }
}

/// A joint bundle's joint.
#[derive(Debug, Clone, Copy, PartialEq)]
struct JointSpec {
    kind: JointKind,
    a: EntityId,
    b: EntityId,
    axis: [f32; 3],
    limit: Option<[f32; 2]>,
    /// Speed and force.
    motor: [f32; 2],
    /// Hertz and damping.
    spring: [f32; 2],
}

impl JointSpec {
    fn bits(&self) -> [u32; 15] {
        let [lo, hi] = self.limit.unwrap_or([0.0; 2]);
        [
            self.kind as u32,
            self.a.index(),
            self.a.generation(),
            self.b.index(),
            self.b.generation(),
            self.axis[0].to_bits(),
            self.axis[1].to_bits(),
            self.axis[2].to_bits(),
            u32::from(self.limit.is_some()),
            lo.to_bits(),
            hi.to_bits(),
            self.motor[0].to_bits(),
            self.motor[1].to_bits(),
            self.spring[0].to_bits(),
            self.spring[1].to_bits(),
        ]
    }
}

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
    /// A rigid body that falls, is pushed and, under a rigid engine, turns
    /// and stacks.
    Dynamic,
    /// A body moved by its velocity alone, which nothing pushes.
    Kinematic,
}

impl BodyKind {
    /// The kind of index `index`, as `Body.kind` holds it.
    pub fn from_index(index: i64) -> Option<BodyKind> {
        [
            BodyKind::Character,
            BodyKind::Block,
            BodyKind::Sensor,
            BodyKind::Dynamic,
            BodyKind::Kinematic,
        ]
        .get(usize::try_from(index).ok()?)
        .copied()
    }
}

/// What to spawn: an optional body (its kind and half extents), its place,
/// tags and model, and the package's components.
#[derive(Debug, Clone, PartialEq)]
pub struct Bundle {
    body: Option<(BodyKind, [f32; 3])>,
    /// The body's collider but for its bounding half extents.
    surface: Surface,
    /// Its rotation, as a quaternion's `x`, `y`, `z` and `w`.
    turn: [f32; 4],
    /// Its transform's uniform scale.
    scale: f32,
    at: Option<[f32; 3]>,
    tags: u64,
    model: Model,
    /// The glTF model's resource id, 0 for none.
    asset: u64,
    /// Its stable scene key, 0 for none.
    key: u64,
    /// The package's components: each record's key and value.
    parts: Vec<(i64, Value)>,
    /// A joint bundle's joint.
    joint: Option<JointSpec>,
    /// What it is drawn as in a flat view.
    sprite: Option<Sprite>,
}

/// Whether `a` and `b` are the same value bit for bit: floats by their
/// bits, closures and handles never.
fn same_bits(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Nil, Value::Nil) => true,
        (Value::Int(a), Value::Int(b)) => a == b,
        (Value::Float(a), Value::Float(b)) => a.to_bits() == b.to_bits(),
        (Value::Str(a), Value::Str(b)) => a == b,
        (Value::List(a), Value::List(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(a, b)| same_bits(a, b))
        }
        (Value::Agg(a), Value::Agg(b)) => {
            a.tag == b.tag
                && a.fields.len() == b.fields.len()
                && a.fields
                    .iter()
                    .zip(b.fields.iter())
                    .all(|(a, b)| same_bits(a, b))
        }
        _ => false,
    }
}

/// No rotation, as a bundle's turn holds it.
const IDENTITY: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// What a collider is but for its bounding box: its shape, the asset of
/// its geometry, its material, whether its body is a bullet and whether
/// it is one-way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Surface {
    pub(crate) shape: ShapeKind,
    pub(crate) density: f32,
    pub(crate) friction: f32,
    pub(crate) bounce: f32,
    pub(crate) asset: u64,
    pub(crate) bullet: bool,
    pub(crate) one_way: bool,
    /// Drawn only: a static item nothing collides with.
    pub(crate) decor: bool,
}

impl Surface {
    /// A box of density 1, friction 0.5 and no bounce.
    pub(crate) const BOX: Surface = Surface {
        shape: ShapeKind::Cuboid,
        density: 1.0,
        friction: 0.5,
        bounce: 0.0,
        asset: 0,
        bullet: false,
        one_way: false,
        decor: false,
    };

    /// Its shape and material.
    fn bits(&self) -> [u32; 4] {
        [
            self.shape as u32,
            self.density.to_bits(),
            self.friction.to_bits(),
            self.bounce.to_bits(),
        ]
    }

    /// Whether it has an asset's geometry, is a bullet, one-way or decor.
    fn special(&self) -> bool {
        self.asset != 0 || self.bullet || self.one_way || self.decor
    }

    /// Whether it is a bullet (1), one-way (2) and decor (4).
    fn flags(&self) -> u8 {
        u8::from(self.bullet) | u8::from(self.one_way) << 1 | u8::from(self.decor) << 2
    }
}

impl Bundle {
    /// Whether it spawns what `other` does, but for where: a place given
    /// or not. Floats compare by their bits, as the rows hold them: `-0.0`
    /// is not `0.0`.
    fn like(&self, other: &Bundle) -> bool {
        let bits = |b: &Option<(BodyKind, [f32; 3])>| b.map(|(k, h)| (k, h.map(f32::to_bits)));
        self.at.is_some() == other.at.is_some()
            && bits(&self.body) == bits(&other.body)
            && self.surface.bits() == other.surface.bits()
            && self.surface.asset == other.surface.asset
            && self.surface.flags() == other.surface.flags()
            && self.turn.map(f32::to_bits) == other.turn.map(f32::to_bits)
            && self.scale.to_bits() == other.scale.to_bits()
            && self.tags == other.tags
            && self.model == other.model
            && self.asset == other.asset
            && self.key == other.key
            && self.joint.map(|j| j.bits()) == other.joint.map(|j| j.bits())
            && self.sprite.map(|s| s.bits()) == other.sprite.map(|s| s.bits())
            && (self.joint.is_none()
                || self.at.map(|a| a.map(f32::to_bits)) == other.at.map(|a| a.map(f32::to_bits)))
            && self.parts.len() == other.parts.len()
            && self
                .parts
                .iter()
                .zip(&other.parts)
                .all(|(a, b)| a.0 == b.0 && same_bits(&a.1, &b.1))
    }

    /// The full path of its native value type.
    pub const PATH: &'static str = "viso::game::Bundle";

    /// A body of `kind` and full `size` at the origin, without tags; a
    /// negative size counts as its magnitude.
    pub fn new(kind: BodyKind, size: Vec3) -> Bundle {
        let half = |v: f32| v.abs() * 0.5;
        Bundle {
            body: Some((kind, [half(size.x), half(size.y), half(size.z)])),
            ..Bundle::empty()
        }
    }

    /// No body and no component.
    pub fn empty() -> Bundle {
        Bundle {
            body: None,
            surface: Surface::BOX,
            turn: IDENTITY,
            scale: 1.0,
            at: None,
            tags: 0,
            model: Model::Auto,
            asset: 0,
            key: 0,
            parts: Vec::new(),
            joint: None,
            sprite: None,
        }
    }

    /// A joint of `kind` between `a` and `b` (`NOBODY` for the world),
    /// holding where it is placed, else midway between their centres as it
    /// is made, about or along the y axis.
    pub fn joint(kind: JointKind, a: EntityId, b: EntityId) -> Bundle {
        Bundle {
            joint: Some(JointSpec {
                kind,
                a,
                b,
                axis: [0.0, 1.0, 0.0],
                limit: None,
                motor: [0.0; 2],
                spring: [0.0; 2],
            }),
            ..Bundle::empty()
        }
    }

    fn joined(mut self, f: impl FnOnce(&mut JointSpec)) -> Bundle {
        if let Some(j) = &mut self.joint {
            f(j);
        }
        self
    }

    /// A joint turning about or sliding along `axis`.
    pub fn axis(self, axis: Vec3) -> Bundle {
        self.joined(|j| j.axis = axis.to_array())
    }

    /// A joint kept between `lower` and `upper`: degrees for a hinge's
    /// angle and a ball's cone (`upper`), metres for a slider's, a wheel's
    /// suspension and a distance.
    pub fn limits(self, lower: f32, upper: f32) -> Bundle {
        self.joined(|j| j.limit = Some([lower, upper]))
    }

    /// A joint driven at `speed` (degrees or metres a second) by at most
    /// `force` (newtons, or newton-metres turning).
    pub fn motor(self, speed: f32, force: f32) -> Bundle {
        self.joined(|j| j.motor = [speed, force])
    }

    /// A joint sprung at `hertz`, damped by `damping` (1 is critical).
    pub fn spring(self, hertz: f32, damping: f32) -> Bundle {
        self.joined(|j| j.spring = [hertz, damping])
    }

    /// The player-sized character: 0.8 × 1.8 × 0.8.
    pub fn player() -> Bundle {
        Bundle::new(BodyKind::Character, Vec3::new(0.8, 1.8, 0.8))
    }

    /// A body of `kind` and `shape`.
    pub fn shaped(kind: BodyKind, shape: Shape) -> Bundle {
        Bundle {
            body: Some((kind, shape.half)),
            surface: Surface {
                shape: shape.kind,
                asset: shape.asset,
                ..Surface::BOX
            },
            ..Bundle::empty()
        }
    }

    /// A body kept from passing through moving bodies too: continuous
    /// collision against them as against static ones, for what flies fast.
    pub fn bullet(mut self) -> Bundle {
        self.surface.bullet = true;
        self
    }

    /// Solid from above only: what comes down onto its top stands on it,
    /// what comes up from below or in from a side passes through. A
    /// platform to jump up through.
    pub fn one_way(mut self) -> Bundle {
        self.surface.one_way = true;
        self
    }

    /// Whether it is [`one_way`](Self::one_way).
    pub fn is_one_way(&self) -> bool {
        self.surface.one_way
    }

    /// Drawn only, as a static item: nothing collides with it, walks on it
    /// or paths round it. A tree's leaves and twigs, a bush, a decal. An
    /// entity's body collides whatever it is.
    pub fn decor(mut self) -> Bundle {
        self.surface.decor = true;
        self
    }

    /// Whether it is [`decor`](Self::decor).
    pub fn is_decor(&self) -> bool {
        self.surface.decor
    }

    /// With its collider's density, in kilograms per cubic metre.
    pub fn density(mut self, density: f32) -> Bundle {
        self.surface.density = density.max(0.0);
        self
    }

    /// With its collider's friction.
    pub fn friction(mut self, friction: f32) -> Bundle {
        self.surface.friction = friction.max(0.0);
        self
    }

    /// With its collider's bounce, 0 for none and 1 for all.
    pub fn bounce(mut self, bounce: f32) -> Bundle {
        self.surface.bounce = bounce.clamp(0.0, 1.0);
        self
    }

    /// Turned `degrees` about `axis`, after the turns it had.
    pub fn turn(mut self, axis: Vec3, degrees: f32) -> Bundle {
        let length = axis.length();
        if length > 0.0 && length.is_finite() && degrees.is_finite() {
            // `libm`'s sine and cosine: the same bits on every target.
            let half = degrees.to_radians() * 0.5;
            let (sin, cos) = libm::sincosf(half);
            let a = axis * (sin / length);
            let by = Quat {
                x: a.x,
                y: a.y,
                z: a.z,
                w: cos,
            };
            let [x, y, z, w] = self.turn;
            let r = by.mul(Quat { x, y, z, w });
            self.turn = [r.x, r.y, r.z, r.w];
        }
        self
    }

    /// Scaled by `scale` about its centre, drawn and parenting so (its
    /// collider is the size it is given); at least a hundredth, and a
    /// scale not finite is none.
    pub fn scale(self, scale: f32) -> Bundle {
        if !scale.is_finite() {
            return self;
        }
        Bundle {
            scale: scale.max(0.01),
            ..self
        }
    }

    /// Its transform, placed at `at`.
    fn transform(&self, at: Vec3) -> Transform {
        Transform {
            at,
            rot: self.rotation(),
            scale: self.scale,
        }
    }

    /// Turned to `rot` in place of the turns it had.
    pub(crate) fn turned_to(mut self, rot: Quat) -> Bundle {
        self.turn = [rot.x, rot.y, rot.z, rot.w];
        self
    }

    /// Its rotation.
    pub fn rotation(&self) -> Quat {
        let [x, y, z, w] = self.turn;
        Quat { x, y, z, w }
    }

    /// Placed with its centre at `at`.
    pub fn at(self, at: Vec3) -> Bundle {
        Bundle {
            at: Some(at.to_array()),
            ..self
        }
    }

    /// Carrying `tag` as well.
    pub fn tag(self, tag: Tag) -> Bundle {
        Bundle {
            tags: self.tags | tag.bit(),
            ..self
        }
    }

    /// Drawn as `model`.
    pub fn model(self, model: Model) -> Bundle {
        Bundle { model, ..self }
    }

    /// Drawn as the glTF model `asset`, its Kit model shown until the model
    /// is resident.
    pub fn asset(self, asset: ModelRef) -> Bundle {
        Bundle {
            asset: asset.0,
            ..self
        }
    }

    /// Under the stable scene key `key`, which a World Rebuild finds it by.
    pub fn key(self, key: SceneKey) -> Bundle {
        Bundle { key: key.0, ..self }
    }

    /// Its stable scene key, if it has one.
    pub fn scene_key(&self) -> Option<SceneKey> {
        (self.key != 0).then_some(SceneKey(self.key))
    }

    /// With the package's component of record `key`, `value`, replacing one
    /// of that record it held.
    fn with(mut self, key: i64, value: Value) -> Bundle {
        self.parts.retain(|(k, _)| *k != key);
        self.parts.push((key, value));
        self
    }

    /// What it is, if it is a body.
    pub fn kind(&self) -> Option<BodyKind> {
        self.body.map(|(kind, _)| kind)
    }

    /// Where its centre is placed, if it is.
    pub fn placed(&self) -> Option<[f32; 3]> {
        self.at
    }

    /// A body's half extents.
    pub fn half_extents(&self) -> Option<[f32; 3]> {
        self.body.map(|(_, half)| half)
    }

    /// The Kit model it is drawn as, `auto` resolved by its kind.
    pub fn drawn_as(&self) -> Model {
        match self.body {
            Some((kind, _)) => self.model.resolve(kind),
            None => self.model,
        }
    }

    /// The glTF model's resource id, 0 for none.
    pub fn asset_id(&self) -> u64 {
        self.asset
    }

    /// Drawn as `sprite` in a flat view, and as nothing in the scene but
    /// for a model it is given.
    pub fn sprite(self, sprite: Sprite) -> Bundle {
        Bundle {
            sprite: Some(sprite),
            model: match self.model {
                Model::Auto => Model::Hidden,
                model => model,
            },
            ..self
        }
    }

    /// What it is drawn as in a flat view.
    pub fn sprite_of(&self) -> Option<&Sprite> {
        self.sprite.as_ref()
    }

    /// Writes what it spawns, canonically: the same bytes on every platform
    /// for bundles that spawn the same rows.
    pub(crate) fn write_canonical(&self, enc: &mut Encoder) {
        match self.body {
            Some((kind, half)) => {
                enc.write_u8(kind as u8 + 1);
                half.iter().for_each(|&v| enc.write_f32(v));
            }
            None => enc.write_u8(0),
        }
        match self.at {
            Some(at) => {
                enc.write_bool(true);
                at.iter().for_each(|&v| enc.write_f32(v));
            }
            None => enc.write_bool(false),
        }
        enc.write_u64(self.tags);
        enc.write_varint(self.model as u64);
        enc.write_u64(self.asset);
        enc.write_u64(self.key);
        enc.write_varint(self.parts.len() as u64);
        for (key, value) in &self.parts {
            enc.write_varint(key.cast_unsigned());
            viso_behavior::codec::write_value(enc, value);
        }
        // An unturned box of the default surface writes nothing more: the
        // bundles of before write as they did.
        let surface = self.surface.bits() != Surface::BOX.bits();
        let turned = self.turn.map(f32::to_bits) != IDENTITY.map(f32::to_bits);
        let joint = self.joint.is_some();
        let special = self.surface.special();
        let sprite = self.sprite.is_some();
        let scaled = self.scale.to_bits() != 1.0f32.to_bits();
        if surface || turned || joint || special || sprite || scaled {
            enc.write_u8(
                u8::from(surface)
                    | u8::from(turned) << 1
                    | u8::from(joint) << 2
                    | u8::from(special) << 3
                    | u8::from(sprite) << 4
                    | u8::from(scaled) << 5,
            );
        }
        if surface {
            self.surface.bits().iter().for_each(|&v| enc.write_u32(v));
        }
        if special {
            enc.write_u64(self.surface.asset);
            enc.write_u8(self.surface.flags());
        }
        if turned {
            self.turn.iter().for_each(|&v| enc.write_f32(v));
        }
        if let Some(j) = &self.joint {
            enc.write_u8(j.kind as u8);
            write_id(enc, j.a);
            write_id(enc, j.b);
            j.axis.iter().for_each(|&v| enc.write_f32(v));
            enc.write_bool(j.limit.is_some());
            j.limit
                .unwrap_or([0.0; 2])
                .iter()
                .chain(&j.motor)
                .chain(&j.spring)
                .for_each(|&v| enc.write_f32(v));
        }
        if let Some(s) = &self.sprite {
            s.write(enc);
        }
        if scaled {
            enc.write_f32(self.scale);
        }
    }
}

impl NativeValue for Bundle {
    const TY: SchemaTy = SchemaTy::Value(Bundle::PATH);

    fn from_value(value: &Value) -> Option<Bundle> {
        let Value::Agg(agg) = value else {
            return None;
        };
        let [
            kind,
            ax,
            ay,
            az,
            hx,
            hy,
            hz,
            placed,
            tags,
            model,
            asset,
            key,
            parts,
            shape,
            density,
            friction,
            bounce,
            tx,
            ty,
            tz,
            tw,
            joint,
            shape_asset,
            bullet,
            sprite,
            scale,
        ] = &agg.fields[..]
        else {
            return None;
        };
        let f = |v: &Value| v.as_float().map(|v| v as f32);
        let kind = kind.as_int()?;
        let body = match kind {
            -1 => None,
            k => Some((BodyKind::from_index(k)?, [f(hx)?, f(hy)?, f(hz)?])),
        };
        let Value::List(parts) = parts else {
            return None;
        };
        let parts = parts
            .iter()
            .map(|p| match p {
                Value::Agg(pair) => match &pair.fields[..] {
                    [key, value] => Some((key.as_int()?, value.clone())),
                    _ => None,
                },
                _ => None,
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Bundle {
            body,
            at: (placed.as_int()? != 0).then_some([f(ax)?, f(ay)?, f(az)?]),
            tags: tags.as_int()? as u64,
            model: Model::from_index(model.as_int()?)?,
            asset: asset.as_int()?.cast_unsigned(),
            key: key.as_int()?.cast_unsigned(),
            parts,
            surface: Surface {
                shape: ShapeKind::from_index(shape.as_int()?)?,
                density: f(density)?,
                friction: f(friction)?,
                bounce: f(bounce)?,
                asset: shape_asset.as_int()?.cast_unsigned(),
                bullet: bullet.as_int()? & 1 != 0,
                one_way: bullet.as_int()? & 2 != 0,
                decor: bullet.as_int()? & 4 != 0,
            },
            turn: [f(tx)?, f(ty)?, f(tz)?, f(tw)?],
            scale: f(scale)?,
            joint: match joint {
                Value::Nil => None,
                Value::Agg(j) => {
                    let [
                        kind,
                        a,
                        b,
                        x,
                        y,
                        z,
                        limited,
                        lo,
                        hi,
                        speed,
                        force,
                        hertz,
                        damping,
                    ] = &j.fields[..]
                    else {
                        return None;
                    };
                    Some(JointSpec {
                        kind: JointKind::from_value(kind)?,
                        a: EntityId::from_value(a)?,
                        b: EntityId::from_value(b)?,
                        axis: [f(x)?, f(y)?, f(z)?],
                        limit: (limited.as_int()? != 0).then_some([f(lo)?, f(hi)?]),
                        motor: [f(speed)?, f(force)?],
                        spring: [f(hertz)?, f(damping)?],
                    })
                }
                _ => return None,
            },
            sprite: match sprite {
                Value::Nil => None,
                s => Some(Sprite::from_value(s)?),
            },
        })
    }

    fn into_value(self) -> Value {
        let f = |v: f32| Value::Float(f64::from(v));
        let [ax, ay, az] = self.at.unwrap_or([0.0; 3]);
        let (kind, [hx, hy, hz]) = match self.body {
            Some((kind, half)) => (kind as i64, half),
            None => (-1, [0.0; 3]),
        };
        let parts: Vec<Value> = self
            .parts
            .into_iter()
            .map(|(key, value)| {
                Value::record(viso_behavior::Fields::from([Value::Int(key), value]))
            })
            .collect();
        Value::Agg(viso_behavior::Agg::new(
            0,
            viso_behavior::Fields::from([
                Value::Int(kind),
                f(ax),
                f(ay),
                f(az),
                f(hx),
                f(hy),
                f(hz),
                Value::Int(i64::from(self.at.is_some())),
                Value::Int(self.tags as i64),
                Value::Int(self.model as i64),
                Value::Int(self.asset.cast_signed()),
                Value::Int(self.key.cast_signed()),
                Value::List(Rc::new(parts)),
                Value::Int(self.surface.shape as i64),
                f(self.surface.density),
                f(self.surface.friction),
                f(self.surface.bounce),
                f(self.turn[0]),
                f(self.turn[1]),
                f(self.turn[2]),
                f(self.turn[3]),
                match self.joint {
                    None => Value::Nil,
                    Some(j) => {
                        let [lo, hi] = j.limit.unwrap_or([0.0; 2]);
                        Value::record(viso_behavior::Fields::from([
                            j.kind.into_value(),
                            j.a.into_value(),
                            j.b.into_value(),
                            f(j.axis[0]),
                            f(j.axis[1]),
                            f(j.axis[2]),
                            Value::Int(i64::from(j.limit.is_some())),
                            f(lo),
                            f(hi),
                            f(j.motor[0]),
                            f(j.motor[1]),
                            f(j.spring[0]),
                            f(j.spring[1]),
                        ]))
                    }
                },
                Value::Int(self.surface.asset.cast_signed()),
                Value::Int(i64::from(self.surface.flags())),
                self.sprite.map_or(Value::Nil, Sprite::into_value),
                f(self.scale),
            ]),
        ))
    }
}

fn write_id(enc: &mut Encoder, id: EntityId) {
    enc.write_varint(u64::from(id.index()));
    enc.write_varint(u64::from(id.generation()));
}

fn read_id(dec: &mut Decoder<'_>) -> Option<EntityId> {
    let index = u32::try_from(dec.read_varint().ok()?).ok()?;
    let generation = u32::try_from(dec.read_varint().ok()?).ok()?;
    Some(EntityId::new(index, generation))
}

/// The pairs of bodies in contact after the last step, ascending: what a
/// step's contacts are new against.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Contacts(pub(crate) Vec<(EntityId, EntityId)>);

impl Resource for Contacts {
    const NAME: &'static str = "viso::game::physics::Contacts";

    fn save(&self, out: &mut Vec<u8>) -> bool {
        let mut enc = Encoder::appending(core::mem::take(out));
        enc.write_varint(self.0.len() as u64);
        for &(a, b) in &self.0 {
            write_id(&mut enc, a);
            write_id(&mut enc, b);
        }
        *out = enc.into_bytes();
        true
    }

    fn load(bytes: &[u8]) -> Option<Contacts> {
        let mut dec = Decoder::new(bytes);
        let n = dec.read_count(1 << 24).ok()?;
        let mut out = Vec::with_capacity(n);
        for _ in 0..n {
            out.push((read_id(&mut dec)?, read_id(&mut dec)?));
        }
        dec.finish().ok()?;
        out.windows(2).all(|w| w[0] < w[1]).then_some(Contacts(out))
    }
}

/// The built-in components' and resources' ids, the same in every store a
/// world makes.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ids {
    pub(crate) transform: ComponentId,
    pub(crate) global: ComponentId,
    pub(crate) velocity: ComponentId,
    pub(crate) body: ComponentId,
    pub(crate) collider: ComponentId,
    pub(crate) character: ComponentId,
    pub(crate) tags: ComponentId,
    pub(crate) appearance: ComponentId,
    pub(crate) facing: ComponentId,
    pub(crate) parent: ComponentId,
    pub(crate) asset_model: ComponentId,
    pub(crate) keyed: ComponentId,
    pub(crate) joint: ComponentId,
    pub(crate) nav: ComponentId,
    pub(crate) sprite: ComponentId,
    pub(crate) static_cells: ResourceId,
    pub(crate) origin: ResourceId,
    pub(crate) playing: ResourceId,
    pub(crate) voxel_order: ResourceId,
}

impl Ids {
    /// The components the nav server reads.
    pub(crate) fn nav_ids(&self) -> nav::NavIds {
        nav::NavIds {
            nav: self.nav,
            character: self.character,
            transform: self.transform,
            body: self.body,
            collider: self.collider,
        }
    }

    /// The components that place an entity.
    pub(crate) fn placing(&self) -> components::Placing {
        components::Placing {
            transform: self.transform,
            child: Some((self.global, self.parent)),
        }
    }
}

/// A store holding no entity, the built-in components and resources
/// registered first.
pub(crate) fn fresh_store() -> (Store, Ids) {
    let mut s = Store::new();
    let c = |r: Result<ComponentId, _>| r.expect("an empty store registers anything");
    let transform = c(s.register::<Transform>());
    let global = c(s.register::<GlobalTransform>());
    let velocity = c(s.register::<Velocity>());
    let body = c(s.register::<Body>());
    let collider = c(s.register::<Collider>());
    let character = c(s.register::<Character>());
    let tags = c(s.register::<Tags>());
    let appearance = c(s.register::<Appearance>());
    let facing = c(s.register::<Facing>());
    // The kit's behaviors, in the place their ids always had.
    crate::kit::steer::register(&mut s);
    let ids = Ids {
        transform,
        global,
        velocity,
        body,
        collider,
        character,
        tags,
        appearance,
        facing,
        parent: c(s.register::<Parent>()),
        static_cells: ResourceId(0),
        origin: ResourceId(0),
        playing: ResourceId(0),
        voxel_order: ResourceId(0),
        asset_model: ComponentId(0),
        keyed: ComponentId(0),
        joint: ComponentId(0),
        nav: ComponentId(0),
        sprite: ComponentId(0),
    };
    let ids = Ids {
        joint: c(s.register::<Joint>()),
        ..ids
    };
    // After the others, so their ids stay as they were.
    let ids = Ids {
        asset_model: c(s.register::<AssetModel>()),
        keyed: c(s.register::<Keyed>()),
        ..ids
    };
    s.register_resource::<Contacts>();
    // Registered, so a revision decoded into a world yet to load a static
    // cell keeps its resident set; it saves nothing while none is.
    let ids = Ids {
        static_cells: s.register_resource::<StaticCells>(),
        ..ids
    };
    s.register_resource::<Streamed>();
    s.register_resource::<crate::storage::Activities>();
    // After the others, so their ids stay as they were.
    let ids = Ids {
        nav: c(s.register::<nav::NavAgent>()),
        ..ids
    };
    let ids = Ids {
        sprite: c(s.register::<Sprite>()),
        ..ids
    };
    // Registered, and held once a game sends an agent: a world without
    // one saves no paths.
    s.register_resource::<nav::Paths>();
    s.insert_resource(Contacts::default());
    // After the others, so their ids stay as they were; it saves nothing
    // while the origin never moved.
    let ids = Ids {
        origin: s.register_resource::<origin::Origin>(),
        ..ids
    };
    // After the others; it saves nothing while no clip is played.
    let ids = Ids {
        playing: s.register_resource::<motion::Playing>(),
        ..ids
    };
    // After the others, so their ids stay as they were.
    c(s.register::<Vehicle>());
    c(s.register::<Tube>());
    c(s.register::<Bone>());
    c(s.register::<Ragdoll>());
    c(s.register::<Carve>());
    c(s.register::<Carved>());
    c(s.register::<VoxelTerrain>());
    c(s.register::<VoxelEdit>());
    // After the others; it saves nothing while no voxel edit was made.
    let ids = Ids {
        voxel_order: s.register_resource::<crate::kit::dig::VoxelOrder>(),
        ..ids
    };
    (s, ids)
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
    /// The glTF model it is drawn as instead, by resource id; 0 for none.
    pub asset: u64,
    /// The horizontal direction it faces, a unit `(x, z)`.
    pub facing: [f32; 2],
}

/// Where a hook's writes start, to undo them when it faults.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HookMark {
    writer: usize,
    commands: usize,
    rng: u64,
    breaks: usize,
}

/// A page holding `Tags` as `tagged` last read it.
#[derive(Debug, Clone, Copy)]
struct TagPage {
    table: TableId,
    page: u32,
    rows: Stamp,
    tags: Stamp,
    union: u64,
    /// The write mark of the table's region when read.
    mark: u64,
}

/// A page of the posed entities as propagation last read it.
#[derive(Debug, Clone, Copy, PartialEq)]
struct PosePage {
    table: TableId,
    page: u32,
    rows: Stamp,
    parent: Stamp,
    transform: Stamp,
}

/// What propagating the global transforms keeps between ticks: the
/// hierarchy as last walked, parents first, and the buffers it reuses.
#[derive(Debug, Default)]
struct Propagation {
    /// Whether `pages`, `topo` and `up` describe the store.
    valid: bool,
    pages: Vec<PosePage>,
    /// Each page's `Transform` changed since the last propagation.
    dirty: Vec<bool>,
    /// The posed entities' slots, parents before children.
    topo: Vec<u32>,
    /// By slot: the parent's slot ([`u32::MAX`] for a root), the page in
    /// `pages`, the entity, and the global pose last written.
    up: Vec<u32>,
    page_of: Vec<u32>,
    id: Vec<EntityId>,
    global: Vec<Transform>,
    moved: Vec<bool>,
    // Scratch of a full walk. By slot: posed, with its parent if any.
    node: Vec<Option<Option<EntityId>>>,
    state: Vec<u8>,
    path: Vec<usize>,
    order: Vec<usize>,
}

/// A game world, behind a `viso::game::GameWorld` handle.
pub struct GameWorld {
    /// What moves the positions the kit holds as the origin moves.
    shifts: Vec<origin::Shift>,
    /// The seconds of a tick, as the scheduler steps it.
    tick_seconds: Cell<f32>,
    store: RefCell<Store>,
    /// The revision the tick started from: what the frame interpolates
    /// from.
    prev: RefCell<Store>,
    log: RefCell<UndoLog>,
    /// Each writer's structural commands, by writer.
    commands: RefCell<Vec<Commands>>,
    rng: Cell<u64>,
    /// The system whose hook is running, while one may write.
    writer: Cell<Option<usize>>,
    /// The stamp the running hook writes at.
    stamp: Cell<Stamp>,
    tick: Cell<u64>,
    phase: Cell<u8>,
    skipped: Cell<u64>,
    /// The engine stepping the bodies.
    physics: RefCell<Box<dyn Physics>>,
    /// What the plugins add to every fresh store.
    inits: RefCell<Vec<crate::plugin::WorldInit>>,
    /// How many times a revision was restored into it or an editor wrote
    /// it between ticks: the render slots read every page again.
    restores: Cell<u64>,
    /// The engine's state as last saved into a snapshot being reused.
    physics_scratch: RefCell<Vec<u8>>,
    spawn_scratch: RefCell<SpawnScratch>,
    /// The bundles spawned lately, most recent first, each with the
    /// template its spawns copy.
    templates: RefCell<Vec<SpawnTemplate>>,
    /// The static cells' data, and the resident ones as the step reads them.
    statics: RefCell<statics::StaticLibrary>,
    geometry: RefCell<geometry::GeometryLibrary>,
    /// The rigs of the models clips are played on.
    rigs: RefCell<motion::RigLibrary>,
    /// The module's cell size, which places static items in their cells.
    cell_size: Cell<Option<f32>>,
    /// The entities after the last regroup.
    grouped: Cell<usize>,
    /// The level streaming in, if one does.
    stream: RefCell<Option<stream::Streamer>>,
    /// The last tick a rollback session confirmed; `None` without one, when
    /// no tick runs again.
    confirmed: Cell<Option<u64>>,
    /// The oldest tick the dev history can go back to; `None` without one.
    history_from: Cell<Option<u64>>,
    /// How often the running hook runs and where among the ticks: one tick
    /// in `every`, spread by `offset`; what its queries' `changed` looks back
    /// to and which ticks they yield a reduced region on.
    pub(crate) hook_rate: Cell<(u32, u32)>,
    /// The ticks of events kept: the most ticks apart a reader runs.
    pub(crate) event_ticks: Cell<u64>,
    /// The tables each `.vs` query's components and exclusions match, kept
    /// while the store's tables stay.
    pub(crate) query_tables: RefCell<query::Matched>,
    /// `update`'s tables and where each one's rows are new from, kept for
    /// their buffers.
    update_tables: RefCell<Vec<u32>>,
    /// The walks of the cursors `for` loops dropped, buffers kept.
    cursor_walks: RefCell<Vec<cursor::Walk>>,
    update_sinces: RefCell<Vec<Option<crate::storage::Stamp>>>,
    /// How the default writer sets the regions' activity, if it does.
    activity: Cell<Option<ActivityConfig>>,
    /// The nav server's tiles and scratch.
    nav: RefCell<nav::NavCache>,
    /// The entities teleported this tick, which the frame does not
    /// interpolate, and by slot the entity last teleported there.
    breaks: RefCell<Vec<EntityId>>,
    broken: RefCell<Vec<Option<EntityId>>>,
    /// Each page holding `Tags`, in query order, with its stamps and the
    /// union of its rows' tags: what `tagged` skips a page by.
    tag_pages: RefCell<Vec<TagPage>>,
    propagation: RefCell<Propagation>,
    ids: Ids,
    /// The package's component and event records, bound to the store.
    records: RefCell<records::Records>,
    /// The store's registry the records were bound to last: while the
    /// store's is the same, binding them again changes nothing.
    bound: RefCell<Option<Arc<crate::storage::registry::Registry>>>,
    /// The component and event layouts the records were bound over and
    /// registered: what a page image of this world is written in, before
    /// the plugins' own.
    layout_prefix: Cell<Option<(usize, usize)>>,
    /// A record's bytes, kept between calls.
    scratch: RefCell<Vec<u8>>,
    /// The column kernels `update` ran, bound to their records.
    kernels: RefCell<Vec<query::BoundAt>>,
    /// The registers and captures of `update`'s kernel runs, one for each
    /// job.
    kernel_scratches: RefCell<Vec<viso_behavior::kernel::KernelScratch>>,
    /// The schedule's worker pool while a hook runs, else null: what
    /// `update` runs its pages on.
    pub(crate) workers: core::cell::Cell<*const crate::pool::Pool>,
    /// Whether an `update` since it was last cleared had pages enough to
    /// run them on the workers: its hook is best run alone, on all of them.
    pub(crate) spread: Cell<bool>,
}

impl core::fmt::Debug for GameWorld {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let store = self.store.borrow();
        f.debug_struct("GameWorld")
            .field("entities", &store.len())
            .field("stamp", &store.stamp())
            .field("rng", &self.rng.get())
            .finish_non_exhaustive()
    }
}

impl Default for GameWorld {
    fn default() -> GameWorld {
        GameWorld::with_physics(0, Box::new(Arcade::default()))
    }
}

impl NativeObject for GameWorld {
    const PATH: &'static str = "viso::game::GameWorld";
}

/// The bytes of `value`, a component registered as `c` in `store`, padding
/// as zeros.
fn record_into<T: Component>(store: &Store, c: ComponentId, value: &T, out: &mut Vec<u8>) {
    let layout = store.layout(c);
    out.clear();
    out.resize(layout.size as usize, 0);
    // SAFETY: `value` is a `T`, whose fields are written, of the layout `c`
    // was registered with.
    unsafe { crate::storage::store::copy_fields(layout, (value as *const T).cast(), out) };
}

/// What a spawn builds its records in: each part's component and its
/// record's place in `bytes`, and one record being written.
#[derive(Default)]
struct SpawnScratch {
    parts: Vec<(ComponentId, u32, u32)>,
    bytes: Vec<u8>,
    one: Vec<u8>,
}

impl SpawnScratch {
    /// Adds `value` as the record of `c`.
    fn part<T: Component>(&mut self, store: &Store, c: ComponentId, value: &T) {
        record_into(store, c, value, &mut self.one);
        self.push(c);
    }

    /// Adds the record in `one` as `c`'s.
    fn push(&mut self, c: ComponentId) {
        let at = self.bytes.len() as u32;
        self.parts.push((c, at, self.one.len() as u32));
        self.bytes.extend_from_slice(&self.one);
    }
}

/// How many bundles' templates a world keeps.
const TEMPLATES: usize = 16;

/// A bundle spawned lately: the template of its records, none for one whose
/// records name entities, and whether its place patches the transform.
struct SpawnTemplate {
    bundle: Bundle,
    template: Option<Arc<RowTemplate>>,
    placed: bool,
}

impl GameWorld {
    /// An empty world drawing random numbers from `seed`, stepped by the
    /// built-in [`Arcade`] engine.
    pub fn new(seed: u64) -> GameWorld {
        GameWorld::with_physics(seed, Box::new(Arcade::default()))
    }

    /// An empty world drawing random numbers from `seed`, stepped by
    /// `physics`.
    pub fn with_physics(seed: u64, physics: Box<dyn Physics>) -> GameWorld {
        let (store, ids) = fresh_store();
        let mut prev = Store::new();
        store.columns_into(&[ids.transform, ids.global], &mut prev);
        GameWorld {
            tick_seconds: Cell::new(1.0 / 60.0),
            prev: RefCell::new(prev),
            store: RefCell::new(store),
            log: RefCell::default(),
            commands: RefCell::default(),
            rng: Cell::new(seed),
            writer: Cell::new(None),
            stamp: Cell::new(Stamp(0)),
            tick: Cell::new(0),
            phase: Cell::new(START_PHASE),
            skipped: Cell::new(0),
            physics: RefCell::new(physics),
            inits: RefCell::default(),
            restores: Cell::new(0),
            physics_scratch: RefCell::default(),
            spawn_scratch: RefCell::default(),
            templates: RefCell::default(),
            statics: RefCell::default(),
            geometry: RefCell::default(),
            rigs: RefCell::default(),
            cell_size: Cell::new(None),
            grouped: Cell::new(0),
            stream: RefCell::new(None),
            confirmed: Cell::new(None),
            history_from: Cell::new(None),
            hook_rate: Cell::new((1, 0)),
            event_ticks: Cell::new(1),
            query_tables: RefCell::default(),
            update_tables: RefCell::default(),
            cursor_walks: RefCell::default(),
            update_sinces: RefCell::default(),
            activity: Cell::new(None),
            nav: RefCell::default(),
            breaks: RefCell::default(),
            broken: RefCell::default(),
            tag_pages: RefCell::default(),
            propagation: RefCell::default(),
            ids,
            records: RefCell::default(),
            bound: RefCell::default(),
            layout_prefix: Cell::new(None),
            scratch: RefCell::default(),
            kernels: RefCell::default(),
            kernel_scratches: RefCell::default(),
            workers: core::cell::Cell::new(core::ptr::null()),
            spread: Cell::new(false),
            shifts: alloc::vec![crate::kit::steer::SHIFT],
        }
    }

    /// The engine's name and tier.
    pub fn physics(&self) -> (String, Determinism) {
        let physics = self.physics.borrow();
        (physics.name().into(), physics.determinism())
    }

    /// Steps the world with `engine` from now on.
    pub(super) fn set_physics(&self, engine: Box<dyn Physics>) {
        *self.physics.borrow_mut() = engine;
        self.physics.borrow_mut().reset();
    }

    /// Adds `inits` to what every fresh store gets, and applies them to
    /// this one once its records are bound: what a plugin registers comes
    /// after the module's records, so it shifts none of their ids, and a
    /// level baked without the plugin lays out as this world.
    pub(super) fn add_inits(&self, inits: &[crate::plugin::WorldInit]) {
        if self.bound.borrow().is_some() {
            let mut store = self.store.borrow_mut();
            for init in inits {
                init(&mut store);
            }
        }
        self.inits.borrow_mut().extend_from_slice(inits);
    }

    /// What the plugins add to every fresh store.
    pub(super) fn inits(&self) -> Vec<crate::plugin::WorldInit> {
        self.inits.borrow().clone()
    }

    /// A fresh engine of the kind stepping this world.
    pub(super) fn fork_physics(&self) -> Box<dyn Physics> {
        self.physics.borrow().fork()
    }

    /// [`save_physics`](Self::save_physics) into `into`, reusing what it
    /// holds: the engine's held state refilled in place when no other
    /// snapshot shares it, its bytes kept when the engine's are the same.
    pub(super) fn save_physics_into(&self, into: &mut Option<EngineState>) {
        let physics = self.physics.borrow();
        if let Some(EngineState::Held(held)) = into
            && let Some(held) = Rc::get_mut(held)
            && physics.hold_into(held)
        {
            return;
        }
        if let Some(held) = physics.hold() {
            *into = Some(EngineState::Held(Rc::from(held)));
            return;
        }
        let mut scratch = self.physics_scratch.borrow_mut();
        scratch.clear();
        if !physics.save_into(&mut scratch) {
            *into = None;
            return;
        }
        let mut blobs = Vec::new();
        physics.blobs_of(&scratch, &mut blobs);
        let bytes = match into {
            Some(EngineState::Bytes(bytes, held)) => {
                // The blobs named seldom change: kept, a save allocates none.
                let same = held.len() == blobs.len()
                    && held.iter().zip(&blobs).all(|(a, b)| a.hash == b.hash);
                if !same {
                    *held = blobs.into();
                }
                bytes
            }
            _ => {
                *into = Some(EngineState::Bytes(Rc::new(scratch.clone()), blobs.into()));
                return;
            }
        };
        if bytes[..] == scratch[..] {
            return;
        }
        // The bytes it held, when no other snapshot shares them and they
        // are as long, take the new ones in place.
        match Rc::get_mut(bytes) {
            Some(held) if held.len() == scratch.len() => held.copy_from_slice(&scratch),
            _ => *bytes = Rc::new(scratch.clone()),
        }
    }

    /// The physics engine.
    pub(crate) fn engine(&self) -> Ref<'_, Box<dyn Physics>> {
        self.physics.borrow()
    }

    /// What the engine keeps between steps, `None` when it cannot save it.
    pub(super) fn save_physics(&self) -> Option<EngineState> {
        let physics = self.physics.borrow();
        match physics.hold() {
            Some(held) => Some(EngineState::Held(Rc::from(held))),
            None => physics.save().map(|bytes| {
                let mut blobs = Vec::new();
                physics.blobs_of(&bytes, &mut blobs);
                EngineState::Bytes(Rc::new(bytes), blobs.into())
            }),
        }
    }

    /// The store: every entity and component, the resources and events.
    pub fn store(&self) -> Ref<'_, Store> {
        self.store.borrow()
    }

    /// The store, for a write outside any hook.
    pub(crate) fn store_mut(&self) -> core::cell::RefMut<'_, Store> {
        self.store.borrow_mut()
    }

    /// Puts resource `value` in the world, as a host configuring its Rust
    /// systems does between ticks.
    pub fn insert_resource<R: Resource>(&self, value: R) {
        self.store.borrow_mut().insert_resource(value);
    }

    /// Runs `f` on the store, as the scheduler runs Rust systems over it.
    pub(crate) fn with_store<R>(&self, f: impl FnOnce(&mut Store) -> R) -> R {
        f(&mut self.store.borrow_mut())
    }

    /// Spawns `bundle` when the running Simulation hook commits: what a
    /// plugin's natives do to make the entities of the components it owns.
    ///
    /// # Errors
    ///
    /// Outside a Simulation hook.
    pub fn spawn_parts<B: crate::storage::Bundle>(
        &self,
        bundle: B,
    ) -> Result<EntityId, NativeError> {
        let writer = self.writer()?;
        self.with_commands(writer, |c| Ok(c.spawn(bundle)))
    }

    /// Gives `id` a `T` of `value`, in place of its own, when the running
    /// Simulation hook commits.
    ///
    /// # Errors
    ///
    /// Outside a Simulation hook.
    pub fn insert<T: Component>(&self, id: EntityId, value: T) -> Result<(), NativeError> {
        let writer = self.writer()?;
        self.with_commands(writer, |c| {
            c.insert(id, value);
            Ok(())
        })
    }

    /// `id`'s `T`, as the world holds it now.
    pub fn get<T: Component>(&self, id: EntityId) -> Option<T> {
        self.store.borrow().get::<T>(id).copied()
    }

    /// `id`'s `T` as the running Simulation hook leaves it: the one its
    /// commands give `id` at the commit, else the stored one; outside a
    /// hook, the stored one. What a plugin's natives read to build on what
    /// the same hook spawned or set.
    pub fn pending<T: Component>(&self, id: EntityId) -> Option<T> {
        match self.writer() {
            Ok(writer) => self.part_of(writer, id),
            Err(_) => self.get(id),
        }
    }

    /// Runs `f` on resource `R` in the running Simulation hook, undone with
    /// the hook if it fails; false when the world holds no `R`.
    ///
    /// # Errors
    ///
    /// Outside a Simulation hook.
    pub fn update_resource<R: Resource>(
        &self,
        f: impl FnOnce(&mut R),
    ) -> Result<bool, NativeError> {
        self.writer()?;
        let Some(id) = self.store.borrow().registry.resource::<R>() else {
            return Ok(false);
        };
        Ok(self.with_txn(|txn| txn.resource_mut::<R>(id).map(f).is_some()))
    }

    /// The seconds a tick steps.
    pub fn tick_seconds(&self) -> f32 {
        self.tick_seconds.get()
    }

    pub(crate) fn set_tick_seconds(&self, seconds: f32) {
        self.tick_seconds.set(seconds);
    }

    /// Whether `id` names a live entity.
    pub fn is_alive(&self, id: EntityId) -> bool {
        self.store.borrow().contains(id)
    }

    /// The position of `id`, if it is alive and placed.
    pub fn position(&self, id: EntityId) -> Option<Vec3> {
        self.store.borrow().get::<Transform>(id).map(|t| t.at)
    }

    /// The half extents of `id`'s collider, if it is alive and has one.
    pub fn half_extents(&self, id: EntityId) -> Option<Vec3> {
        self.store.borrow().get::<Collider>(id).map(|c| c.half)
    }

    /// The position of `id` drawn `alpha` of the way from the start of the
    /// tick to its end, if it is alive and placed.
    pub fn interpolated(&self, id: EntityId, alpha: f32) -> Option<Vec3> {
        let to = self.position(id)?;
        if self.is_broken(id) {
            return Some(to);
        }
        let from = self.prev.borrow().get::<Transform>(id).map_or(to, |t| t.at);
        Some(from.lerp(to, alpha))
    }

    /// The live entities in query order.
    pub fn entities(&self) -> Vec<EntityId> {
        let store = self.store.borrow();
        let mut out = Vec::with_capacity(store.len());
        for t in store.matching(&[], &[]) {
            let table = store.table(t);
            for p in 0..table.pages() {
                out.extend_from_slice(table.entities(p));
            }
        }
        out
    }

    /// The live entities tagged `tag`, in query order. A page none of whose
    /// rows holds the tag is skipped by the union of its tags, read again
    /// only when its rows or tags changed.
    pub fn tagged(&self, tag: Tag) -> Vec<EntityId> {
        let mut out = Vec::new();
        self.each_tagged(tag.bit(), |id| out.push(id));
        out
    }

    /// Keeps at most `bytes` of free pages for reuse (`[world]
    /// pool_bytes`), or the default 64 MiB for `None`.
    pub fn set_pool_bytes(&self, bytes: Option<u64>) {
        let bytes = bytes.map_or(crate::storage::page::RETAIN, |b| {
            usize::try_from(b).unwrap_or(usize::MAX)
        });
        self.store.borrow().pool.set_retain(bytes);
    }

    /// The live entities placed within `min..=max`, in query order: a root
    /// by its `Transform`, a child by its `GlobalTransform` (as of the last
    /// propagation). Each page's bounds are cached until it is written, so
    /// a page out of the box costs one comparison and its rows are not read.
    pub fn within(&self, min: Vec3, max: Vec3) -> Vec<EntityId> {
        let mut out = Vec::new();
        self.each_within(min, max, |id| out.push(id));
        out
    }

    /// Calls `f` with every live entity [`within`](Self::within) the box.
    pub(crate) fn each_within(&self, min: Vec3, max: Vec3, mut f: impl FnMut(EntityId)) {
        let store = self.store.borrow();
        let placing = self.ids.placing();
        for t in store.matching(&[], &[]) {
            let table = &store.tables[t.0 as usize];
            let Some(column) = placing.column(table) else {
                continue;
            };
            for p in 0..table.pages() {
                match placing.page_bounds(table, column, p) {
                    Some(b) if components::meets(b, min, max) => {}
                    _ => continue,
                }
                for (r, &id) in table.entities(p).iter().enumerate() {
                    if components::within(placing.at(table, column, p, r), min, max) {
                        f(id);
                    }
                }
            }
        }
    }

    /// Calls `f` with every live entity holding a tag of `bits`, in query
    /// order.
    pub(crate) fn each_tagged(&self, bits: u64, mut f: impl FnMut(EntityId)) {
        let store = self.store.borrow();
        let mut cache = self.tag_pages.borrow_mut();
        let mut k = 0;
        for t in store.matching(&[self.ids.tags], &[]) {
            let table = store.table(t);
            let (pages, mark) = (table.pages(), store.table_written(t));
            // Nothing wrote its region since: its pages' unions stand, and
            // only those holding a tag of `bits` are read.
            let same = pages > 0
                && cache
                    .get(k)
                    .is_some_and(|c| (c.table, c.page, c.mark) == (t, 0, mark))
                && cache
                    .get(k + pages - 1)
                    .is_some_and(|c| (c.table, c.page) == (t, pages as u32 - 1));
            if same {
                for p in 0..pages {
                    debug_assert_eq!(cache[k].rows, table.rows_stamp(p), "a marked page changed");
                    k += 1;
                    if cache[k - 1].union & bits == 0 {
                        continue;
                    }
                    let tags = table.column::<Tags>(p).unwrap_or_default();
                    for (&id, t) in table.entities(p).iter().zip(tags) {
                        if t.bits & bits != 0 {
                            f(id);
                        }
                    }
                }
                continue;
            }
            for p in 0..pages {
                let (rows, stamp) = (
                    table.rows_stamp(p),
                    table.stamp(self.ids.tags, p).unwrap_or(Stamp(0)),
                );
                let tags = table.column::<Tags>(p).unwrap_or_default();
                let fresh = cache.get(k).is_some_and(|c| {
                    (c.table, c.page, c.rows, c.tags) == (t, p as u32, rows, stamp)
                });
                if fresh {
                    cache[k].mark = mark;
                } else {
                    let page = TagPage {
                        table: t,
                        page: p as u32,
                        rows,
                        tags: stamp,
                        union: tags.iter().fold(0, |u, t| u | t.bits),
                        mark,
                    };
                    match cache.get_mut(k) {
                        Some(c) => *c = page,
                        None => cache.push(page),
                    }
                }
                k += 1;
                if cache[k - 1].union & bits == 0 {
                    continue;
                }
                for (&id, t) in table.entities(p).iter().zip(tags) {
                    if t.bits & bits != 0 {
                        f(id);
                    }
                }
            }
        }
        cache.truncate(k);
    }

    /// Whether `id` was teleported this tick.
    fn is_broken(&self, id: EntityId) -> bool {
        let slot = id.index() as usize;
        self.broken.borrow().get(slot).copied().flatten() == Some(id)
    }

    /// Has the render slots read every page again at their next sync, after
    /// a write between ticks whose stamp says nothing new.
    pub(crate) fn resync(&self) {
        self.restores.set(self.restores.get() + 1);
    }

    /// Whether a Simulation hook is running.
    pub(crate) fn in_hook(&self) -> bool {
        self.writer.get().is_some()
    }

    pub(crate) fn break_at(&self, id: EntityId) {
        let slot = id.index() as usize;
        let mut broken = self.broken.borrow_mut();
        if broken.len() <= slot {
            broken.resize(slot + 1, None);
        }
        broken[slot] = Some(id);
        self.breaks.borrow_mut().push(id);
    }

    /// Keeps the first `len` breaks.
    fn truncate_breaks(&self, len: usize) {
        let mut breaks = self.breaks.borrow_mut();
        if len >= breaks.len() {
            return;
        }
        let mut broken = self.broken.borrow_mut();
        for id in &breaks[len..] {
            broken[id.index() as usize] = None;
        }
        breaks.truncate(len);
        // A slot broken twice lost its entry with the later break.
        for &id in breaks.iter() {
            broken[id.index() as usize] = Some(id);
        }
    }

    /// Every live body, in query order, as drawn `alpha` of the way from
    /// the start of the tick to its end, into `out`, which it clears. A
    /// page whose rows the tick kept is read beside the same page of the
    /// tick's start, and one whose `Transform` it kept too is not
    /// interpolated at all; only a page whose rows changed looks its
    /// bodies up by entity.
    pub fn extract(&self, alpha: f32, out: &mut Vec<Extracted>) {
        out.clear();
        let ids = self.ids;
        self.poses(
            &[ids.transform, ids.body, ids.collider],
            alpha,
            |table, p, rows| {
                let body = table.column::<Body>(p).unwrap_or_default();
                let collider = table.column::<Collider>(p).unwrap_or_default();
                let tags = table.column::<Tags>(p);
                let appearance = table.column::<Appearance>(p);
                let asset = table.column::<AssetModel>(p);
                let facing = table.column::<Facing>(p);
                for (r, (id, position)) in rows.enumerate() {
                    let kind =
                        BodyKind::from_index(i64::from(body[r].kind)).unwrap_or(BodyKind::Block);
                    out.push(Extracted {
                        id,
                        kind,
                        tags: tags.map_or(0, |t| t[r].bits),
                        position,
                        half_extents: collider[r].half,
                        model: appearance
                            .and_then(|a| Model::from_index(i64::from(a[r].model)))
                            .unwrap_or(Model::Auto),
                        asset: asset.map_or(0, |a| a[r].resource),
                        facing: facing.map_or(FORWARD, |f| [f[r].dir.x, f[r].dir.y]),
                    });
                }
            },
        );
    }

    /// Every live sprite, in query order, at its place as drawn `alpha` of
    /// the way through the tick, as [`extract`](Self::extract) places
    /// bodies, and turned as its pose is at the tick's end (a child's
    /// global one), into `out`, which it clears.
    pub fn extract_sprites(&self, alpha: f32, out: &mut Vec<(EntityId, Vec3, Quat, Sprite)>) {
        out.clear();
        let ids = self.ids;
        self.poses(&[ids.transform, ids.sprite], alpha, |table, p, rows| {
            let sprites = table.column::<Sprite>(p).unwrap_or_default();
            let child = table.has(ids.parent) && table.has(ids.global);
            let global = table.column::<GlobalTransform>(p).filter(|_| child);
            let local = table.column::<Transform>(p).unwrap_or_default();
            let rot = |r: usize| global.map_or_else(|| local[r].rot, |g| g[r].rot);
            out.extend(
                rows.zip(sprites)
                    .enumerate()
                    .map(|(r, ((id, at), s))| (id, at, rot(r), *s)),
            );
        });
    }

    /// Calls `each` with every page of the tables holding `with` (the
    /// `Transform` first), and its rows' entities and places as drawn
    /// `alpha` of the way through the tick: a child at its global pose.
    fn poses(
        &self,
        with: &[ComponentId],
        alpha: f32,
        mut each: impl FnMut(
            &crate::storage::TableView<'_>,
            usize,
            &mut dyn Iterator<Item = (EntityId, Vec3)>,
        ),
    ) {
        let store = self.store.borrow();
        let prev = self.prev.borrow();
        let any_breaks = !self.breaks.borrow().is_empty();
        let ids = self.ids;
        for t in store.matching(with, &[]) {
            let table = store.table(t);
            let before = ((t.0 as usize) < prev.tables()).then(|| prev.table(t));
            for p in 0..table.pages() {
                let transform = table.column::<Transform>(p).unwrap_or_default();
                // A child draws at its global pose.
                let child = table.has(ids.parent) && table.has(ids.global);
                let pose = if child { ids.global } else { ids.transform };
                let global = table.column::<GlobalTransform>(p).filter(|_| child);
                let same_rows = before.as_ref().is_some_and(|b| table.same_rows(b, p));
                let still = same_rows
                    && before
                        .as_ref()
                        .is_some_and(|b| table.same_column(b, pose, p));
                let from_page = match (same_rows, &before, child) {
                    (true, Some(b), false) => b.column::<Transform>(p).map(Poses::Local),
                    (true, Some(b), true) => b.column::<GlobalTransform>(p).map(Poses::Global),
                    _ => None,
                };
                let mut rows = table.entities(p).iter().enumerate().map(|(r, &id)| {
                    let to = global.map_or(transform[r].at, |g| g[r].at);
                    let position = if still || (any_breaks && self.is_broken(id)) {
                        to
                    } else {
                        let from = match &from_page {
                            Some(f) => f.at(r),
                            None if child => prev.get::<GlobalTransform>(id).map_or(to, |t| t.at),
                            None => prev.get::<Transform>(id).map_or(to, |t| t.at),
                        };
                        from.lerp(to, alpha)
                    };
                    (id, position)
                });
                each(&table, p, &mut rows);
            }
        }
    }

    /// Commands skipped, and in-place writes refused, because the entity
    /// they named was not alive.
    pub fn skipped_commands(&self) -> u64 {
        self.skipped.get()
    }

    pub(crate) fn skip(&self) {
        self.skipped.set(self.skipped.get() + 1);
    }

    pub(super) fn rng(&self) -> u64 {
        self.rng.get()
    }

    /// The stamp the running hook writes at.
    pub(crate) fn now(&self) -> Stamp {
        self.stamp.get()
    }

    // Hooks.

    /// Lets `writer`'s hook write, at its `order` in the phase: returns
    /// where its writes start.
    pub(super) fn open(&self, writer: usize, order: u16) -> HookMark {
        self.writer.set(Some(writer));
        let stamp = Stamp::at(self.tick.get(), self.phase.get(), order);
        let stamp = stamp.max(self.store.borrow().stamp());
        self.stamp.set(stamp);
        HookMark {
            writer,
            commands: self.commands.borrow().get(writer).map_or(0, Commands::len),
            rng: self.rng.get(),
            breaks: self.breaks.borrow().len(),
        }
    }

    /// Ends the running hook's writes: keeps them, or undoes them all when
    /// it faulted.
    pub(super) fn close(&self, mark: HookMark, ok: bool) {
        self.writer.set(None);
        let mut store = self.store.borrow_mut();
        let mut log = self.log.borrow_mut();
        let txn = store.resume(&mut log, self.stamp.get());
        if ok {
            txn.commit();
            return;
        }
        txn.abort();
        drop(log);
        if let Some(commands) = self.commands.borrow_mut().get_mut(mark.writer) {
            let reserved: Vec<EntityId> = commands.reservations_from(mark.commands).collect();
            for &id in reserved.iter().rev() {
                store.unreserve(id);
            }
            commands.truncate(mark.commands);
        }
        self.rng.set(mark.rng);
        self.truncate_breaks(mark.breaks);
    }

    pub(super) fn writer(&self) -> Result<usize, NativeError> {
        self.writer
            .get()
            .ok_or_else(|| NativeError::new("the world changes only in a Simulation hook"))
    }

    /// Runs `f` in the running hook's transaction.
    pub(super) fn with_txn<R>(&self, f: impl FnOnce(&mut Txn<'_>) -> R) -> R {
        let mut store = self.store.borrow_mut();
        let mut log = self.log.borrow_mut();
        let mut txn = store.resume(&mut log, self.stamp.get());
        f(&mut txn)
    }

    /// Runs `f` on `writer`'s command buffer.
    fn with_commands<R>(
        &self,
        writer: usize,
        f: impl FnOnce(&mut Commands) -> Result<R, NativeError>,
    ) -> Result<R, NativeError> {
        let mut commands = self.commands.borrow_mut();
        if commands.len() <= writer {
            let store = self.store.borrow();
            let n = commands.len();
            commands.extend((n..=writer).map(|w| store.commands(w as u32)));
        }
        f(&mut commands[writer])
    }

    /// Gives every command buffer the store's registry, as one registering
    /// components does.
    pub(crate) fn rebind_commands(&self) {
        let store = self.store.borrow();
        for c in self.commands.borrow_mut().iter_mut() {
            c.rebind(&store);
        }
    }

    /// Writes `id`'s `T` in place in the running hook; false if it lacks one.
    fn write<T: Component>(&self, id: EntityId, c: ComponentId, f: impl FnOnce(&mut T)) -> bool {
        self.with_txn(|txn| txn.write(id, c, f)).is_some()
    }

    // Phases and commits.

    /// Makes the next writes and commits land in `phase` of the tick
    /// running.
    pub(super) fn enter(&self, phase: u8) {
        self.phase.set(phase);
    }

    /// Makes the next writes land in the start before tick `tick`.
    pub(super) fn begin_start(&self, tick: u64) {
        self.tick.set(tick);
        self.phase.set(START_PHASE);
    }

    /// Starts tick `tick`: the frame interpolates from here, and events
    /// older than the slowest reader's last run are dropped.
    pub(super) fn begin_tick(&self, tick: u64) {
        self.tick.set(tick);
        // Before the frame's start is taken: it moves with the rest.
        self.rebase_tick();
        self.phase.set(FIXED_PHASE);
        let mut store = self.store.borrow_mut();
        store.drop_events_before(Stamp::at(tick.saturating_sub(self.event_ticks.get()), 0, 0));
        store.columns_into(
            &[self.ids.transform, self.ids.global],
            &mut self.prev.borrow_mut(),
        );
        self.truncate_breaks(0);
    }

    /// Commits the buffered commands in writer order at the phase's commit
    /// point.
    pub(super) fn commit(&self) {
        let mut store = self.store.borrow_mut();
        let at = Stamp::commit(self.tick.get(), self.phase.get()).max(store.stamp());
        store.set_stamp(at);
        self.commit_into(&mut store);
    }

    /// Commits the buffered commands into `store`, the world's own lent to
    /// the Rust systems, at its stamp.
    pub(crate) fn commit_into(&self, store: &mut Store) {
        let mut commands = self.commands.borrow_mut();
        if commands.iter().all(Commands::is_empty) {
            return;
        }
        let skipped = store.commit(commands.iter_mut());
        self.skipped.set(self.skipped.get() + u64::from(skipped));
    }

    /// What a presentation side draws the world from after a tick: the
    /// revision, the one the tick started from (its poses), and the tick's
    /// interpolation breaks.
    pub(crate) fn published(&self, into: &mut (Store, Store, Vec<EntityId>)) {
        into.0.clone_from(&self.store.borrow());
        into.1.clone_from(&self.prev.borrow());
        into.2.clone_from(&self.breaks.borrow());
    }

    /// Shows a revision the simulation published at the end of `tick`
    /// ([`published`](Self::published)), for a world that only presents: no
    /// engine state, nothing buffered. Returns whether the revision registers
    /// other components than the one shown before, so the records bind again.
    pub(crate) fn present(
        &self,
        (store, prev, breaks): &(Store, Store, Vec<EntityId>),
        rng: u64,
        tick: u64,
    ) -> bool {
        let rebind = {
            let mut live = self.store.borrow_mut();
            let rebind = !Arc::ptr_eq(&live.registry, &store.registry);
            live.clone_from(store);
            rebind
        };
        self.prev.borrow_mut().clone_from(prev);
        self.truncate_breaks(0);
        for &id in breaks {
            self.break_at(id);
        }
        self.rng.set(rng);
        self.tick.set(tick);
        self.physics.borrow_mut().reset();
        self.propagation.borrow_mut().valid = false;
        rebind
    }

    /// The revision at a commit point.
    pub(crate) fn revision(&self) -> Store {
        self.store.borrow().clone()
    }

    /// Puts `store`, of this world's build, and `rng` in place, dropping any
    /// buffered command; without the engine's state (a snapshot of an
    /// engine that cannot save, or a fresh world) the engine starts afresh
    /// over the bodies.
    ///
    /// # Errors
    ///
    /// The engine's state did not load: the engine starts afresh.
    pub(super) fn restore(
        &self,
        store: Store,
        rng: u64,
        physics: Option<&EngineState>,
    ) -> Result<(), PhysicsError> {
        let loaded = {
            let mut engine = self.physics.borrow_mut();
            let loaded = physics.map_or(Ok(()), |state| match state {
                EngineState::Bytes(bytes, blobs) => engine.load_with(bytes, blobs),
                EngineState::Held(held) => engine.load_held(&**held),
            });
            if physics.is_none() || loaded.is_err() {
                *engine = engine.fork();
            }
            engine.reset();
            loaded
        };
        store.columns_into(
            &[self.ids.transform, self.ids.global],
            &mut self.prev.borrow_mut(),
        );
        *self.store.borrow_mut() = store;
        self.restores.set(self.restores.get() + 1);
        self.templates.borrow_mut().clear();
        self.propagation.borrow_mut().valid = false;
        self.rng.set(rng);
        self.truncate_breaks(0);
        for c in self.commands.borrow_mut().iter_mut() {
            c.truncate(0);
        }
        self.rebind_commands();
        loaded
    }

    /// An empty world's store, the engine started afresh, `seed` drawn
    /// from: what a rebuilt world starts from.
    pub(super) fn reset(&self, seed: u64) {
        // The plugins' inits wait for the records to bind again.
        let (store, _) = fresh_store();
        let _ = self.restore(store, seed, None);
        *self.records.borrow_mut() = Default::default();
        *self.bound.borrow_mut() = None;
        self.layout_prefix.set(None);
    }

    /// `store`, a revision of an earlier build, laid out as this world's
    /// store is: by name, converted where a layout changed.
    pub(crate) fn adopt(&self, store: &Store) -> Store {
        let live = self.store.borrow();
        if store.layouts() == live.layouts() {
            return store.clone();
        }
        live.restore(&store.encode())
            .map(|(s, _)| s)
            .unwrap_or_else(|_| store.clone())
    }

    /// Puts each entity with a counterpart in `old` where that one was: its
    /// position, velocity, floor contact and facing. An entity spawned under
    /// a scene key finds the one of that key; a character without one, the
    /// one of its tags and its rank among the unkeyed live characters with
    /// the same tags, in query order. Returns the entities moved.
    pub(super) fn carry_characters(&self, old: &Store) -> u32 {
        // Entities of a scene key by it; characters without one by their
        // tags and rank.
        let mut pairs: Vec<(EntityId, EntityId)> = Vec::new();
        let keyed_from = scene_keys(old);
        for (key, id) in scene_keys(&self.store.borrow()) {
            if let Ok(i) = keyed_from.binary_search_by_key(&key, |k| k.0) {
                pairs.push((keyed_from[i].1, id));
            }
        }
        let from = character_keys(old, self.ids);
        for (tags, rank, id) in character_keys(&self.store.borrow(), self.ids) {
            if let Ok(i) = from.binary_search_by_key(&(tags, rank), |k| (k.0, k.1)) {
                pairs.push((from[i].2, id));
            }
        }
        let mut store = self.store.borrow_mut();
        let mut moved = 0;
        for (was, id) in pairs {
            if let (Some(t), Some(mut to)) =
                (old.get::<Transform>(was), store.get_mut::<Transform>(id))
            {
                to.at = t.at;
            }
            if let (Some(v), Some(mut to)) =
                (old.get::<Velocity>(was), store.get_mut::<Velocity>(id))
            {
                *to = *v;
            }
            if let (Some(c), Some(mut to)) =
                (old.get::<Character>(was), store.get_mut::<Character>(id))
            {
                to.on_floor = c.on_floor;
            }
            if let (Some(f), Some(mut to)) = (old.get::<Facing>(was), store.get_mut::<Facing>(id)) {
                *to = *f;
            }
            moved += 1;
        }
        drop(store);
        self.store.borrow().columns_into(
            &[self.ids.transform, self.ids.global],
            &mut self.prev.borrow_mut(),
        );
        moved
    }

    // Spawns and removals.

    /// Reserves the next free slot and buffers the spawn of `bundle` into
    /// it.
    pub(super) fn spawn(&self, bundle: Bundle) -> Result<EntityId, NativeError> {
        let writer = self.writer()?;
        if bundle.key == 0 {
            self.spawn_templated(writer, &bundle)
        } else {
            self.spawn_listed(writer, &bundle)
        }
    }

    /// Spawns `bundle` as a copy of the template of the bundles like it,
    /// its place the one record given: what spawning many of one prefab
    /// costs.
    fn spawn_templated(&self, writer: usize, bundle: &Bundle) -> Result<EntityId, NativeError> {
        let hit = self
            .templates
            .borrow()
            .iter()
            .position(|t| t.bundle.like(bundle));
        let (template, placed) = match hit {
            Some(i) => {
                let mut templates = self.templates.borrow_mut();
                templates[..=i].rotate_right(1);
                (templates[0].template.clone(), templates[0].placed)
            }
            None => {
                let made = self.template_of(bundle)?;
                let mut templates = self.templates.borrow_mut();
                let entry = (made.template.clone(), made.placed);
                templates.truncate(TEMPLATES - 1);
                templates.insert(0, made);
                entry
            }
        };
        let Some(template) = template else {
            return self.spawn_listed(writer, bundle);
        };
        let mut scratch = self.spawn_scratch.take();
        scratch.parts.clear();
        scratch.bytes.clear();
        if let (true, Some(at)) = (placed, bundle.at) {
            let store = self.store.borrow();
            let transform = bundle.transform(Vec3::from_array(at));
            scratch.part(&store, self.ids.transform, &transform);
        }
        let id = self.store.borrow_mut().reserve();
        let spawned = self.with_commands(writer, |commands| {
            let SpawnScratch { parts, bytes, .. } = &scratch;
            let records = parts
                .iter()
                .map(|&(c, at, len)| (c, &bytes[at as usize..(at + len) as usize]));
            commands
                .spawn_template_reserved(id, &template, records)
                .map_err(|e| NativeError::new(format!("{e}")))
        });
        self.spawn_scratch.replace(scratch);
        if let Err(e) = spawned {
            self.store.borrow_mut().unreserve(id);
            return Err(e);
        }
        Ok(id)
    }

    /// The template of the bundles like `bundle`: its records with its
    /// place at the origin.
    fn template_of(&self, bundle: &Bundle) -> Result<SpawnTemplate, NativeError> {
        let mut key = bundle.clone();
        // A body's place is patched into each spawn; a joint's is its record.
        if key.joint.is_none() {
            key.at = key.at.map(|_| [0.0; 3]);
        }
        let mut scratch = self.spawn_scratch.take();
        let made = self.records_of(&key, &mut scratch).map(|placed| {
            let SpawnScratch { parts, bytes, .. } = &scratch;
            let records: Vec<_> = parts
                .iter()
                .map(|&(c, at, len)| (c, &bytes[at as usize..(at + len) as usize]))
                .collect();
            // Records naming an entity yet to be spawned spawn one by one.
            let template = self.store.borrow().row_template(&records).ok();
            (template.map(Arc::new), placed)
        });
        self.spawn_scratch.replace(scratch);
        let (template, placed) = made?;
        Ok(SpawnTemplate {
            bundle: key,
            template,
            placed,
        })
    }

    /// Spawns `bundle` from its records listed one by one.
    fn spawn_listed(&self, writer: usize, bundle: &Bundle) -> Result<EntityId, NativeError> {
        let mut scratch = self.spawn_scratch.take();
        if let Err(e) = self.records_of(bundle, &mut scratch) {
            self.spawn_scratch.replace(scratch);
            return Err(e);
        }
        let id = self.store.borrow_mut().reserve();
        let spawned = self.with_commands(writer, |commands| {
            let SpawnScratch { parts, bytes, .. } = &scratch;
            let records = parts
                .iter()
                .map(|&(c, at, len)| (c, &bytes[at as usize..(at + len) as usize]));
            commands
                .spawn_reserved_from(id, records)
                .map_err(|e| NativeError::new(format!("{e}")))
        });
        self.spawn_scratch.replace(scratch);
        if let Err(e) = spawned {
            self.store.borrow_mut().unreserve(id);
            return Err(e);
        }
        Ok(id)
    }

    /// Writes the records `bundle` spawns into `scratch`: whether its place
    /// is its transform's, no package component replacing that.
    fn records_of(&self, bundle: &Bundle, scratch: &mut SpawnScratch) -> Result<bool, NativeError> {
        scratch.parts.clear();
        scratch.bytes.clear();
        {
            let store = self.store.borrow();
            let ids = self.ids;
            let at = bundle.at.map(Vec3::from_array);
            if let Some((kind, half)) = bundle.body {
                let transform = bundle.transform(at.unwrap_or(Vec3::ZERO));
                scratch.part(&store, ids.transform, &transform);
                let surface = bundle.surface;
                let body = Body {
                    kind: kind as u16,
                    bullet: surface.bullet,
                };
                scratch.part(&store, ids.body, &body);
                // An asset's shape is as large as its geometry, once that
                // is registered.
                let half = match surface.asset {
                    0 => half,
                    asset => self
                        .geometry
                        .borrow()
                        .shapes
                        .get(&asset)
                        .map_or(half, |g| g.half()),
                };
                let collider = Collider {
                    half: Vec3::from_array(half),
                    shape: surface.shape as u16,
                    asset: surface.asset,
                    density: surface.density,
                    friction: surface.friction,
                    bounce: surface.bounce,
                    one_way: surface.one_way,
                };
                scratch.part(&store, ids.collider, &collider);
                if matches!(kind, BodyKind::Dynamic | BodyKind::Kinematic) {
                    let velocity = Velocity {
                        linear: Vec3::ZERO,
                        angular: Vec3::ZERO,
                    };
                    scratch.part(&store, ids.velocity, &velocity);
                }
                if kind == BodyKind::Character {
                    let velocity = Velocity {
                        linear: Vec3::ZERO,
                        angular: Vec3::ZERO,
                    };
                    scratch.part(&store, ids.velocity, &velocity);
                    scratch.part(&store, ids.character, &Character::default());
                    let facing = Facing {
                        dir: Vec2::new(FORWARD[0], FORWARD[1]),
                    };
                    scratch.part(&store, ids.facing, &facing);
                }
            } else if let Some(j) = &bundle.joint {
                let [lower, upper] = j.limit.unwrap_or([0.0; 2]);
                let joint = Joint {
                    a: j.a,
                    b: j.b,
                    kind: j.kind as u16,
                    anchor: at.unwrap_or(Vec3::ZERO),
                    placed: at.is_some(),
                    axis: Vec3::from_array(j.axis),
                    limit: j.limit.is_some(),
                    lower,
                    upper,
                    speed: j.motor[0],
                    force: j.motor[1],
                    hertz: j.spring[0],
                    damping: j.spring[1],
                };
                scratch.part(&store, ids.joint, &joint);
            } else if let Some(at) = at {
                scratch.part(&store, ids.transform, &bundle.transform(at));
            }
            if bundle.body.is_some() || bundle.tags != 0 {
                let tags = Tags { bits: bundle.tags };
                scratch.part(&store, ids.tags, &tags);
            }
            if bundle.body.is_some() || bundle.model != Model::Auto {
                let appearance = Appearance {
                    model: bundle.model as u16,
                };
                scratch.part(&store, ids.appearance, &appearance);
            }
            if bundle.asset != 0 {
                let asset = AssetModel {
                    resource: bundle.asset,
                };
                scratch.part(&store, ids.asset_model, &asset);
            }
            if bundle.key != 0 {
                scratch.part(&store, ids.keyed, &Keyed { key: bundle.key });
            }
            if let Some(sprite) = &bundle.sprite {
                scratch.part(&store, ids.sprite, sprite);
            }
        }
        let mut replaced = false;
        let extra = bundle.parts.iter().try_for_each(|(key, value)| {
            let key = usize::try_from(*key).map_err(|_| NativeError::new("a bad record key"))?;
            let c = self.record_into(key, value, &mut scratch.one)?;
            replaced |= c == self.ids.transform;
            scratch.parts.retain(|p| p.0 != c);
            scratch.push(c);
            Ok(())
        });
        extra?;
        // A joint's place is its anchor, in its record: not a transform the
        // spawns patch.
        Ok(bundle.at.is_some() && !replaced && bundle.joint.is_none())
    }

    /// Reserves the next free slot for an entity with no component: what
    /// `set` gives components.
    pub(super) fn create(&self) -> Result<EntityId, NativeError> {
        self.spawn(Bundle::empty())
    }

    /// Ends `id` and its components at the commit.
    pub(super) fn remove(&self, id: EntityId) -> Result<(), NativeError> {
        let writer = self.writer()?;
        self.with_commands(writer, |commands| {
            commands.despawn(id);
            Ok(())
        })?;
        // A ragdoll's bodies go with it.
        if self
            .part_of::<Ragdoll>(writer, id)
            .is_some_and(|r| r.root != NOBODY)
        {
            self.remove_bones(id)?;
        }
        Ok(())
    }

    // Physics writes.

    /// Adds `(x, z)` to `id`'s walk this tick; a body without a `Character`
    /// does not walk.
    pub(super) fn walk(&self, id: EntityId, x: f32, z: f32) -> Result<(), NativeError> {
        self.writer()?;
        if !self.write(id, self.ids.character, |c: &mut Character| {
            c.walk.x += x;
            c.walk.z += z;
        }) {
            self.skip();
        }
        Ok(())
    }

    /// Adds `speed` to `id`'s jump this tick.
    pub(super) fn jump(&self, id: EntityId, speed: f32) -> Result<(), NativeError> {
        self.writer()?;
        if !self.write(id, self.ids.character, |c: &mut Character| c.jump += speed) {
            self.skip();
        }
        Ok(())
    }

    /// Puts `id` at `to`, at rest: the frame does not interpolate across it.
    pub(super) fn teleport(&self, id: EntityId, to: [f32; 3]) -> Result<(), NativeError> {
        self.writer()?;
        let ids = self.ids;
        if !self.write(id, ids.transform, |t: &mut Transform| {
            t.at = Vec3::from_array(to)
        }) {
            self.skip();
            return Ok(());
        }
        self.write(id, ids.velocity, |v: &mut Velocity| {
            v.linear = Vec3::ZERO;
            v.angular = Vec3::ZERO;
        });
        self.write(id, ids.character, |c: &mut Character| c.on_floor = false);
        self.break_at(id);
        Ok(())
    }

    /// Where `id` is, or, spawned by writer `writer`'s hook and placed at
    /// its commit, will be.
    pub(crate) fn placed(&self, writer: usize, id: EntityId) -> Option<Vec3> {
        self.position(id).or_else(|| {
            self.with_commands(writer, |c| Ok(c.pending_part::<Transform>(id)))
                .ok()
                .flatten()
                .map(|t| t.at)
        })
    }

    /// `id`'s `T` as this hook left it: one a command of
    /// it gives, else the stored one.
    pub(crate) fn part_of<T: Component>(&self, writer: usize, id: EntityId) -> Option<T> {
        let pending = self
            .with_commands(writer, |c| Ok(c.pending_part::<T>(id)))
            .ok()
            .flatten();
        pending.or_else(|| self.store.borrow().get::<T>(id).copied())
    }

    /// The place of the next voxel edit made in the order edits apply in,
    /// counted on in the running hook's transaction: a hook that faults
    /// counts none, and a rollback takes the count back with the edits, so
    /// a tick run again numbers its edits as it did.
    pub(crate) fn next_voxel_order(&self) -> u64 {
        use crate::kit::dig::VoxelOrder;
        {
            let mut store = self.store.borrow_mut();
            if store.resource::<VoxelOrder>().is_none() {
                store.insert_resource(VoxelOrder::default());
            }
        }
        let id = self.ids.voxel_order;
        self.with_txn(|txn| {
            txn.resource_mut::<VoxelOrder>(id).map(|o| {
                o.0 += 1;
                o.0 - 1
            })
        })
        .unwrap_or_default()
    }

    /// Sets `id`'s `T` (component `c`) to `value`: in place if it holds
    /// one and no command of this hook gives it another, else at the
    /// commit.
    pub(crate) fn set_part<T: Component>(
        &self,
        writer: usize,
        id: EntityId,
        c: ComponentId,
        value: T,
    ) -> Result<(), NativeError> {
        let pending = self
            .with_commands(writer, |c| Ok(c.pending_part::<T>(id).is_some()))
            .unwrap_or(false);
        if !pending && self.write(id, c, |s: &mut T| *s = value) {
            return Ok(());
        }
        self.with_commands(writer, |c| {
            c.insert(id, value);
            Ok(())
        })
    }

    /// Sets `id`'s sprite to what `f` makes of the one it has, if anything;
    /// a sprite it does not take, or an entity not alive, is skipped.
    pub(super) fn set_sprite(
        &self,
        id: EntityId,
        f: impl FnOnce(Option<Sprite>) -> Option<Sprite>,
    ) -> Result<(), NativeError> {
        let writer = self.writer()?;
        let Some(sprite) = f(self.part_of::<Sprite>(writer, id)) else {
            self.skip();
            return Ok(());
        };
        if self.placed(writer, id).is_none() {
            self.skip();
            return Ok(());
        }
        self.set_part(writer, id, self.ids.sprite, sprite)
    }

    // Random numbers.

    /// The next random 64 bits.
    fn next(&self) -> Result<u64, NativeError> {
        self.writer()?;
        Ok(draw(&self.rng))
    }

    /// The facing of `id`, if it is alive and faces.
    pub fn facing(&self, id: EntityId) -> Option<[f32; 2]> {
        self.store
            .borrow()
            .get::<Facing>(id)
            .map(|f| [f.dir.x, f.dir.y])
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

    // The physics step and the hierarchy.

    /// Steps the bodies `dt` seconds with the world's physics and appends
    /// the contacts that began to `began`, earlier in query order first in
    /// each pair and pairs in query order: the engine reads the requests
    /// stamped since its last step, steps, and writes back what it moved.
    pub(super) fn step(&self, dt: f32, began: &mut Vec<(EntityId, EntityId)>) {
        self.resolve_statics();
        let statics = self.statics.borrow();
        let mut store = self.store.borrow_mut();
        let at = Stamp::at(self.tick.get(), PHYSICS_PHASE, 0).max(store.stamp());
        store.set_stamp(at);
        self.nav_step(&mut store, &statics.resident, statics.epoch, dt);
        self.motion_step(&mut store, dt);
        let mut physics = self.physics.borrow_mut();
        let geometry = self.geometry.borrow();
        physics.sync(&PhysicsSync {
            store: &store,
            ids: self.ids,
            statics: &statics.resident,
            statics_epoch: statics.epoch,
            geometry: &geometry.shapes,
            geometry_epoch: geometry.epoch,
        });
        physics.step(&mut PhysicsStep {
            dt,
            rng: &self.rng,
            statics: &statics.resident,
            statics_epoch: statics.epoch,
        });
        physics.write_back(&mut PhysicsWrite {
            store: &mut store,
            ids: self.ids,
        });
        crate::kit::ragdoll::follow_roots(&mut store);
        physics.contacts(began);
    }

    /// Loads the bodies, runs `f` on them in place of the step and writes
    /// back what it changed, as a test steps a reference engine.
    #[cfg(test)]
    pub(super) fn with_bodies(&self, f: impl FnOnce(&mut Bodies, &[ResidentStatic])) {
        let mut store = self.store.borrow_mut();
        let at = Stamp::at(self.tick.get(), PHYSICS_PHASE, 0).max(store.stamp());
        store.set_stamp(at);
        let mut b = Bodies::default();
        b.load(&store, self.ids);
        drop(store);
        self.resolve_statics();
        f(&mut b, &self.statics.borrow().resident);
        let mut store = self.store.borrow_mut();
        for slot in 0..b.slots() {
            b.touch_slot(slot);
        }
        b.store_back(&mut store, self.ids);
    }

    /// Groups the rows by the `cell`-metre cells their world position stands
    /// in (one region without a cell size), moving each entity that left its
    /// region; returns the moves. A root's position is its `Transform`'s, a
    /// child's its `GlobalTransform`'s.
    pub(super) fn group(&self, cell: Option<viso_behavior::CellSize>) -> u32 {
        let mut store = self.store.borrow_mut();
        let want = cell.map(|c| c.get());
        if store.grid().map(|g| g.cell) != want {
            const {
                assert!(
                    core::mem::offset_of!(Transform, at)
                        == core::mem::offset_of!(GlobalTransform, at)
                )
            };
            let offset = core::mem::offset_of!(Transform, at) as u32;
            let ids = self.ids;
            store.set_grid(
                want.map(|c| {
                    RegionGrid::new(c, ids.transform, offset).nested(ids.parent, ids.global)
                }),
            );
        }
        let moves = store.regroup();
        // A move or a despawn may have emptied a region: its tables go.
        if moves > 0 || store.len() < self.grouped.get() {
            store.drop_empty_regions();
        }
        self.grouped.set(store.len());
        moves
    }

    /// Brings `GlobalTransform` in line with `Transform` along `Parent` for
    /// every entity holding both transforms, parents before children,
    /// writing only the poses that changed. An entity whose parent is dead,
    /// lacks the transforms or is its own ancestor is a root.
    ///
    /// Only what changed is walked: when no page of the posed entities
    /// changed its rows, parents or poses since the last call, it reads the
    /// pages' stamps and nothing else; when only poses changed, it walks the
    /// hierarchy as last ordered and recomputes the entities on a changed
    /// page and their descendants; a change of rows or parents orders the
    /// hierarchy again.
    pub(super) fn propagate(&self) {
        let mut store = self.store.borrow_mut();
        let ids = self.ids;
        let both = [ids.transform, ids.global];
        let cache = &mut *self.propagation.borrow_mut();
        let mut structural = !cache.valid;
        let mut moved = false;
        let mut k = 0;
        for t in store.matching(&both, &[]) {
            let table = store.table(t);
            for p in 0..table.pages() {
                let page = PosePage {
                    table: t,
                    page: p as u32,
                    rows: table.rows_stamp(p),
                    parent: table.stamp(ids.parent, p).unwrap_or(Stamp(u64::MAX)),
                    transform: table.stamp(ids.transform, p).unwrap_or(Stamp(0)),
                };
                match cache.pages.get_mut(k) {
                    Some(c)
                        if (c.table, c.page, c.rows, c.parent)
                            == (page.table, page.page, page.rows, page.parent) =>
                    {
                        if c.transform != page.transform {
                            c.transform = page.transform;
                            cache.dirty[k] = true;
                            moved = true;
                        }
                    }
                    Some(c) => {
                        *c = page;
                        structural = true;
                    }
                    None => {
                        cache.pages.push(page);
                        cache.dirty.push(false);
                        structural = true;
                    }
                }
                k += 1;
            }
        }
        if k != cache.pages.len() {
            cache.pages.truncate(k);
            cache.dirty.truncate(k);
            structural = true;
        }
        if structural {
            Self::order_poses(&store, ids, cache);
        } else if !moved {
            return;
        }
        // Parents first: an entity moves when its page did or its parent
        // moved.
        let Propagation {
            dirty,
            topo,
            up,
            page_of,
            id,
            global,
            moved: moves,
            ..
        } = cache;
        for &s in topo.iter() {
            let s = s as usize;
            let parent = up[s];
            let parent_moved = parent != u32::MAX && moves[parent as usize];
            moves[s] = structural || dirty[page_of[s] as usize] || parent_moved;
            if !moves[s] {
                continue;
            }
            let Some(&local) = store.get_of::<Transform>(ids.transform, id[s]) else {
                continue;
            };
            let g = match parent {
                u32::MAX => local,
                p => under(local, global[p as usize]),
            };
            global[s] = g;
            let same = store
                .get_of::<GlobalTransform>(ids.global, id[s])
                .is_some_and(|o| o.at == g.at && o.rot == g.rot && o.scale == g.scale);
            if !same && let Some(mut to) = store.get_mut_of::<GlobalTransform>(ids.global, id[s]) {
                *to = GlobalTransform {
                    at: g.at,
                    rot: g.rot,
                    scale: g.scale,
                };
            }
        }
        for &s in topo.iter() {
            moves[s as usize] = false;
        }
        dirty.fill(false);
    }

    /// Orders the posed entities parents first into `cache`, resolving each
    /// one's parent: a dead one, one lacking the transforms, or a cycle
    /// makes a root (the cycle's entity first reached from query order).
    fn order_poses(store: &Store, ids: Ids, cache: &mut Propagation) {
        let both = [ids.transform, ids.global];
        let slots = store.slot_count();
        let Propagation {
            valid,
            topo,
            up,
            page_of,
            id,
            global,
            moved,
            node,
            state,
            path,
            order,
            ..
        } = cache;
        node.clear();
        node.resize(slots, None);
        order.clear();
        up.clear();
        up.resize(slots, u32::MAX);
        page_of.clear();
        page_of.resize(slots, 0);
        id.clear();
        id.resize(slots, EntityId::default());
        global.resize(slots, Transform::at(Vec3::ZERO));
        moved.clear();
        moved.resize(slots, false);
        let mut k = 0u32;
        for t in store.matching(&both, &[]) {
            let table = store.table(t);
            for p in 0..table.pages() {
                let parent = table.column::<Parent>(p);
                for (r, &e) in table.entities(p).iter().enumerate() {
                    let s = e.index() as usize;
                    node[s] = Some(parent.map(|p| p[r].entity));
                    id[s] = e;
                    page_of[s] = k;
                    order.push(s);
                }
                k += 1;
            }
        }
        // 0 unvisited, 1 on the path, 2 done.
        state.clear();
        state.resize(slots, 0);
        path.clear();
        topo.clear();
        let live = |node: &[Option<Option<EntityId>>], id: &[EntityId], p: EntityId| {
            let i = p.index() as usize;
            (i < slots && node[i].is_some() && id[i] == p).then_some(i)
        };
        for &start in order.iter() {
            let mut s = start;
            // Walk up to a root or a done ancestor.
            loop {
                if state[s] != 0 {
                    break;
                }
                state[s] = 1;
                path.push(s);
                let parent = node[s].expect("a node");
                match parent.and_then(|p| live(node, id, p)) {
                    Some(i) if state[i] == 1 => {
                        // A cycle: this entity is a root.
                        node[s] = Some(None);
                        break;
                    }
                    Some(i) => s = i,
                    None => break,
                }
            }
            while let Some(s) = path.pop() {
                let parent = node[s].expect("a node");
                up[s] = match parent.and_then(|p| live(node, id, p)) {
                    Some(i) if state[i] == 2 => i as u32,
                    _ => u32::MAX,
                };
                state[s] = 2;
                topo.push(s as u32);
            }
        }
        *valid = true;
    }
}

/// A page's poses, local or global.
enum Poses<'a> {
    Local(&'a [Transform]),
    Global(&'a [GlobalTransform]),
}

impl Poses<'_> {
    fn at(&self, r: usize) -> Vec3 {
        match self {
            Poses::Local(p) => p[r].at,
            Poses::Global(p) => p[r].at,
        }
    }
}

/// `local`, a pose in `parent`'s space, in the world's.
fn under(local: Transform, parent: Transform) -> Transform {
    Transform {
        at: parent.at + parent.rot.rotate(local.at * parent.scale),
        rot: parent.rot.mul(local.rot),
        scale: parent.scale * local.scale,
    }
}

/// Every live character's stable key and entity, `(tags, rank, id)`, by
/// key.
/// Each entity holding a scene key, by key.
fn scene_keys(store: &Store) -> Vec<(u64, EntityId)> {
    let mut keys = Vec::new();
    store.each::<Keyed>(|id, k| keys.push((k.key, id)));
    keys.sort_unstable_by_key(|k| k.0);
    keys
}

fn character_keys(store: &Store, ids: Ids) -> Vec<(u64, u32, EntityId)> {
    let mut characters: Vec<(u64, EntityId)> = Vec::new();
    for t in store
        .matching(&[ids.transform, ids.body, ids.character], &[ids.keyed])
        .collect::<Vec<_>>()
    {
        let table = store.table(t);
        for p in 0..table.pages() {
            let tags = table.column::<Tags>(p);
            for (r, &id) in table.entities(p).iter().enumerate() {
                characters.push((tags.map_or(0, |t| t[r].bits), id));
            }
        }
    }
    // A stable sort keeps query order among equal tags.
    characters.sort_by_key(|c| c.0);
    let mut keys: Vec<(u64, u32, EntityId)> = Vec::with_capacity(characters.len());
    for (tags, id) in characters {
        let rank = match keys.last() {
            Some(&(last, rank, _)) if last == tags => rank + 1,
            _ => 0,
        };
        keys.push((tags, rank, id));
    }
    keys
}

/// Scratch for finding the contacts of a step that began.
#[derive(Debug, Default)]
pub(crate) struct ContactScratch {
    /// The overlapping pairs by place in query order.
    pub(crate) pairs: Vec<(u32, u32)>,
    /// Each contact's identity and place in `pairs`.
    sorted: Vec<((EntityId, EntityId), u32)>,
    /// Whether each of `pairs` began.
    new: Vec<bool>,
    /// The last step's pairs, its order epoch and the contacts it made:
    /// the same pairs over the same order make the same contacts.
    last: Vec<(u32, u32)>,
    last_epoch: Option<u64>,
    last_contacts: Vec<(EntityId, EntityId)>,
}

impl ContactScratch {
    /// Orders `pairs`, appends the ones the last step's contacts lack to
    /// `began` and makes them `b`'s contacts.
    pub(crate) fn began(
        &mut self,
        b: &mut Bodies,
        order: &[u32],
        epoch: u64,
        began: &mut Vec<(EntityId, EntityId)>,
    ) {
        for pair in &mut self.pairs {
            *pair = (pair.0.min(pair.1), pair.0.max(pair.1));
        }
        self.pairs.sort_unstable();
        self.pairs.dedup();
        // Nothing began when the pairs are the last step's, over the same
        // order, and the contacts are still the ones they made.
        if self.last_epoch == Some(epoch)
            && self.pairs == self.last
            && b.contacts == self.last_contacts
        {
            return;
        }
        // The contacts by identity, merged with the last step's to mark the
        // ones that began, which are reported in query order.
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
        self.last.clone_from(&self.pairs);
        self.last_epoch = Some(epoch);
        self.last_contacts.clone_from(&b.contacts);
    }
}

/// The way a body faces until it moves: `-z`, away from a default camera.
pub(crate) const FORWARD: [f32; 2] = [0.0, -1.0];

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

/// A world native: it reads or writes the world, so it is not
/// `deterministic`, yet it reproduces on every target. Unless it says what
/// it reaches, a system calling it runs alone.
const fn world(f: NativeFunction) -> NativeFunction {
    let f = f.reproducible(Determinism::CrossPlatform);
    match f.access {
        viso_behavior::native::NativeAccess::Undeclared => f.reaches_all(),
        _ => f,
    }
}

/// A world native that reaches nothing the systems share: a read of what
/// only a commit changes, or of what its handle already names.
const fn world_view(f: NativeFunction) -> NativeFunction {
    f.reproducible(Determinism::CrossPlatform).reaches_none()
}

pub(super) static GAME_WORLD_METHODS: [NativeFunction; 29] = [
    query::QUERY,
    records::RECORD_METHODS[0],
    records::RECORD_METHODS[1],
    records::RECORD_METHODS[2],
    records::RECORD_METHODS[3],
    records::RECORD_METHODS[4],
    records::RECORD_METHODS[5],
    records::RECORD_METHODS[6],
    world_view(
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
            let store = this.store.borrow();
            if !store.contains(id) {
                return Err(dead(id));
            }
            Ok(store.get::<Velocity>(id).map_or(Vec3::ZERO, |v| v.linear))
        }),
    ),
    world(
        viso_behavior::native!(fn "on_floor" |_cx, this: Obj<GameWorld>, id: EntityId| -> bool {
            Ok(this.store.borrow().get::<Character>(id).is_some_and(|c| c.on_floor))
        }),
    ),
    world(
        viso_behavior::native!(fn "has_tag" |_cx, this: Obj<GameWorld>, id: EntityId, tag: Tag| -> bool {
            Ok(this.store.borrow().get::<Tags>(id).is_some_and(|t| t.bits & tag.bit() != 0))
        }),
    ),
    world(
        viso_behavior::native!(fn "tagged" |_cx, this: Obj<GameWorld>, tag: Tag| -> Vec<EntityId> {
            Ok(this.tagged(tag))
        }),
    ),
    world(
        viso_behavior::native!(fn "within" |_cx, this: Obj<GameWorld>, min: Vec3, max: Vec3| -> Vec<EntityId> {
            Ok(this.within(min, max))
        }),
    ),
    world_view(
        viso_behavior::native!(fn "entities" |_cx, this: Obj<GameWorld>| -> Vec<EntityId> {
            Ok(this.entities())
        }),
    ),
    world(
        viso_behavior::native!(action "spawn" |_cx, this: Obj<GameWorld>, bundle: Bundle| -> EntityId {
            this.spawn(bundle)
        }),
    ),
    world(
        viso_behavior::native!(action "create" |_cx, this: Obj<GameWorld>| -> EntityId {
            this.create()
        }),
    ),
    world(
        viso_behavior::native!(action "promote_static" |_cx, this: Obj<GameWorld>, at: Vec3| -> Option<EntityId> {
            this.promote_static_at(at.to_array())
        }),
    ),
    world(
        viso_behavior::native!(action "despawn" |_cx, this: Obj<GameWorld>, id: EntityId| -> () {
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
    world_view(
        viso_behavior::native!(fn "origin" |_cx, this: Obj<GameWorld>| -> Vec3 {
            Ok(this.origin())
        }),
    ),
    world_view(
        viso_behavior::native!(fn "shifted" |_cx, this: Obj<GameWorld>| -> Vec3 {
            Ok(this.shifted())
        }),
    ),
    world(
        viso_behavior::native!(action "rebase" |_cx, this: Obj<GameWorld>, x: i64, z: i64| -> () {
            let cell = |v: i64| {
                i32::try_from(v).map_err(|_| NativeError::new(format!("{v} cells is past the grid")))
            };
            this.rebase((cell(x)?, cell(z)?))
        }),
    ),
    world(
        viso_behavior::native!(action "recentre" |_cx, this: Obj<GameWorld>, at: Vec3, within: i64| -> bool {
            let within = u32::try_from(within.max(0)).unwrap_or(u32::MAX);
            this.recentre(at, within)
        }),
    ),
    world(
        viso_behavior::native!(action "play" |_cx, this: Obj<GameWorld>, id: EntityId, clip: alloc::string::String, speed: f32, looped: bool, root: bool| -> () {
            this.play(id, &clip, speed, looped, root)
        }),
    ),
    world(
        viso_behavior::native!(action "stop_clip" |_cx, this: Obj<GameWorld>, id: EntityId| -> () {
            this.stop_clip(id)
        }),
    ),
    world(
        viso_behavior::native!(fn "node_at" |_cx, this: Obj<GameWorld>, id: EntityId, node: alloc::string::String| -> Vec3 {
            this.node_at(id, &node)
        }),
    ),
];

const COMPONENT: &[TypeParam] = &[TypeParam::new("T", COMPONENT_DERIVE)];

pub(super) static BUNDLE_METHODS: [NativeFunction; 31] = [
    viso_behavior::native!(fn "player" |_cx| -> Bundle { Ok(Bundle::player()) }).constant(),
    viso_behavior::native!(fn "empty" |_cx| -> Bundle { Ok(Bundle::empty()) }).constant(),
    viso_behavior::native!(fn "prefab" |_cx, prefab: super::kit::Prefab| -> Bundle {
        Ok(prefab.bundle())
    })
    .constant(),
    viso_behavior::native!(fn "character" |_cx, size: Vec3| -> Bundle {
        Ok(Bundle::new(BodyKind::Character, size))
    })
    .constant(),
    viso_behavior::native!(fn "block" |_cx, size: Vec3| -> Bundle {
        Ok(Bundle::new(BodyKind::Block, size))
    })
    .constant(),
    viso_behavior::native!(fn "sensor" |_cx, size: Vec3| -> Bundle {
        Ok(Bundle::new(BodyKind::Sensor, size))
    })
    .constant(),
    viso_behavior::native!(fn "rigid" |_cx, shape: Shape| -> Bundle {
        Ok(Bundle::shaped(BodyKind::Dynamic, shape))
    })
    .constant(),
    viso_behavior::native!(fn "kinematic" |_cx, shape: Shape| -> Bundle {
        Ok(Bundle::shaped(BodyKind::Kinematic, shape))
    })
    .constant(),
    viso_behavior::native!(fn "fixed" |_cx, shape: Shape| -> Bundle {
        Ok(Bundle::shaped(BodyKind::Block, shape))
    })
    .constant(),
    viso_behavior::native!(fn "bullet" |_cx, this: Bundle| -> Bundle { Ok(this.bullet()) })
        .constant(),
    viso_behavior::native!(fn "one_way" |_cx, this: Bundle| -> Bundle { Ok(this.one_way()) })
        .constant(),
    viso_behavior::native!(fn "decor" |_cx, this: Bundle| -> Bundle { Ok(this.decor()) })
        .constant(),
    viso_behavior::native!(fn "joint" |_cx, kind: JointKind, a: EntityId, b: EntityId| -> Bundle {
        Ok(Bundle::joint(kind, a, b))
    })
    .constant(),
    viso_behavior::native!(fn "pin" |_cx, kind: JointKind, a: EntityId| -> Bundle {
        Ok(Bundle::joint(kind, a, NOBODY))
    })
    .constant(),
    viso_behavior::native!(fn "axis" |_cx, this: Bundle, axis: Vec3| -> Bundle { Ok(this.axis(axis)) })
        .constant(),
    viso_behavior::native!(fn "limits" |_cx, this: Bundle, lower: f32, upper: f32| -> Bundle {
        Ok(this.limits(lower, upper))
    })
    .constant(),
    viso_behavior::native!(fn "motor" |_cx, this: Bundle, speed: f32, force: f32| -> Bundle {
        Ok(this.motor(speed, force))
    })
    .constant(),
    viso_behavior::native!(fn "spring" |_cx, this: Bundle, hertz: f32, damping: f32| -> Bundle {
        Ok(this.spring(hertz, damping))
    })
    .constant(),
    viso_behavior::native!(fn "density" |_cx, this: Bundle, density: f32| -> Bundle {
        Ok(this.density(density))
    })
    .constant(),
    viso_behavior::native!(fn "friction" |_cx, this: Bundle, friction: f32| -> Bundle {
        Ok(this.friction(friction))
    })
    .constant(),
    viso_behavior::native!(fn "bounce" |_cx, this: Bundle, bounce: f32| -> Bundle {
        Ok(this.bounce(bounce))
    })
    .constant(),
    viso_behavior::native!(fn "of" |_cx, key: TypeKey<0>, value: Generic<0>| -> Bundle {
        Ok(Bundle::empty().with(key.0 as i64, value.0))
    })
    .generic(COMPONENT)
    .constant(),
    viso_behavior::native!(fn "with" |_cx, this: Bundle, key: TypeKey<0>, value: Generic<0>| -> Bundle {
        Ok(this.with(key.0 as i64, value.0))
    })
    .generic(COMPONENT)
    .constant(),
    viso_behavior::native!(fn "turn" |_cx, this: Bundle, axis: Vec3, degrees: f32| -> Bundle {
        Ok(this.turn(axis, degrees))
    })
    .constant(),
    viso_behavior::native!(fn "at" |_cx, this: Bundle, at: Vec3| -> Bundle { Ok(this.at(at)) })
        .constant(),
    viso_behavior::native!(fn "scale" |_cx, this: Bundle, scale: f32| -> Bundle {
        Ok(this.scale(scale))
    })
    .constant(),
    viso_behavior::native!(fn "tag" |_cx, this: Bundle, tag: Tag| -> Bundle { Ok(this.tag(tag)) })
        .constant(),
    viso_behavior::native!(fn "model" |_cx, this: Bundle, model: Model| -> Bundle {
        Ok(this.model(model))
    })
    .constant(),
    viso_behavior::native!(fn "asset" |_cx, this: Bundle, asset: ModelRef| -> Bundle {
        Ok(this.asset(asset))
    })
    .constant(),
    viso_behavior::native!(fn "sprite" |_cx, this: Bundle, sprite: Sprite| -> Bundle {
        Ok(this.sprite(sprite))
    })
    .constant(),
    viso_behavior::native!(fn "key" |_cx, this: Bundle, key: SceneKey| -> Bundle {
        Ok(this.key(key))
    })
    .constant(),
];
