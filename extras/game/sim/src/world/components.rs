//! The built-in components: physics state (`viso::game::physics`) and what
//! the kit draws and steers by. A body is an entity holding a `Transform`,
//! a `Body` and a `Collider`; a character holds a `Character` too. They are
//! ordinary components of the one entity space: Rust systems query them,
//! `.vs` reads them through the world's natives, and snapshots, rollback and
//! the world hash carry them with every other component.

use viso_math::{Quat, Vec2, Vec3};

use crate::EntityId;

crate::component! {
    "viso::game::physics::Transform",
    /// Where an entity is, in its parent's space: `at`, turned by `rot`,
    /// scaled uniformly by `scale`.
    pub struct Transform { pub at: Vec3, pub rot: Quat, pub scale: f32 }
}

impl Transform {
    /// At `at`, unturned, unscaled.
    pub fn at(at: Vec3) -> Transform {
        Transform {
            at,
            rot: Quat::IDENTITY,
            scale: 1.0,
        }
    }
}

crate::component! {
    "viso::game::physics::GlobalTransform",
    /// The world-space pose, derived from `Transform` along `Parent`.
    pub struct GlobalTransform { pub at: Vec3, pub rot: Quat, pub scale: f32 }
}

crate::component! {
    "viso::game::physics::Parent",
    /// The entity this one's `Transform` is relative to.
    pub struct Parent { pub entity: EntityId }
}

crate::component! {
    "viso::game::physics::Velocity",
    /// Metres and radians per second.
    pub struct Velocity { pub linear: Vec3, pub angular: Vec3 }
}

crate::component! {
    "viso::game::physics::Body",
    /// What a body is: a [`BodyKind`](crate::BodyKind) index.
    pub struct Body { pub kind: u16 }
}

crate::component! {
    "viso::game::physics::Collider",
    /// Its shape (0, a box of half extents `half`) and surface.
    pub struct Collider {
        pub half: Vec3,
        pub shape: u16,
        pub density: f32,
        pub friction: f32,
        pub bounce: f32
    }
}

impl Collider {
    /// A box of half extents `half`.
    pub fn cuboid(half: Vec3) -> Collider {
        Collider {
            half,
            shape: 0,
            density: 1.0,
            friction: 0.5,
            bounce: 0.0,
        }
    }
}

crate::component! {
    "viso::game::physics::Character",
    /// A walking body: this tick's `walk` and `jump`, added up in
    /// `system_order` and consumed by the Physics phase, and what the last
    /// step found.
    pub struct Character {
        pub walk: Vec3,
        pub jump: f32,
        pub max_slope: f32,
        pub step_height: f32,
        pub on_floor: bool,
        pub ground: EntityId
    }
}

impl Default for Character {
    fn default() -> Character {
        Character {
            walk: Vec3::ZERO,
            jump: 0.0,
            max_slope: core::f32::consts::FRAC_PI_4,
            step_height: super::STEP_UP,
            on_floor: false,
            ground: NOBODY,
        }
    }
}

crate::component! {
    "viso::game::physics::Joint",
    /// A joint between `a` and `b`, itself an entity.
    pub struct Joint {
        pub a: EntityId,
        pub b: EntityId,
        pub kind: u16,
        pub anchor: Vec3,
        pub axis: Vec3
    }
}

crate::component! {
    "viso::game::Tags",
    /// Gameplay tags, one bit per variant of the package's tag enum.
    pub struct Tags { pub bits: u64 }
}

crate::component! {
    "viso::game::kit::Appearance",
    /// What the entity is drawn as: a [`Model`](crate::kit::Model) index.
    pub struct Appearance { pub model: u16 }
}

crate::component! {
    "viso::game::AssetModel",
    /// The glTF model the entity is drawn as, by its resource id (the hash
    /// of the path `asset("….glb")` named), in place of its Kit model.
    pub struct AssetModel { pub resource: u64 }
}

crate::component! {
    "viso::game::scene::Keyed",
    /// The stable key of the scene object the entity was spawned as (a
    /// [`SceneKey`](crate::SceneKey)): what a World Rebuild finds it by.
    pub struct Keyed { pub key: u64 }
}

crate::component! {
    "viso::game::kit::Facing",
    /// The horizontal direction it faces, a unit `(x, z)`.
    pub struct Facing { pub dir: Vec2 }
}

/// No entity: the `ground` of a character in the air.
pub const NOBODY: EntityId = EntityId::new(u32::MAX, u32::MAX);
