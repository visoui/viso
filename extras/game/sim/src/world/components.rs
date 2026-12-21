//! The built-in components: physics state (`viso::game::physics`) and what
//! the kit draws and steers by. A body is an entity holding a `Transform`,
//! a `Body` and a `Collider`; a character holds a `Character` too. They are
//! ordinary components of the one entity space: Rust systems query them,
//! `.vs` reads them through the world's natives, and snapshots, rollback and
//! the world hash carry them with every other component.

use viso_math::{Quat, Vec2, Vec3, Vec4};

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
    "viso::game::physics::Vehicle",
    /// A dynamic body carried on four wheels, each a ray down its local
    /// `-y` from a spring: front left, front right, rear left and rear
    /// right, `track` either side of its centre and its `axles` (front,
    /// rear) metres ahead (`-z`) and behind it, hung at `mount` on its `y`.
    /// A wheel's spring gives `travel` metres below its rest, at `hertz`
    /// for a quarter of the body's mass, damped by `damping` (1 is
    /// critical); its tyre of `radius` grips by `grip` times its load. Its
    /// engine pushes it at up to `power` metres a second per second on its
    /// driven wheels ([`Vehicle::REAR`], [`FRONT`](Vehicle::FRONT) or
    /// [`ALL`](Vehicle::ALL)), its brakes at up to `brake`, and its front
    /// wheels turn up to `steer` degrees.
    ///
    /// `throttle` and `turn` are this tick's, in `-1..=1` (a turn right
    /// above 0), added up by the systems and consumed by the Physics phase:
    /// a throttle against its motion brakes. What the last step found: each
    /// wheel's spring `compression` in metres (0 off the ground) and its
    /// `speed` ahead in metres a second.
    pub struct Vehicle {
        pub track: f32,
        pub axles: Vec2,
        pub mount: f32,
        pub radius: f32,
        pub travel: f32,
        pub hertz: f32,
        pub damping: f32,
        pub grip: f32,
        pub power: f32,
        pub brake: f32,
        pub steer: f32,
        pub driven: u16,
        pub throttle: f32,
        pub turn: f32,
        pub compression: Vec4,
        pub speed: f32
    }
}

impl Vehicle {
    /// Its driven wheels: the rear, the front or all four.
    pub const REAR: u16 = 0;
    pub const FRONT: u16 = 1;
    pub const ALL: u16 = 2;

    /// A car of `half` extents: wheels at its corners a fifth in, hung at
    /// its floor.
    pub fn car(half: Vec3) -> Vehicle {
        Vehicle {
            track: half.x * 0.85,
            axles: Vec2::new(half.z * 0.7, half.z * 0.7),
            mount: -half.y * 0.5,
            radius: (half.y * 0.6).clamp(0.05, 0.6),
            travel: (half.y * 0.5).clamp(0.05, 0.5),
            hertz: 1.6,
            damping: 0.45,
            grip: 1.0,
            power: 8.0,
            brake: 12.0,
            steer: 32.0,
            driven: Vehicle::REAR,
            throttle: 0.0,
            turn: 0.0,
            compression: Vec4::ZERO,
            speed: 0.0,
        }
    }

    /// Where wheel `k` hangs in its body's frame.
    pub fn mount_of(&self, k: usize) -> Vec3 {
        let x = if k.is_multiple_of(2) {
            -self.track
        } else {
            self.track
        };
        let z = if k < 2 { -self.axles.x } else { self.axles.y };
        Vec3::new(x, self.mount, z)
    }

    /// Whether wheel `k` is driven.
    pub fn drives(&self, k: usize) -> bool {
        match self.driven {
            Vehicle::FRONT => k < 2,
            Vehicle::ALL => true,
            _ => k >= 2,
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

crate::component! {
    "viso::game::physics::Tube",
    /// A link of a tube (`kit.rope`): a capsule body the frame draws as part
    /// of one smooth tube of `radius` in linear `color` through its chain,
    /// `next` the link after it (`NOBODY` for the last).
    pub struct Tube { pub next: EntityId, pub radius: f32, pub color: Vec3 }
}

crate::component! {
    "viso::game::kit::Carve",
    /// A carve of `target`'s solid (`kit.carve`): a `shape` (a
    /// [`Model`](crate::kit::Model) index) of half extents `half` centred
    /// `at` in the target's own space, applied by `op` (a
    /// [`CarveOp`](crate::kit::CarveOp) index). A target's carves apply in
    /// the order of their entities.
    pub struct Carve { pub target: EntityId, pub shape: u16, pub op: u16, pub at: Vec3, pub half: Vec3 }
}

crate::component! {
    "viso::game::kit::VoxelTerrain",
    /// The World's voxel terrain (`kit.voxels`): a field of cells `cell`
    /// metres wide, solid below `ground` metres up where no edit reached.
    /// The last of them by entity is the one drawn.
    pub struct VoxelTerrain { pub cell: f32, pub ground: f32 }
}

crate::component! {
    "viso::game::kit::VoxelEdit",
    /// An edit of the voxel terrain (`kit.voxel`): `op` (a
    /// [`VoxelOp`](crate::kit::VoxelOp) index) over a `shape` (a
    /// [`VoxelShape`](crate::kit::VoxelShape) index) of extents `size`
    /// centred `at`, of `material`. Edits apply in the order they were made
    /// in, `order` (the World's count of edits made before it), then by
    /// entity: an edit made later applies later, whatever slot its entity
    /// took.
    pub struct VoxelEdit { pub op: u16, pub shape: u16, pub material: u16, pub at: Vec3, pub size: Vec3, pub order: u64 }
}

crate::component! {
    "viso::game::kit::Carved",
    /// The model a carved body is drawn as the solid of, carves and all,
    /// in place of its [`Appearance`] (`kit.carve`).
    pub struct Carved { pub model: u16 }
}

crate::component! {
    "viso::game::physics::Bone",
    /// A body of a ragdoll (`kit.ragdoll`): node `node` of `owner`'s model
    /// rides it, placed in the body's space at `at`, turned `rot` and
    /// scaled `scale`. A joint of the ragdoll carries one of node
    /// `u32::MAX`, so the ragdoll goes whole.
    pub struct Bone { pub owner: EntityId, pub node: u32, pub at: Vec3, pub rot: Quat, pub scale: Vec3 }
}

crate::component! {
    "viso::game::physics::Ragdoll",
    /// An entity its ragdoll's bodies hold (`kit.ragdoll`): it follows
    /// `root`, `offset` from it, its own body a sensor of no push while
    /// they do (`was` the kind it had); `NOBODY` once it stands again
    /// (`kit.unragdoll`). The frame blends its model between its
    /// animation and its bodies over `ease` seconds.
    pub struct Ragdoll { pub root: EntityId, pub offset: Vec3, pub was: u16, pub ease: f32 }
}

/// No entity: the `ground` of a character in the air. The id a commit
/// stores for one, so a field set to it in place and one set through a
/// commit compare alike.
pub const NOBODY: EntityId = EntityId::new(u32::MAX, 0);
