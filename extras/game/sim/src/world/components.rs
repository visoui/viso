//! The built-in components: physics state (`viso::game::physics`) and what
//! the kit draws and steers by. A body is an entity holding a `Transform`,
//! a `Body` and a `Collider`; a character holds a `Character` too. They are
//! ordinary components of the one entity space: Rust systems query them,
//! `.vs` reads them through the world's natives, and snapshots, rollback and
//! the world hash carry them with every other component.

use viso_math::{Quat, Vec2, Vec3};

use crate::EntityId;
use crate::storage::ComponentId;
use crate::storage::table::Table;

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

/// Where a `Transform` and a `GlobalTransform` hold their `at`.
const AT: u32 = core::mem::offset_of!(Transform, at) as u32;

const _: () = assert!(core::mem::offset_of!(GlobalTransform, at) as u32 == AT);

/// The components that place an entity: a root's `Transform`, a child's
/// (it has a `Parent`) `GlobalTransform`.
#[derive(Clone, Copy)]
pub(crate) struct Placing {
    pub(crate) transform: ComponentId,
    /// `GlobalTransform` and `Parent`, if the store has them.
    pub(crate) child: Option<(ComponentId, ComponentId)>,
}

impl Placing {
    /// The placing components of `store`, if it registered `Transform`.
    pub(crate) fn of(store: &crate::storage::Store) -> Option<Placing> {
        Some(Placing {
            transform: store.component::<Transform>()?,
            child: store
                .component::<GlobalTransform>()
                .zip(store.component::<Parent>()),
        })
    }

    /// The column whose `at` places `table`'s rows, if they are placed.
    pub(crate) fn column(&self, table: &Table) -> Option<usize> {
        let pose = match self.child {
            Some((global, parent)) if table.meta.has(parent) && table.meta.has(global) => global,
            _ => self.transform,
        };
        table.meta.column(pose)
    }

    /// The bounds of page `p`'s positions as the page caches them, from
    /// the column [`column`](Self::column) found.
    pub(crate) fn page_bounds(&self, table: &Table, column: usize, p: usize) -> Option<[f32; 6]> {
        // SAFETY: the column holds `Transform` or `GlobalTransform`
        // records, a `Vec3` at `AT`.
        unsafe { table.page_bounds(column, AT, p) }
    }

    /// The position of row `r` of page `p`, from the column
    /// [`column`](Self::column) found.
    pub(crate) fn at(&self, table: &Table, column: usize, p: usize, r: usize) -> Vec3 {
        debug_assert!(r < table.page_len(p));
        let size = table.meta.columns[column].1 as usize;
        // SAFETY: row `r` is a written `Transform` or `GlobalTransform`,
        // a `Vec3` at `AT`.
        unsafe {
            table
                .column_page(column, p)
                .ptr()
                .add(r * size + AT as usize)
                .cast::<Vec3>()
                .read_unaligned()
        }
    }
}

/// Whether the box `b` (least x, y, z then greatest) meets `min..=max`.
pub(crate) fn meets(b: [f32; 6], min: Vec3, max: Vec3) -> bool {
    b[0] <= max.x
        && b[1] <= max.y
        && b[2] <= max.z
        && b[3] >= min.x
        && b[4] >= min.y
        && b[5] >= min.z
}

/// Whether `at` is within `min..=max`.
pub(crate) fn within(at: Vec3, min: Vec3, max: Vec3) -> bool {
    at.x >= min.x
        && at.y >= min.y
        && at.z >= min.z
        && at.x <= max.x
        && at.y <= max.y
        && at.z <= max.z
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
    /// What a body is: a [`BodyKind`](crate::BodyKind) index; a `bullet`
    /// is kept from passing through moving bodies as well as static ones
    /// (continuous collision against both).
    pub struct Body { pub kind: u16, pub bullet: bool }
}

crate::component! {
    "viso::game::physics::Collider",
    /// Its shape (a [`ShapeKind`](crate::ShapeKind) index; 0, a box of
    /// half extents `half`), the asset of a hull's, mesh's or height
    /// field's geometry, and its surface; a `one_way` collider stops only
    /// what comes down onto its top (`+y`), letting through what comes up
    /// from below or in from a side.
    pub struct Collider {
        pub half: Vec3,
        pub shape: u16,
        pub asset: u64,
        pub density: f32,
        pub friction: f32,
        pub bounce: f32,
        pub one_way: bool
    }
}

impl Collider {
    /// A box of half extents `half`.
    pub fn cuboid(half: Vec3) -> Collider {
        Collider {
            half,
            shape: 0,
            asset: 0,
            density: 1.0,
            friction: 0.5,
            bounce: 0.0,
            one_way: false,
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
    /// A joint between `a` and `b` (no entity, index `u32::MAX`, for the
    /// world), itself an entity: a [`JointKind`](crate::JointKind) index,
    /// where it holds (when `placed`, else midway between the bodies'
    /// centres as the joint is made) and the axis it turns about or slides
    /// along, in world space; `lower`..`upper` when `limit`, in degrees or metres; a motor
    /// of `speed` up to `force` when `force` is above 0; a spring of
    /// `hertz` and `damping` when `hertz` is above 0.
    pub struct Joint {
        pub a: EntityId,
        pub b: EntityId,
        pub kind: u16,
        pub anchor: Vec3,
        pub placed: bool,
        pub axis: Vec3,
        pub limit: bool,
        pub lower: f32,
        pub upper: f32,
        pub speed: f32,
        pub force: f32,
        pub hertz: f32,
        pub damping: f32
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
