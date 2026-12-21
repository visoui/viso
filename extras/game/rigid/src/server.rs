//! [`Rigid`]: the Box3D world and what it knows of the game's entities.

use std::any::Any;
use std::fmt;
use std::sync::{Arc, RwLock};

use viso_behavior::native::Determinism;
use viso_box3d::body::{
    body_get_angular_velocity, body_get_linear_velocity, body_get_shape_count, body_get_shapes,
    body_get_transform, body_get_user_data, body_get_world_point_velocity,
    body_set_angular_velocity, body_set_linear_velocity, body_set_target_transform,
    body_set_transform, create_body, destroy_body,
};
use viso_box3d::hull::make_offset_box_hull;
use viso_box3d::id::{BodyId, ShapeId};
use viso_box3d::math_functions::{self as b3, WorldTransform};
use viso_box3d::mesh::create_mesh;
use viso_box3d::mover::{clip_vector, solve_planes};
use viso_box3d::physics_world::{
    World, body_is_valid, create_world, shape_is_valid, world_cast_mover, world_cast_ray,
    world_cast_shape, world_collide_mover, world_get_body_events, world_get_contact_events,
    world_get_sensor_events, world_overlap_shape, world_set_pre_solve_callback, world_step,
};
use viso_box3d::shape::{
    create_hull_shape, create_mesh_shape, shape_are_pre_solve_events_enabled, shape_get_body,
    shape_get_local_aabb, shape_is_sensor,
};
use viso_box3d::types::{
    BodyType, Capsule, CollisionPlane, MeshDef, MotionLocks, ShapeProxy, default_body_def,
    default_query_filter, default_shape_def, default_world_def,
};
use viso_box3d::world_fork::{world_load_state, world_save_state};
use viso_game::kit::VoxelSync;
use viso_game::storage::{ComponentId, Stamp, Store, TableId, TableView};
use viso_game::voxel::{ChunkKey, VoxelMesh};
use viso_game::{
    Body, BodyKind, Character, Collider, EngineBlob, EntityId, GRAVITY, GlobalTransform,
    HeldPhysics, NOBODY, Parent, Physics, PhysicsError, PhysicsHit, PhysicsQuery, PhysicsStep,
    PhysicsSync, PhysicsWrite, QueryShape, ResidentStatic, ShapeKind, Transform, Velocity,
};
use viso_math::{Quat, Vec3};

use crate::convert::{STATIC, arr, bits, data, entity, quat, rot, v3};
use crate::save::Held;

pub(crate) mod joints;
mod shapes;
mod vehicles;

pub(crate) use joints::JointEntry;
use shapes::{Geometry, Part, add_shape, answers_queries, bind_fields, collider_bits, parts_hash};

/// The substeps of each step.
const SUBSTEPS: i32 = 4;

/// The mover's solver rounds a step, and the motion under which it stops.
const MOVER_ROUNDS: usize = 5;
const MOVER_TOLERANCE: f32 = 0.01;

/// How far below its feet a standing character looks for its floor besides
/// the slope it walks, in metres.
const MOVER_SNAP: f32 = 0.05;

/// How far below a one-way shape's top what meets it may be and still be
/// stopped by it, in metres: a character's feet at the start of a step, a
/// rigid body's contact point.
const ONE_WAY_SLACK: f32 = 0.05;

/// How nearly along a one-way shape's up a contact with it must push what
/// stands on it, as the push's share of that up.
const ONE_WAY_UP: f32 = 0.7;

/// A one-way shape's top: its body's up (its local `+y` as the body is
/// turned), and how far along that up its top is, in the world and in its
/// body's frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Way {
    up: [f32; 3],
    top: f32,
    local: f32,
    /// Its body moves: its top is found again every step.
    moving: bool,
}

impl Way {
    /// The way of a shape whose box in its body's frame reaches `local`
    /// along the body's `+y`, the body placed by `xf`.
    fn of(xf: &WorldTransform, local: f32, moving: bool) -> Way {
        let up = arr(b3::rotate_vector(xf.q, b3::Vec3::AXIS_Y));
        Way {
            up,
            top: along(arr(xf.p), up) + local,
            local,
            moving,
        }
    }

    /// How far along its up `p` is.
    fn height(&self, p: [f32; 3]) -> f32 {
        along(p, self.up)
    }
}

/// `p` along the unit `up`.
fn along(p: [f32; 3], up: [f32; 3]) -> f32 {
    p[0] * up[0] + p[1] * up[1] + p[2] * up[2]
}

/// The one-way shapes, by shape index, with their tops. The world's
/// pre-solve callback reads it to let through what does not come down onto
/// a top along its up; the mover reads it to walk through the same.
#[derive(Debug, Default)]
pub(crate) struct OneWays {
    shapes: Vec<(ShapeId, Way)>,
}

impl OneWays {
    /// The top of `shape`, when it is one-way.
    fn top(&self, shape: ShapeId) -> Option<Way> {
        let i = self
            .shapes
            .binary_search_by_key(&shape.index1, |s| s.0.index1)
            .ok()?;
        let (id, way) = self.shapes[i];
        (id == shape).then_some(way)
    }

    /// Notes `shape` and its top.
    fn add(&mut self, shape: ShapeId, way: Way) {
        match self
            .shapes
            .binary_search_by_key(&shape.index1, |s| s.0.index1)
        {
            Ok(i) => self.shapes[i] = (shape, way),
            Err(i) => self.shapes.insert(i, (shape, way)),
        }
    }
}

/// Has `world` let a contact with a one-way shape of `ways` through unless
/// it pushes what meets the shape off its top along its up.
fn let_through(world: &mut World, ways: &Arc<RwLock<OneWays>>) {
    let ways = Arc::clone(ways);
    world_set_pre_solve_callback(
        world,
        Some(Box::new(move |a, b, point, normal| {
            // Read by every solver worker at once; written between steps.
            let ways = ways.read().expect("one-way shapes");
            // The normal points from `a` to `b`.
            let normal = arr(normal);
            let (way, push) = match (ways.top(a), ways.top(b)) {
                (Some(way), _) => (way, along(normal, way.up)),
                (None, Some(way)) => (way, -along(normal, way.up)),
                (None, None) => return true,
            };
            push >= ONE_WAY_UP && way.height(arr(point)) >= way.top - ONE_WAY_SLACK
        })),
    );
}

/// What a slide of the mover found: where it ended, the floor it stands on
/// (the body and the point), and whether it met a wall.
#[derive(Debug, Clone, Copy)]
struct Slide {
    at: [f32; 3],
    floor: Option<(BodyId, [f32; 3])>,
    wall: bool,
}

/// What the server knows of one entity's body.
#[derive(Debug, Clone)]
pub(crate) struct Entry {
    pub(crate) id: EntityId,
    pub(crate) body: BodyId,
    pub(crate) kind: BodyKind,
    /// Its collider as last read, by bits: half extents, shape, density,
    /// friction, bounce, the asset's two words, and whether it is a bullet.
    pub(crate) collider: [u32; 10],
    /// The hash of its child colliders, 0 for none.
    pub(crate) parts: u64,
    /// Whether it is a child's body, which follows its global transform.
    pub(crate) child: bool,
    /// Its transform and velocity as last read or written, by bits: a
    /// request differs from them.
    pub(crate) at: [u32; 3],
    pub(crate) turn: [u32; 4],
    pub(crate) vel: [u32; 6],
    /// A character's own motion: where it stands, how fast it goes, this
    /// tick's walk and jump, how steep a floor may be, and whether it stands
    /// on one.
    pub(crate) pos: [f32; 3],
    pub(crate) speed: [f32; 3],
    pub(crate) walk: [f32; 3],
    pub(crate) jump: f32,
    pub(crate) floor_cos: f32,
    pub(crate) step: f32,
    pub(crate) on_floor: bool,
    /// The body it stands on and where, after the last step.
    pub(crate) ground: Option<(BodyId, [f32; 3])>,
}

/// How near a body that moves a voxel terrain's chunks are made bodies of,
/// in metres beyond its place.
const VOXEL_REACH: f32 = 4.0;

/// A voxel chunk's mesh's hash: its positions' bits and its triangles,
/// FNV-1a.
fn mesh_hash(mesh: &VoxelMesh) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut eat = |w: u32| {
        for b in w.to_le_bytes() {
            h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
        }
    };
    for p in &mesh.positions {
        for v in p {
            eat(v.to_bits());
        }
    }
    for &i in &mesh.indices {
        eat(i);
    }
    h
}

/// A resident static cell's body, known by its data's content hash: the
/// same in a save, a held state and another game. Or a chunk of the voxel
/// terrain's, known by its key and its mesh's hash.
#[derive(Debug, Clone)]
pub(crate) struct Cell {
    pub(crate) hash: u64,
    /// Its boxes removed, ascending.
    pub(crate) removed: Vec<u32>,
    pub(crate) body: BodyId,
    pub(crate) voxel: Option<(ChunkKey, u64)>,
}

impl Cell {
    fn is(&self, r: &ResidentStatic) -> bool {
        self.voxel.is_none()
            && self.hash == r.hash
            && self
                .removed
                .iter()
                .map(|&i| i as usize)
                .eq(r.removed.iter())
    }
}

/// The body component ids of the store a server last synced.
#[derive(Debug, Clone, Copy)]
struct Ids {
    transform: ComponentId,
    body: ComponentId,
    collider: ComponentId,
    velocity: Option<ComponentId>,
    character: Option<ComponentId>,
    parent: Option<ComponentId>,
    global: Option<ComponentId>,
}

impl Ids {
    fn of(store: &Store) -> Option<Ids> {
        Some(Ids {
            transform: store.component::<Transform>()?,
            body: store.component::<Body>()?,
            collider: store.component::<Collider>()?,
            velocity: store.component::<Velocity>(),
            character: store.component::<Character>(),
            parent: store.component::<Parent>(),
            global: store.component::<GlobalTransform>(),
        })
    }
}

/// The rigid-body server: a Box3D world stepping the game's bodies.
///
/// Blocks are static bodies, sensors static sensor shapes, rigid bodies
/// dynamic and kinematic ones of their shape; a character is a kinematic
/// capsule as wide as its box's narrower side and as tall as its box, which
/// the mover walks: its walk is its horizontal speed, its jump is added to
/// its vertical one, and it falls at [`GRAVITY`], stopped and slid along
/// what it meets, on a floor no steeper than its `max_slope`. A child's
/// collider without a body is a shape of its parent's body, at its place; a
/// child's body is kinematic and follows its global transform, as of the
/// tick before. A hull, a mesh or a height field is made of its asset's
/// registered geometry. It steps on [`default_workers`] threads unless told
/// otherwise ([`Rigid::workers`]), the same bits on every target and thread
/// count.
pub struct Rigid {
    world: World,
    /// By entity index.
    entries: Vec<Option<Entry>>,
    /// The entity indices with an entry, in no order.
    live: Vec<u32>,
    cells: Vec<Cell>,
    cells_epoch: Option<u64>,
    /// The store's stamp after the last write-back; `None` until the first
    /// sync and after a reset, when the next sync reads everything.
    since: Option<Stamp>,
    /// Whether its world was loaded since the last sync: the sync reads
    /// every page against it rather than starting afresh.
    loaded: bool,
    /// Whether its world was read from a save since the last sync: its
    /// distance fields' shapes hold only their boxes until the sync gives
    /// them their fields again.
    fields_unbound: bool,
    ids: Option<Ids>,
    /// The bodies in query order, and each entity index's place in it.
    order: Vec<EntityId>,
    /// The characters, in query order; `remade` when a body was made since
    /// it was listed.
    characters: Vec<EntityId>,
    remade: bool,
    /// The joint entities by entity index, those with an entry, and the
    /// static body joints to the world hold to; `joints_stale` when a body
    /// was remade or dropped since the joints were checked.
    joints: Vec<Option<JointEntry>>,
    joint_live: Vec<u32>,
    anchor: Option<BodyId>,
    joints_stale: bool,
    rank: Vec<u32>,
    /// The characters touching each other after the last step, ascending.
    touching: Vec<(EntityId, EntityId)>,
    began: Vec<(EntityId, EntityId)>,
    /// Scratch: the planes the mover meets, and those of them that are
    /// floors (the plane, how upright, the body and the point).
    planes: Vec<CollisionPlane>,
    floors: Vec<(usize, f32, BodyId, [f32; 3])>,
    now: Vec<(EntityId, EntityId)>,
    /// The child colliders, by their bodies' entity index, then in query
    /// order.
    parts: Vec<Part>,
    part_rows: usize,
    geometry: Geometry,
    /// Where the children's bodies go this step.
    targets: Vec<(BodyId, WorldTransform)>,
    /// Whether it steps a flat world in the `x`–`y` plane.
    planar: bool,
    /// The one-way shapes, shared with the world's pre-solve callback.
    one_ways: Arc<RwLock<OneWays>>,
    /// The threads it steps on.
    workers: u32,
    /// The geometry of the last state it loaded, decoded.
    registry: crate::save::Registry,
    /// What it shares with the states it holds: the geometry's blobs and
    /// the worlds states are written from.
    shared: crate::save::SharedCell,
    /// The last state it loaded, as read: the next is read where it differs.
    mirror: crate::save::Mirror,
    /// The world's voxel terrain, which its chunks' cells are meshed from
    /// about the bodies.
    voxels: VoxelSync,
    /// The voxel chunks near bodies whose meshes are empty: no body, and
    /// not meshed again until an edit reaches them.
    voxel_empty: std::collections::BTreeSet<ChunkKey>,
    /// The vehicles, read each sync in query order.
    vehicles: Vec<vehicles::Wheeled>,
    /// By entity index, the write-back that last moved its body: `mark`
    /// for this step's.
    moved: Vec<u32>,
    mark: u32,
    /// Scratch: the entity indices this step moved, the tables holding
    /// bodies, and a page's moved rows (row, entity index).
    moved_ids: Vec<u32>,
    tables: Vec<TableId>,
    rows: Vec<(u32, u32)>,
}

impl fmt::Debug for Rigid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rigid")
            .field("bodies", &self.live.len())
            .field("cells", &self.cells.len())
            .finish_non_exhaustive()
    }
}

impl Default for Rigid {
    fn default() -> Rigid {
        Rigid::new()
    }
}

pub(crate) fn new_world() -> World {
    world_on(1)
}

/// The threads a server steps on unless told: half the machine's, at most
/// four (two on a phone), one without threads. More would reach efficiency
/// cores, and the solver's stage barriers wait on the slowest thread.
pub fn default_workers() -> u32 {
    if cfg!(target_family = "wasm") {
        return 1;
    }
    let cap = if cfg!(any(target_os = "android", target_os = "ios")) {
        2
    } else {
        4
    };
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    (threads / 2).clamp(1, cap) as u32
}

/// An empty world stepped on `workers` threads (the caller one of them).
fn world_on(workers: u32) -> World {
    let mut def = default_world_def();
    def.gravity = v3([0.0, -GRAVITY, 0.0]);
    def.worker_count = if workers > 1 { workers } else { 0 };
    create_world(&def)
}

impl Rigid {
    /// A server with no body yet, stepping on [`default_workers`] threads.
    pub fn new() -> Rigid {
        let one_ways = Arc::default();
        let workers = default_workers();
        let mut world = world_on(workers);
        let_through(&mut world, &one_ways);
        Rigid {
            world,
            entries: Vec::new(),
            live: Vec::new(),
            cells: Vec::new(),
            cells_epoch: None,
            since: None,
            loaded: false,
            fields_unbound: false,
            ids: None,
            order: Vec::new(),
            characters: Vec::new(),
            remade: false,
            joints: Vec::new(),
            joint_live: Vec::new(),
            anchor: None,
            joints_stale: false,
            rank: Vec::new(),
            touching: Vec::new(),
            began: Vec::new(),
            planes: Vec::new(),
            floors: Vec::new(),
            now: Vec::new(),
            parts: Vec::new(),
            part_rows: 0,
            geometry: Geometry::default(),
            targets: Vec::new(),
            planar: false,
            workers,
            registry: Default::default(),
            shared: Default::default(),
            mirror: Default::default(),
            one_ways,
            vehicles: Vec::new(),
            voxels: VoxelSync::default(),
            voxel_empty: Default::default(),
            moved: Vec::new(),
            mark: 0,
            moved_ids: Vec::new(),
            tables: Vec::new(),
            rows: Vec::new(),
        }
    }

    /// The server stepping on `workers` threads, the caller one of them:
    /// Box3D's colouring and partitions make the result the same bits on
    /// any number (`tests/determinism.rs`). One starts no thread; a target
    /// without threads steps on one whatever it asks.
    pub fn workers(mut self, workers: u32) -> Rigid {
        let workers = if cfg!(target_family = "wasm") {
            1
        } else {
            workers.max(1)
        };
        if workers != self.workers {
            self.workers = workers;
            self.clear();
        }
        self
    }

    /// A server for a flat world: every body moves in the `x`–`y` plane it
    /// starts in and turns about `z` alone, as a side view's, and a
    /// character walks along `x`.
    pub fn planar() -> Rigid {
        Rigid {
            planar: true,
            ..Rigid::new()
        }
    }

    /// The threads it steps on.
    pub fn worker_count(&self) -> u32 {
        self.workers
    }

    /// Whether it steps a flat world.
    pub fn is_planar(&self) -> bool {
        self.planar
    }

    /// Notes the one-way shapes of `body`, those its pre-solve events are
    /// enabled for.
    fn note_one_way(&mut self, body: BodyId, moving: bool) {
        let n = body_get_shape_count(&self.world, body).max(0) as usize;
        let mut shapes = vec![ShapeId::default(); n];
        body_get_shapes(&self.world, body, &mut shapes);
        let mut ways = self.one_ways.write().expect("one-way shapes");
        let xf = body_get_transform(&self.world, body);
        for shape in shapes {
            if shape_are_pre_solve_events_enabled(&self.world, shape) {
                let local = shape_get_local_aabb(&self.world, shape).upper_bound.y;
                ways.add(shape, Way::of(&xf, local, moving));
            }
        }
    }

    /// Finds the one-way shapes again after its world was replaced, and
    /// has the world let through what they let through.
    fn find_one_ways(&mut self) {
        self.one_ways
            .write()
            .expect("one-way shapes")
            .shapes
            .clear();
        let_through(&mut self.world, &self.one_ways);
        let bodies: Vec<(BodyId, bool)> = self
            .entries
            .iter()
            .flatten()
            .map(|e| (e.body, e.kind != BodyKind::Block))
            .chain(self.cells.iter().map(|c| (c.body, false)))
            .collect();
        for (body, moving) in bodies {
            if body_is_valid(&self.world, body) {
                self.note_one_way(body, moving);
            }
        }
    }

    /// Before a step: the tops of the moving one-way shapes where their
    /// bodies are, and those gone forgotten.
    fn move_one_ways(&mut self) {
        let mut ways = self.one_ways.write().expect("one-way shapes");
        if ways.shapes.is_empty() {
            return;
        }
        let world = &self.world;
        ways.shapes.retain_mut(|(shape, way)| {
            if !shape_is_valid(world, *shape) {
                return false;
            }
            if way.moving {
                let xf = body_get_transform(world, shape_get_body(world, *shape));
                *way = Way::of(&xf, way.local, true);
            }
            true
        });
    }

    /// What it knows of the entities and the cells, for a save.
    fn parts(&self) -> crate::save::Parts<'_> {
        crate::save::Parts {
            entries: crate::save::Live::Sparse(&self.entries),
            live: &self.live,
            cells: &self.cells,
            touching: &self.touching,
            joints: crate::save::Live::Sparse(&self.joints),
            joint_live: &self.joint_live,
            anchor: self.anchor,
        }
    }

    /// After a load: the next sync reads every page against what it loaded.
    fn loaded(&mut self) {
        self.find_one_ways();
        self.began.clear();
        self.order.clear();
        self.characters.clear();
        self.rank.clear();
        self.cells_epoch = None;
        self.since = None;
        self.loaded = true;
        self.parts.clear();
        self.part_rows = 0;
        self.targets.clear();
        self.vehicles.clear();
        self.geometry.forget();
    }

    /// How many bodies its world holds for entities.
    pub fn bodies(&self) -> usize {
        self.live.len()
    }

    /// How many of them are awake.
    pub fn awake(&self) -> usize {
        viso_box3d::physics_world::world_get_awake_body_count(&self.world) as usize
    }

    fn entry(&self, id: EntityId) -> Option<&Entry> {
        let e = self.entries.get(id.index() as usize)?.as_ref()?;
        (e.id == id).then_some(e)
    }

    fn kind_of(&self, id: EntityId) -> Option<BodyKind> {
        self.entry(id).map(|e| e.kind)
    }

    /// The entity of `shape`'s body; `None` for a static cell's.
    fn shape_entity(&self, shape: ShapeId) -> Option<EntityId> {
        entity(body_get_user_data(
            &self.world,
            shape_get_body(&self.world, shape),
        ))
    }

    /// Drops every body: the next sync reads the world whole.
    fn clear(&mut self) {
        self.world = world_on(self.workers);
        self.one_ways
            .write()
            .expect("one-way shapes")
            .shapes
            .clear();
        let_through(&mut self.world, &self.one_ways);
        self.entries.clear();
        self.live.clear();
        self.cells.clear();
        self.cells_epoch = None;
        self.order.clear();
        self.characters.clear();
        self.rank.clear();
        self.touching.clear();
        self.began.clear();
        self.joints.clear();
        self.joint_live.clear();
        self.anchor = None;
        self.parts.clear();
        self.part_rows = 0;
        self.targets.clear();
        self.geometry.forget();
        self.voxels = VoxelSync::default();
        self.voxel_empty.clear();
    }

    fn remove(&mut self, index: u32) {
        if let Some(e) = self.entries[index as usize].take() {
            destroy_body(&mut self.world, e.body);
            self.joints_stale = true;
        }
    }

    /// The child colliders of the entity at `index`.
    fn parts_of(&self, index: u32) -> &[Part] {
        let lo = self.parts.partition_point(|p| p.root.index() < index);
        let hi = self.parts.partition_point(|p| p.root.index() <= index);
        &self.parts[lo..hi]
    }

    /// Makes or remakes the body of `id`: a child's when `child`, placed
    /// by its global `transform`.
    #[allow(clippy::too_many_arguments)]
    fn put(
        &mut self,
        sync: &PhysicsSync<'_>,
        id: EntityId,
        kind: BodyKind,
        body: &Body,
        child: bool,
        collider: &Collider,
        transform: &Transform,
        velocity: Option<&Velocity>,
        character: Option<&Character>,
    ) {
        let index = id.index() as usize;
        if index >= self.entries.len() {
            self.entries.resize(index + 1, None);
        }
        let mut shape_bits = [0; 10];
        shape_bits[..9].copy_from_slice(&collider_bits(collider));
        shape_bits[9] = u32::from(body.bullet) | u32::from(collider.one_way) << 1;
        let parts = parts_hash(self.parts_of(id.index()));
        let at = transform.at.to_array();
        let turn = [
            transform.rot.x,
            transform.rot.y,
            transform.rot.z,
            transform.rot.w,
        ];
        let (linear, angular) = match velocity {
            Some(v) if !child => (v.linear.to_array(), v.angular.to_array()),
            _ => ([0.0; 3], [0.0; 3]),
        };
        let vel = bits([
            linear[0], linear[1], linear[2], angular[0], angular[1], angular[2],
        ]);
        if let Some(e) = &mut self.entries[index]
            && e.id == id
            && e.kind == kind
            && e.collider == shape_bits
            && e.parts == parts
            && e.child == child
        {
            // The same body: a moved transform or a changed velocity is
            // a request; a child's body goes where its parent took it.
            if e.at != bits(at) || e.turn != bits(turn) {
                if child {
                    let target = WorldTransform {
                        p: v3(at),
                        q: quat(transform.rot),
                    };
                    self.targets.push((e.body, target));
                } else {
                    let q = if kind == BodyKind::Character {
                        b3::Quat::IDENTITY
                    } else {
                        quat(transform.rot)
                    };
                    body_set_transform(&mut self.world, e.body, v3(at), q);
                }
                e.at = bits(at);
                e.turn = bits(turn);
                e.pos = at;
            }
            if e.vel != vel {
                if kind == BodyKind::Character {
                    e.speed = linear;
                } else if kind != BodyKind::Block && kind != BodyKind::Sensor {
                    body_set_linear_velocity(&mut self.world, e.body, v3(linear));
                    body_set_angular_velocity(&mut self.world, e.body, v3(angular));
                }
                e.vel = vel;
            }
            if let Some(c) = character {
                e.walk = c.walk.to_array();
                e.jump = c.jump;
                e.floor_cos = libm::cosf(c.max_slope);
                e.step = c.step_height;
            }
            return;
        }
        if self.entries[index].is_some() {
            self.remove(index as u32);
        } else {
            self.live.push(index as u32);
        }
        let mut def = default_body_def();
        def.body_type = match kind {
            _ if child => BodyType::Kinematic,
            BodyKind::Block | BodyKind::Sensor => BodyType::Static,
            BodyKind::Dynamic => BodyType::Dynamic,
            BodyKind::Kinematic | BodyKind::Character => BodyType::Kinematic,
        };
        def.position = v3(at);
        if kind != BodyKind::Character {
            def.rotation = quat(transform.rot);
            def.linear_velocity = v3(linear);
            def.angular_velocity = v3(angular);
        }
        def.is_bullet = body.bullet;
        def.user_data = data(id);
        if self.planar && !child && matches!(kind, BodyKind::Dynamic | BodyKind::Kinematic) {
            def.motion_locks = MotionLocks {
                linear_z: true,
                angular_x: true,
                angular_y: true,
                ..MotionLocks::default()
            };
        }
        self.remade = true;
        self.joints_stale = true;
        let made = create_body(&mut self.world, &def);
        let mut shape = default_shape_def();
        shape.is_sensor = kind == BodyKind::Sensor;
        shape.enable_sensor_events = kind != BodyKind::Block;
        shape.enable_contact_events = matches!(kind, BodyKind::Character | BodyKind::Dynamic);
        shape.user_data = data(id);
        // A ragdoll's bodies never collide with one another.
        if let Some(bone) = sync.store().get::<viso_game::Bone>(id) {
            shape.filter.group_index = -1 - (bone.owner.index() & 0x3fff_ffff) as i32;
        }
        let stops = !matches!(kind, BodyKind::Character | BodyKind::Sensor);
        let mut one_way = false;
        let mut surface = |shape: &mut viso_box3d::types::ShapeDef, c: &Collider| {
            shape.density = c.density;
            shape.base_material.friction = c.friction;
            shape.base_material.restitution = c.bounce;
            shape.enable_pre_solve_events = stops && c.one_way;
            one_way |= shape.enable_pre_solve_events;
        };
        surface(&mut shape, collider);
        add_shape(
            &mut self.world,
            &mut self.geometry,
            sync,
            made,
            kind,
            collider,
            &shape,
            None,
        );
        let lo = self.parts.partition_point(|p| p.root.index() < id.index());
        let hi = self.parts.partition_point(|p| p.root.index() <= id.index());
        for part in &self.parts[lo..hi] {
            surface(&mut shape, &part.collider);
            let place = (
                v3(part.at),
                quat(viso_math::Quat {
                    x: part.turn[0],
                    y: part.turn[1],
                    z: part.turn[2],
                    w: part.turn[3],
                }),
            );
            add_shape(
                &mut self.world,
                &mut self.geometry,
                sync,
                made,
                kind,
                &part.collider,
                &shape,
                Some(place),
            );
        }
        if one_way {
            self.note_one_way(made, kind != BodyKind::Block);
        }
        let (walk, jump, floor_cos, step, on_floor) =
            character.map_or(([0.0; 3], 0.0, 0.0, 0.0, false), |c| {
                (
                    c.walk.to_array(),
                    c.jump,
                    libm::cosf(c.max_slope),
                    c.step_height,
                    c.on_floor,
                )
            });
        self.entries[index] = Some(Entry {
            id,
            body: made,
            kind,
            collider: shape_bits,
            parts,
            child,
            at: bits(at),
            turn: bits(turn),
            vel,
            pos: at,
            speed: linear,
            walk,
            jump,
            floor_cos,
            step,
            on_floor,
            ground: None,
        });
    }

    /// Brings the static cells' bodies in line with `statics`.
    fn sync_cells(&mut self, statics: &[ResidentStatic], epoch: u64) {
        if self.cells_epoch == Some(epoch) {
            return;
        }
        self.cells_epoch = Some(epoch);
        // The voxel terrain's chunks stay: they are no resident cell's.
        let (voxel, cells): (Vec<Cell>, Vec<Cell>) = core::mem::take(&mut self.cells)
            .into_iter()
            .partition(|c| c.voxel.is_some());
        self.cells = voxel;
        let mut kept: Vec<Option<Cell>> = cells.into_iter().map(Some).collect();
        for r in statics {
            let found = kept
                .iter_mut()
                .find(|c| c.as_ref().is_some_and(|c| c.is(r)));
            if let Some(cell) = found.and_then(Option::take) {
                self.cells.push(cell);
                continue;
            }
            let mut def = default_body_def();
            def.user_data = STATIC;
            let body = create_body(&mut self.world, &def);
            let mut shape = default_shape_def();
            shape.user_data = STATIC;
            for (i, b) in r.data.boxes.iter().enumerate() {
                if r.removed.contains(i) || b.decor {
                    continue;
                }
                let [hx, hy, hz] = b.half;
                let hull = make_offset_box_hull(hx, hy, hz, v3(b.at));
                shape.enable_pre_solve_events = b.one_way;
                let made = create_hull_shape(&mut self.world, body, &shape, &hull);
                if b.one_way {
                    // The cell's body is unturned at the origin.
                    let top = b.at[1] + b.half[1];
                    let way = Way {
                        up: [0.0, 1.0, 0.0],
                        top,
                        local: top,
                        moving: false,
                    };
                    self.one_ways
                        .write()
                        .expect("one-way shapes")
                        .add(made, way);
                }
            }
            // Its terrain as triangles in the world, split as the tile
            // splits them.
            for tile in &r.data.terrain {
                let vertices: Vec<b3::Vec3> = (0..tile.rows)
                    .flat_map(|j| (0..tile.columns).map(move |i| (i, j)))
                    .map(|(i, j)| v3(tile.point(i, j)))
                    .collect();
                let indices: Vec<i32> = tile.triangles().flatten().map(|i| i as i32).collect();
                let mesh = create_mesh(
                    &MeshDef {
                        vertices: &vertices,
                        indices: &indices,
                        material_indices: &[],
                        weld_tolerance: 0.0,
                        weld_vertices: false,
                        use_median_split: false,
                        identify_edges: true,
                    },
                    None,
                );
                if let Some(mesh) = mesh {
                    create_mesh_shape(&mut self.world, body, &shape, &mesh, b3::Vec3::ONE);
                }
            }
            self.cells.push(Cell {
                hash: r.hash,
                removed: r.removed.iter().map(|i| i as u32).collect(),
                body,
                voxel: None,
            });
        }
        for cell in kept.into_iter().flatten() {
            destroy_body(&mut self.world, cell.body);
        }
    }

    /// Brings the voxel terrain's chunk bodies in line with the terrain
    /// `store` holds: a static mesh of each chunk within [`VOXEL_REACH`] of
    /// a body that moves, made again where an edit changed its mesh, all of
    /// them gone with the terrain. A chunk's body stays while its mesh
    /// does, so a save, a held state and a fresh field built again agree.
    fn sync_voxels(&mut self, store: &Store) {
        let changed = self.voxels.update(store);
        let rebuilt = self.voxels.rebuilt();
        let Some(dirty) = self.voxels.field_mut().map(|f| f.take_dirty()) else {
            let (voxel, rest): (Vec<Cell>, Vec<Cell>) = core::mem::take(&mut self.cells)
                .into_iter()
                .partition(|c| c.voxel.is_some());
            for c in voxel {
                destroy_body(&mut self.world, c.body);
            }
            self.cells = rest;
            self.voxel_empty.clear();
            return;
        };
        let dirty: std::collections::BTreeSet<ChunkKey> = dirty.into_iter().collect();
        if rebuilt {
            self.voxel_empty.clear();
        } else if changed {
            self.voxel_empty.retain(|k| !dirty.contains(k));
        }
        let field = self.voxels.field().expect("a field above");
        let mut wanted: std::collections::BTreeSet<ChunkKey> = self
            .cells
            .iter()
            .filter_map(|c| c.voxel.map(|(k, _)| k))
            .collect();
        for &index in &self.live {
            let Some(e) = self.entries[index as usize].as_ref() else {
                continue;
            };
            if !matches!(e.kind, BodyKind::Dynamic | BodyKind::Character) {
                continue;
            }
            let at = if e.kind == BodyKind::Character {
                e.pos
            } else {
                arr(body_get_transform(&self.world, e.body).p)
            };
            wanted.extend(field.chunks_near(at, VOXEL_REACH));
        }
        for key in wanted {
            let held = self
                .cells
                .iter()
                .position(|c| c.voxel.is_some_and(|(k, _)| k == key));
            if held.is_some() && !changed {
                continue;
            }
            if held.is_some() && !dirty.contains(&key) && !rebuilt {
                continue;
            }
            if held.is_none() && self.voxel_empty.contains(&key) {
                continue;
            }
            let mesh = field.mesh(key);
            let content = mesh_hash(&mesh);
            if let Some(i) = held {
                if self.cells[i].voxel.map(|(_, h)| h) == Some(content) {
                    continue;
                }
                let stale = self.cells.remove(i);
                destroy_body(&mut self.world, stale.body);
            }
            if mesh.indices.is_empty() {
                self.voxel_empty.insert(key);
                continue;
            }
            let vertices: Vec<b3::Vec3> = mesh.positions.iter().map(|&p| v3(p)).collect();
            let indices: Vec<i32> = mesh.indices.iter().map(|&i| i as i32).collect();
            let Some(made) = create_mesh(
                &MeshDef {
                    vertices: &vertices,
                    indices: &indices,
                    material_indices: &[],
                    weld_tolerance: 0.0,
                    weld_vertices: false,
                    use_median_split: false,
                    identify_edges: true,
                },
                None,
            ) else {
                continue;
            };
            let mut def = default_body_def();
            def.user_data = STATIC;
            let body = create_body(&mut self.world, &def);
            let mut shape = default_shape_def();
            shape.user_data = STATIC;
            create_mesh_shape(&mut self.world, body, &shape, &made, b3::Vec3::ONE);
            self.cells.push(Cell {
                hash: 0,
                removed: Vec::new(),
                body,
                voxel: Some((key, content)),
            });
        }
    }

    /// Moves the mover of `body` from `from` toward `target`, sliding along
    /// what it meets: each round collects the planes it touches, solves them
    /// and casts the solved move. A floor, no steeper than `floor_cos`
    /// allows, holds straight up, so a slope it may stand on does not slide
    /// it down. With `touch`, the characters it meets go into `now`.
    #[allow(clippy::too_many_arguments)]
    fn slide(
        &mut self,
        id: EntityId,
        body: BodyId,
        mover: &Capsule,
        floor_cos: f32,
        from: [f32; 3],
        target: [f32; 3],
        touch: bool,
    ) -> Slide {
        // A floor faces up: a slope of a right angle or more, or one that
        // is no number, is the steepest that still does.
        let floor_cos = floor_cos.max(1e-3);
        let mut out = Slide {
            at: from,
            floor: None,
            wall: false,
        };
        let filter = default_query_filter();
        for _ in 0..MOVER_ROUNDS {
            self.planes.clear();
            self.floors.clear();
            let (world, planes, now, floors) = (
                &self.world,
                &mut self.planes,
                &mut self.now,
                &mut self.floors,
            );
            let entries = &self.entries;
            let character = |t: EntityId| {
                entries
                    .get(t.index() as usize)
                    .and_then(Option::as_ref)
                    .is_some_and(|e| e.id == t && e.kind == BodyKind::Character)
            };
            let at = out.at;
            let mut wall = false;
            let ways = self.one_ways.read().expect("one-way shapes");
            let bottom = [at[0], at[1] + mover.center1.y, at[2]];
            world_collide_mover(world, v3(at), mover, filter, &mut |shape, results| {
                let other = shape_get_body(world, shape);
                if other == body || shape_is_sensor(world, shape) {
                    return true;
                }
                // A one-way shape holds only feet on its top, along its up.
                let one_way = ways.top(shape);
                let feet = |w: &Way| w.height(bottom) - mover.radius;
                if one_way.is_some_and(|w| feet(&w) < w.top - ONE_WAY_SLACK) {
                    return true;
                }
                for r in results {
                    if one_way.is_some_and(|w| along(arr(r.plane.normal), w.up) < ONE_WAY_UP) {
                        continue;
                    }
                    let mut plane = r.plane;
                    let up = plane.normal.y;
                    if up >= floor_cos {
                        floors.push((planes.len(), up, other, arr(r.point)));
                        plane = b3::Plane {
                            normal: v3([0.0, 1.0, 0.0]),
                            offset: plane.offset / up,
                        };
                    } else if up.abs() < floor_cos {
                        wall = true;
                    }
                    planes.push(CollisionPlane {
                        plane,
                        push_limit: f32::MAX,
                        push: 0.0,
                        clip_velocity: true,
                    });
                }
                let them = entity(body_get_user_data(world, other)).filter(|&t| character(t));
                if touch
                    && let Some(them) = them
                    && !results.is_empty()
                {
                    now.push((id.min(them), id.max(them)));
                }
                true
            });
            drop(ways);
            out.wall |= wall;
            let delta: [f32; 3] = core::array::from_fn(|k| target[k] - at[k]);
            let mut solved = arr(solve_planes(v3(delta), &mut self.planes).delta);
            // It stands on the steepest floor that held it up; one it moves
            // away from, as it jumps, holds nothing.
            let mut steepest = f32::NEG_INFINITY;
            for &(i, up, other, point) in &self.floors {
                if self.planes[i].push > 0.0 && up > steepest {
                    steepest = up;
                    out.floor = Some((other, point));
                }
            }
            if self.planar {
                solved[2] = 0.0;
            }
            let moved = self.cast_mover(body, mover, at, solved);
            for (at, d) in out.at.iter_mut().zip(moved) {
                *at += d;
            }
            if moved.iter().map(|d| d * d).sum::<f32>() < MOVER_TOLERANCE * MOVER_TOLERANCE {
                break;
            }
        }
        out
    }

    /// How far the mover of `body` at `from` gets along `delta` before it
    /// meets a shape other than its own, a sensor's or a character's.
    fn cast_mover(
        &self,
        body: BodyId,
        mover: &Capsule,
        from: [f32; 3],
        delta: [f32; 3],
    ) -> [f32; 3] {
        let entries = &self.entries;
        let ways = self.one_ways.read().expect("one-way shapes");
        let bottom = [from[0], from[1] + mover.center1.y, from[2]];
        let mut keep = |shape: ShapeId| {
            let other = shape_get_body(&self.world, shape);
            if other == body || shape_is_sensor(&self.world, shape) {
                return false;
            }
            // A one-way shape stops only feet coming down onto its top,
            // along its up.
            if let Some(w) = ways.top(shape) {
                let feet = w.height(bottom) - mover.radius;
                return along(delta, w.up) < 0.0 && feet >= w.top - ONE_WAY_SLACK;
            }
            // Characters push each other softly, through the planes.
            let them = entity(body_get_user_data(&self.world, other));
            !them.is_some_and(|t| {
                entries
                    .get(t.index() as usize)
                    .and_then(Option::as_ref)
                    .is_some_and(|e| e.id == t && e.kind == BodyKind::Character)
            })
        };
        let fraction = world_cast_mover(
            &self.world,
            v3(from),
            mover,
            v3(delta),
            default_query_filter(),
            Some(&mut keep),
        );
        delta.map(|d| d * fraction)
    }

    /// Walks each character `dt` seconds with the mover, setting its body's
    /// target there; the characters touching each other into `now`.
    ///
    /// A character standing on a floor, not jumping, holds to it: it does
    /// not fall, and it is drawn down onto a floor as far below as a slope
    /// it may walk would take it, so it walks down slopes and stairs rather
    /// than off them. It is carried by what it stands on. Walking into a
    /// wall no higher than its `step_height`, it steps up onto it.
    fn walk(&mut self, dt: f32) {
        self.now.clear();
        for i in 0..self.characters.len() {
            let id = self.characters[i];
            let Some(e) = self.entry(id) else {
                continue;
            };
            if e.kind != BodyKind::Character {
                continue;
            }
            let (body, half, floor_cos, step) = (e.body, self.half_of(e), e.floor_cos, e.step);
            let standing = e.on_floor && e.jump == 0.0;
            let e_ground = e.ground;
            let mut speed = e.speed;
            speed[0] = e.walk[0];
            speed[2] = if self.planar { 0.0 } else { e.walk[2] };
            if standing {
                speed[1] = 0.0;
            } else {
                speed[1] += e.jump - GRAVITY * dt;
            }
            // What it stands on moves it along.
            let mut carry = match e.ground {
                Some((ground, point)) if e.on_floor && body_is_valid(&self.world, ground) => {
                    let v = body_get_world_point_velocity(&self.world, ground, v3(point));
                    arr(v).map(|v| v * dt)
                }
                _ => [0.0; 3],
            };
            if self.planar {
                carry[2] = 0.0;
            }
            let start = e.pos;
            let mover = capsule_of(half);
            let across: [f32; 3] = core::array::from_fn(|k| {
                if k == 1 {
                    0.0
                } else {
                    speed[k] * dt + carry[k]
                }
            });
            let reach = (across[0] * across[0] + across[2] * across[2]).sqrt();
            let snap = if standing {
                let tan = (1.0 - floor_cos * floor_cos).max(0.0).sqrt() / floor_cos.max(1e-3);
                MOVER_SNAP + reach * tan
            } else {
                0.0
            };
            let target: [f32; 3] = core::array::from_fn(|k| match k {
                1 => start[1] + speed[1] * dt + carry[1] - snap,
                _ => start[k] + across[k],
            });
            let mut moved = self.slide(id, body, &mover, floor_cos, start, target, true);
            let went = |at: [f32; 3]| {
                let (x, z) = (at[0] - start[0], at[2] - start[2]);
                (x * x + z * z).sqrt()
            };
            // Blocked on the floor: up the step, across, and down onto it.
            if standing && moved.wall && step > 0.0 && went(moved.at) + 1e-3 < reach {
                let up = self.cast_mover(body, &mover, start, [0.0, step, 0.0]);
                let raised: [f32; 3] = core::array::from_fn(|k| start[k] + up[k]);
                let ahead: [f32; 3] = core::array::from_fn(|k| raised[k] + across[k]);
                let over = self.slide(id, body, &mover, floor_cos, raised, ahead, false);
                let down = self.cast_mover(body, &mover, over.at, [0.0, -(up[1] + snap), 0.0]);
                let landed: [f32; 3] = core::array::from_fn(|k| over.at[k] + down[k]);
                let pressed = [landed[0], landed[1] - MOVER_SNAP, landed[2]];
                let settled = self.slide(id, body, &mover, floor_cos, landed, pressed, false);
                // Higher and farther: on the step, or on its edge, which
                // the next steps climb over; it still stands.
                let rose = settled.at[1] > start[1] + 1e-4;
                if rose && went(settled.at) > went(moved.at) + 1e-4 {
                    let floor = settled.floor.or(moved.floor).or(e_ground);
                    moved = Slide { floor, ..settled };
                }
            }
            let mut speed = arr(clip_vector(v3(speed), &self.planes));
            if self.planar {
                // Rounding of the planes it slid along stays off its plane.
                moved.at[2] = start[2];
                speed[2] = 0.0;
            }
            let target = WorldTransform {
                p: v3(moved.at),
                q: b3::Quat::IDENTITY,
            };
            body_set_target_transform(&mut self.world, body, target, dt, true);
            let e = self.entries[id.index() as usize]
                .as_mut()
                .expect("an entry");
            e.pos = moved.at;
            e.speed = speed;
            e.on_floor = moved.floor.is_some();
            e.ground = moved.floor;
            e.walk = [0.0; 3];
            e.jump = 0.0;
        }
        self.now.sort_unstable();
        self.now.dedup();
    }

    fn half_of(&self, e: &Entry) -> [f32; 3] {
        [
            f32::from_bits(e.collider[0]),
            f32::from_bits(e.collider[1]),
            f32::from_bits(e.collider[2]),
        ]
    }

    /// The nearest hit of `proxy`, a point when it has no points, moved from
    /// `from` along `dir` up to `max`.
    fn cast(
        &self,
        query: &PhysicsQuery<'_>,
        half: Option<[f32; 3]>,
        from: [f32; 3],
        dir: [f32; 3],
        max: f32,
    ) -> Option<PhysicsHit> {
        let translation = v3(dir.map(|d| d * max));
        let mut best: Option<PhysicsHit> = None;
        let mut hit = |shape: ShapeId, point: b3::Vec3, normal: b3::Vec3, fraction: f32| -> f32 {
            if fraction == 0.0
                || shape_is_sensor(&self.world, shape)
                || !answers_queries(&self.world, shape)
            {
                return -1.0;
            }
            let entity = self.shape_entity(shape);
            if entity.is_some_and(|id| !query.alive(id)) {
                return -1.0;
            }
            if best.is_none_or(|b| fraction * max < b.distance) {
                best = Some(PhysicsHit {
                    entity,
                    point: arr(point),
                    normal: arr(normal),
                    distance: fraction * max,
                });
            }
            fraction
        };
        let filter = default_query_filter();
        match half {
            None => {
                world_cast_ray(
                    &self.world,
                    v3(from),
                    translation,
                    filter,
                    &mut |s, p, n, f, _, _, _| hit(s, p, n, f),
                );
            }
            Some(half) => {
                let points = corners(half);
                let proxy = ShapeProxy {
                    points: &points,
                    radius: 0.0,
                };
                world_cast_shape(
                    &self.world,
                    v3(from),
                    &proxy,
                    translation,
                    filter,
                    &mut |s, p, n, f, _, _, _| hit(s, p, n, f),
                );
            }
        }
        best
    }

    /// Reads the child colliders anew when any changed since the last sync:
    /// whether they differ from those it knew.
    fn read_parts(&mut self, store: &Store, ids: Ids) -> bool {
        let Some(parent) = ids.parent else {
            let had = !self.parts.is_empty();
            self.parts.clear();
            return had;
        };
        let since = self.since;
        let newer = |s: Option<Stamp>| since.is_none_or(|since| s.is_some_and(|s| s > since));
        let all = [ids.transform, ids.collider, parent];
        let none = [ids.body];
        let mut stale = since.is_none();
        let mut count = 0;
        for t in store.matching(&all, &none) {
            let table = store.table(t);
            for p in 0..table.pages() {
                count += table.entities(p).len();
                stale |= newer(Some(table.rows_stamp(p)))
                    || all.iter().any(|&c| newer(table.stamp(c, p)));
            }
        }
        // A table emptied keeps no page to stamp: the count tells.
        stale |= count != self.part_rows;
        if !stale {
            return false;
        }
        self.part_rows = count;
        let mut parts = Vec::new();
        for t in store.matching(&all, &none) {
            let table = store.table(t);
            for p in 0..table.pages() {
                let transform = table.column::<Transform>(p).unwrap_or_default();
                let collider = table.column::<Collider>(p).unwrap_or_default();
                let parents = table.column::<Parent>(p).unwrap_or_default();
                for (r, &id) in table.entities(p).iter().enumerate() {
                    let root = parents[r].entity;
                    if !store.contains(root) || !store.has::<Body>(root) {
                        continue;
                    }
                    let q = transform[r].rot;
                    parts.push(Part {
                        root,
                        id,
                        at: transform[r].at.to_array(),
                        turn: [q.x, q.y, q.z, q.w],
                        collider: collider[r],
                    });
                }
            }
        }
        // By body, then in query order.
        parts.sort_by_key(|p| p.root.index());
        let changed = parts != self.parts;
        self.parts = parts;
        changed
    }

    /// Reads the store's pages stamped since the last sync, every page after
    /// a reset, a change of the child colliders or of the geometry.
    fn read(&mut self, sync: &PhysicsSync<'_>) {
        let store = sync.store();
        let Some(ids) = Ids::of(store) else {
            return;
        };
        self.ids = Some(ids);
        let since = self.since;
        let mut all = false;
        if self.geometry.changed(sync.geometry_epoch()) {
            // The bodies of an asset's geometry are made again.
            for e in self.entries.iter_mut().flatten() {
                if e.collider[7] != 0 || e.collider[8] != 0 {
                    e.collider = [u32::MAX; 10];
                }
            }
            all = true;
        }
        if core::mem::take(&mut self.fields_unbound) {
            for e in self.entries.iter().flatten() {
                let asset = u64::from(e.collider[7]) | u64::from(e.collider[8]) << 32;
                if ShapeKind::from_index(i64::from(e.collider[3])) == Some(ShapeKind::Field) {
                    bind_fields(&mut self.world, &mut self.geometry, sync, e.body, asset);
                }
            }
        }
        all |= self.read_parts(store, ids);
        let newer =
            |s: Option<Stamp>| all || since.is_none_or(|since| s.is_some_and(|s| s > since));
        let mut structural = since.is_none();
        let mut count = 0;
        let mut tables = core::mem::take(&mut self.tables);
        tables.clear();
        tables.extend(store.matching(&[ids.transform, ids.body, ids.collider], &[]));
        // Whether a table's bodies are children's, placed by their global
        // transforms; `None` for children without one.
        let child_of = |table: &TableView<'_>| match ids.parent {
            Some(p) if table.has(p) => ids.global.filter(|&g| table.has(g)).map(|_| true),
            _ => Some(false),
        };
        for &t in &tables {
            let table = store.table(t);
            let Some(child) = child_of(&table) else {
                continue;
            };
            let place = match ids.global {
                Some(g) if child => g,
                _ => ids.transform,
            };
            for p in 0..table.pages() {
                count += table.entities(p).len();
                let rows = newer(Some(table.rows_stamp(p)));
                // The hierarchy writes the global transforms after the
                // write-back, at its stamp: a child's page is read always.
                let cols = child
                    || [
                        Some(place),
                        Some(ids.body),
                        Some(ids.collider),
                        ids.velocity,
                        ids.character,
                    ]
                    .into_iter()
                    .flatten()
                    .any(|c| newer(table.stamp(c, p)));
                if !rows && !cols {
                    continue;
                }
                structural |= rows;
                let globals: Vec<Transform>;
                let transform = if child {
                    globals = table
                        .column::<GlobalTransform>(p)
                        .unwrap_or_default()
                        .iter()
                        .map(|g| Transform {
                            at: g.at,
                            rot: g.rot,
                            scale: g.scale,
                        })
                        .collect();
                    &globals[..]
                } else {
                    table.column::<Transform>(p).unwrap_or_default()
                };
                let body = table.column::<Body>(p).unwrap_or_default();
                let collider = table.column::<Collider>(p).unwrap_or_default();
                let velocity = table.column::<Velocity>(p);
                let character = table.column::<Character>(p);
                for (r, &id) in table.entities(p).iter().enumerate() {
                    let kind =
                        BodyKind::from_index(i64::from(body[r].kind)).unwrap_or(BodyKind::Block);
                    self.put(
                        sync,
                        id,
                        kind,
                        &body[r],
                        child,
                        &collider[r],
                        &transform[r],
                        velocity.map(|v| &v[r]),
                        character.map(|c| &c[r]),
                    );
                }
            }
        }
        // A table emptied keeps no page to stamp: the count tells.
        structural |= count != self.live.len();
        if !structural {
            self.tables = tables;
            if core::mem::take(&mut self.remade) {
                self.list_characters();
            }
            return;
        }
        // Rows came or went: drop the bodies whose entities left, and put
        // the rest in query order.
        let has = |id: EntityId| {
            store.contains(id)
                && store.has::<Body>(id)
                && store.has::<Collider>(id)
                && store.has::<Transform>(id)
                && (!store.has::<Parent>(id) || store.has::<GlobalTransform>(id))
        };
        let mut i = 0;
        while i < self.live.len() {
            let index = self.live[i];
            let gone = self.entries[index as usize]
                .as_ref()
                .is_none_or(|e| !has(e.id));
            if gone {
                self.remove(index);
                self.live.swap_remove(i);
            } else {
                i += 1;
            }
        }
        self.order.clear();
        for &t in &tables {
            let table = store.table(t);
            if child_of(&table).is_none() {
                continue;
            }
            for p in 0..table.pages() {
                self.order.extend_from_slice(table.entities(p));
            }
        }
        self.rank.clear();
        self.rank.resize(self.entries.len(), u32::MAX);
        for (i, id) in self.order.iter().enumerate() {
            if let Some(r) = self.rank.get_mut(id.index() as usize) {
                *r = i as u32;
            }
        }
        self.tables = tables;
        self.remade = false;
        self.list_characters();
    }

    /// Takes the step's moved bodies from its move events, the awake ones,
    /// into their entries and `moved_ids`, marked moved this step.
    fn mark_moved(&mut self) {
        self.mark = self.mark.wrapping_add(1);
        if self.mark == 0 {
            self.moved.fill(0);
            self.mark = 1;
        }
        let mark = self.mark;
        self.moved_ids.clear();
        if self.moved.len() < self.entries.len() {
            self.moved.resize(self.entries.len(), 0);
        }
        for event in world_get_body_events(&self.world).move_events {
            let Some(id) = entity(event.user_data) else {
                continue;
            };
            let index = id.index();
            let Some(e) = self
                .entries
                .get_mut(index as usize)
                .and_then(Option::as_mut)
            else {
                continue;
            };
            if e.id != id || e.kind == BodyKind::Character || e.child {
                continue;
            }
            let linear = arr(body_get_linear_velocity(&self.world, e.body));
            let angular = arr(body_get_angular_velocity(&self.world, e.body));
            let (at, turn) = (arr(event.transform.p), rot(event.transform.q));
            e.at = bits(at);
            e.turn = bits([turn.x, turn.y, turn.z, turn.w]);
            e.vel = bits([
                linear[0], linear[1], linear[2], angular[0], angular[1], angular[2],
            ]);
            self.moved[index as usize] = mark;
            self.moved_ids.push(index);
        }
    }

    /// Writes the moved body of entity `index` into its row, by its entry.
    fn write_body(&self, store: &mut Store, index: u32) {
        let Some(e) = self.entries[index as usize].as_ref() else {
            return;
        };
        if let Some(mut t) = store.get_mut::<Transform>(e.id) {
            (t.at, t.rot) = placed(e);
        }
        if let Some(mut v) = store.get_mut::<Velocity>(e.id) {
            (v.linear, v.angular) = speeds(e);
        }
    }

    /// Writes the moved bodies a page at a time: one stamp and one copy of
    /// each page a moved body is on, none for the rest.
    fn write_pages(&mut self, store: &mut Store) {
        let mark = self.mark;
        for i in 0..self.tables.len() {
            let t = self.tables[i];
            let pages = store.table(t).pages();
            for p in 0..pages {
                self.rows.clear();
                for (r, id) in store.table(t).entities(p).iter().enumerate() {
                    let index = id.index() as usize;
                    if self.moved.get(index) == Some(&mark)
                        && self.entries[index].as_ref().is_some_and(|e| e.id == *id)
                    {
                        self.rows.push((r as u32, index as u32));
                    }
                }
                if self.rows.is_empty() {
                    continue;
                }
                match store.column_mut::<Transform>(t, p) {
                    Some(column) => {
                        for &(r, index) in &self.rows {
                            if let Some(e) = self.entries[index as usize].as_ref() {
                                let t = &mut column[r as usize];
                                (t.at, t.rot) = placed(e);
                            }
                        }
                    }
                    None => {
                        for &(_, index) in &self.rows {
                            if let Some(e) = self.entries[index as usize].as_ref()
                                && let Some(mut t) = store.get_mut::<Transform>(e.id)
                            {
                                (t.at, t.rot) = placed(e);
                            }
                        }
                    }
                }
                match store.column_mut::<Velocity>(t, p) {
                    Some(column) => {
                        for &(r, index) in &self.rows {
                            if let Some(e) = self.entries[index as usize].as_ref() {
                                let v = &mut column[r as usize];
                                (v.linear, v.angular) = speeds(e);
                            }
                        }
                    }
                    None => {
                        for &(_, index) in &self.rows {
                            if let Some(e) = self.entries[index as usize].as_ref()
                                && let Some(mut v) = store.get_mut::<Velocity>(e.id)
                            {
                                (v.linear, v.angular) = speeds(e);
                            }
                        }
                    }
                }
            }
        }
    }

    fn list_characters(&mut self) {
        self.characters.clear();
        for &id in &self.order {
            if self.kind_of(id) == Some(BodyKind::Character) {
                self.characters.push(id);
            }
        }
    }

    fn rank_of(&self, id: EntityId) -> u32 {
        self.rank
            .get(id.index() as usize)
            .copied()
            .unwrap_or(u32::MAX)
    }
}

/// The upright capsule filling the box of half extents `half`: as wide as
/// its narrower side, as tall as it.
/// A moved body's place and turn, as its entry holds them.
fn placed(e: &Entry) -> (Vec3, Quat) {
    let [x, y, z, w] = e.turn.map(f32::from_bits);
    (
        Vec3::from_array(e.at.map(f32::from_bits)),
        Quat { x, y, z, w },
    )
}

/// A moved body's linear and angular velocity, as its entry holds them.
fn speeds(e: &Entry) -> (Vec3, Vec3) {
    let v = e.vel.map(f32::from_bits);
    (Vec3::new(v[0], v[1], v[2]), Vec3::new(v[3], v[4], v[5]))
}

fn capsule_of([hx, hy, hz]: [f32; 3]) -> Capsule {
    let radius = hx.min(hz).min(hy);
    let segment = (hy - radius).max(0.0);
    Capsule {
        center1: v3([0.0, -segment, 0.0]),
        center2: v3([0.0, segment, 0.0]),
        radius,
    }
}

/// The corners of the box of half extents `half` about the origin.
fn corners([x, y, z]: [f32; 3]) -> [b3::Vec3; 8] {
    core::array::from_fn(|i| {
        let s = |bit: usize, v: f32| if i & bit == 0 { -v } else { v };
        v3([s(1, x), s(2, y), s(4, z)])
    })
}

impl Physics for Rigid {
    fn name(&self) -> &str {
        if self.planar { "planar" } else { "rigid" }
    }

    fn determinism(&self) -> Determinism {
        Determinism::CrossPlatform
    }

    fn sync(&mut self, world: &PhysicsSync<'_>) {
        if self.since.is_none() && !self.loaded {
            self.clear();
        }
        self.loaded = false;
        self.sync_cells(world.statics(), world.statics_epoch());
        let since = self.since;
        self.read(world);
        self.read_joints(world.store(), since);
        self.read_vehicles(world.store());
        self.sync_voxels(world.store());
    }

    fn step(&mut self, step: &mut PhysicsStep<'_>) {
        let dt = step.dt();
        self.sync_cells(step.statics(), step.statics_epoch());
        for (body, target) in self.targets.drain(..) {
            if body_is_valid(&self.world, body) {
                body_set_target_transform(&mut self.world, body, target, dt, true);
            }
        }
        self.walk(dt);
        self.move_one_ways();
        self.drive_vehicles(dt);
        world_step(&mut self.world, dt, SUBSTEPS);
        // The pairs that began: a sensor and a moving body, a character and
        // a rigid body, and two characters.
        let moving = |k: Option<BodyKind>| {
            matches!(
                k,
                Some(BodyKind::Character | BodyKind::Dynamic | BodyKind::Kinematic)
            )
        };
        let mut began = core::mem::take(&mut self.began);
        for e in world_get_sensor_events(&self.world).begin_events {
            let (Some(s), Some(v)) = (
                self.shape_entity(e.sensor_shape_id),
                self.shape_entity(e.visitor_shape_id),
            ) else {
                continue;
            };
            if moving(self.kind_of(v)) {
                began.push((s, v));
            }
        }
        for e in world_get_contact_events(&self.world).begin_events {
            let (Some(a), Some(b)) = (
                self.shape_entity(e.shape_id_a),
                self.shape_entity(e.shape_id_b),
            ) else {
                continue;
            };
            let pair = (self.kind_of(a), self.kind_of(b));
            if matches!(
                pair,
                (Some(BodyKind::Character), Some(BodyKind::Dynamic))
                    | (Some(BodyKind::Dynamic), Some(BodyKind::Character))
            ) {
                began.push((a, b));
            }
        }
        for &pair in &self.now {
            if self.touching.binary_search(&pair).is_err() {
                began.push(pair);
            }
        }
        core::mem::swap(&mut self.touching, &mut self.now);
        // Earlier in query order first in each pair, pairs in query order.
        for pair in &mut began {
            if self.rank_of(pair.1) < self.rank_of(pair.0) {
                *pair = (pair.1, pair.0);
            }
        }
        began.sort_unstable_by_key(|&(a, b)| (self.rank_of(a), self.rank_of(b)));
        began.dedup();
        self.began = began;
    }

    fn write_back(&mut self, world: &mut PhysicsWrite<'_>) {
        let store = world.store();
        self.mark_moved();
        if self.moved_ids.len() * 4 < self.live.len() {
            for i in 0..self.moved_ids.len() {
                let index = self.moved_ids[i];
                self.write_body(store, index);
            }
        } else {
            self.write_pages(store);
        }
        for i in 0..self.characters.len() {
            let id = self.characters[i];
            let Some(e) = self
                .entries
                .get_mut(id.index() as usize)
                .and_then(Option::as_mut)
            else {
                continue;
            };
            if e.id != id || e.kind != BodyKind::Character {
                continue;
            }
            let (at, speed, on_floor) = (e.pos, e.speed, e.on_floor);
            let ground = e
                .ground
                .filter(|&(b, _)| body_is_valid(&self.world, b))
                .and_then(|(b, _)| entity(body_get_user_data(&self.world, b)))
                .unwrap_or(NOBODY);
            let moved = store
                .get::<Transform>(id)
                .is_some_and(|t| t.at.to_array() != at);
            if moved && let Some(mut t) = store.get_mut::<Transform>(id) {
                t.at = Vec3::from_array(at);
            }
            let sped = store
                .get::<Velocity>(id)
                .is_some_and(|v| v.linear.to_array() != speed);
            if sped && let Some(mut v) = store.get_mut::<Velocity>(id) {
                v.linear = Vec3::from_array(speed);
            }
            let stale = store.get::<Character>(id).is_some_and(|c| {
                c.walk != Vec3::ZERO
                    || c.jump != 0.0
                    || c.on_floor != on_floor
                    || c.ground != ground
            });
            if stale && let Some(mut c) = store.get_mut::<Character>(id) {
                c.walk = Vec3::ZERO;
                c.jump = 0.0;
                c.on_floor = on_floor;
                c.ground = ground;
            }
            let turn = store
                .get::<Transform>(id)
                .map_or([0.0, 0.0, 0.0, 1.0], |t| {
                    [t.rot.x, t.rot.y, t.rot.z, t.rot.w]
                });
            let angular = store
                .get::<Velocity>(id)
                .map_or([0.0; 3], |v| v.angular.to_array());
            e.at = bits(at);
            e.turn = bits(turn);
            e.vel = bits([
                speed[0], speed[1], speed[2], angular[0], angular[1], angular[2],
            ]);
        }
        self.write_vehicles(store);
        self.since = Some(store.stamp());
    }

    fn contacts(&mut self, began: &mut Vec<(EntityId, EntityId)>) {
        began.append(&mut self.began);
    }

    fn query(&mut self, query: &PhysicsQuery<'_>, hits: &mut Vec<PhysicsHit>) {
        match *query.shape() {
            QueryShape::Ray { from, dir, max } => {
                hits.extend(self.cast(query, None, from, dir, max));
            }
            QueryShape::Cast {
                half,
                from,
                dir,
                max,
            } => {
                hits.extend(self.cast(query, Some(half), from, dir, max));
            }
            QueryShape::Overlap { center, half } => {
                let points = corners(half);
                let proxy = ShapeProxy {
                    points: &points,
                    radius: 0.0,
                };
                let mut found = Vec::new();
                world_overlap_shape(
                    &self.world,
                    v3(center),
                    &proxy,
                    default_query_filter(),
                    &mut |shape| {
                        if !shape_is_sensor(&self.world, shape)
                            && let Some(id) = self.shape_entity(shape)
                            && query.alive(id)
                        {
                            found.push(id);
                        }
                        true
                    },
                );
                found.sort_unstable_by_key(|&id| (self.rank_of(id), id));
                found.dedup();
                hits.extend(found.into_iter().map(|id| {
                    let at = self.entry(id).map_or(center, |e| {
                        if e.kind == BodyKind::Character {
                            e.pos
                        } else {
                            arr(body_get_transform(&self.world, e.body).p)
                        }
                    });
                    PhysicsHit {
                        entity: Some(id),
                        point: at,
                        normal: [0.0; 3],
                        distance: 0.0,
                    }
                }));
            }
        }
    }

    fn reset(&mut self) {
        self.since = None;
        self.cells_epoch = None;
    }

    /// Moves every body, static cell and character by `by`, keeping their
    /// contacts, warm starts and sleep: the step goes on as if nothing
    /// moved.
    fn rebase(&mut self, by: [f32; 3], cells: &[(u64, u64)]) {
        if self.since.is_none() {
            // Nothing read yet: the next sync reads it all where it now is.
            return;
        }
        let add = |p: [f32; 3]| [p[0] + by[0], p[1] + by[1], p[2] + by[2]];
        let world = &mut self.world;
        let mut place = |body: BodyId| {
            let xf = body_get_transform(world, body);
            body_set_transform(world, body, v3(add(arr(xf.p))), xf.q);
        };
        for e in self.entries.iter_mut().flatten() {
            place(e.body);
            e.at = add(e.at.map(f32::from_bits)).map(f32::to_bits);
            e.pos = add(e.pos);
            if let Some((_, at)) = &mut e.ground {
                *at = add(*at);
            }
        }
        for cell in &mut self.cells {
            place(cell.body);
            if let Some(&(_, new)) = cells.iter().find(|&&(old, _)| old == cell.hash) {
                cell.hash = new;
            }
        }
        if let Some(anchor) = self.anchor {
            place(anchor);
        }
        for (_, target) in &mut self.targets {
            target.p = v3(add(arr(target.p)));
        }
        let mut ways = self.one_ways.write().expect("one-way shapes");
        for (_, way) in &mut ways.shapes {
            if !way.moving {
                way.top += way.up[0] * by[0] + way.up[1] * by[1] + way.up[2] * by[2];
            }
        }
    }

    fn save(&self) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        self.save_into(&mut out);
        Some(out)
    }

    fn save_into(&self, out: &mut Vec<u8>) -> bool {
        let mut shared = crate::save::lock(&self.shared);
        crate::save::write(
            &self.world,
            self.parts(),
            out,
            shared.geometry(),
            &mut Vec::new(),
        );
        true
    }

    fn blobs_of(&self, state: &[u8], out: &mut Vec<EngineBlob>) {
        crate::save::blobs_of(state, crate::save::lock(&self.shared).geometry(), out);
    }

    fn hold(&self) -> Option<Box<dyn HeldPhysics>> {
        let mut held = Box::new(Held::default());
        self.hold_into(&mut *held);
        Some(held)
    }

    fn hold_into(&self, into: &mut dyn HeldPhysics) -> bool {
        let Some(held) = (into as &mut dyn Any).downcast_mut::<Held>() else {
            return false;
        };
        if held
            .shared
            .as_ref()
            .is_none_or(|s| !Arc::ptr_eq(s, &self.shared))
        {
            held.shared = Some(self.shared.clone());
        }
        world_save_state(&self.world, &mut held.world);
        // What the server knows changes with its world: a world of the
        // stamp the held state has is the one it holds, entries and all.
        let edits = self.world.edits.load(core::sync::atomic::Ordering::Relaxed);
        let k = &mut held.known;
        if k.edits == Some(edits) {
            return true;
        }
        k.edits = Some(edits);
        k.live.clone_from(&self.live);
        k.entries.clear();
        k.entries.extend(
            self.live
                .iter()
                .map(|&i| self.entries[i as usize].clone().expect("a live entry")),
        );
        k.cells.clone_from(&self.cells);
        k.touching.clone_from(&self.touching);
        k.joint_live.clone_from(&self.joint_live);
        k.joints.clear();
        k.joints.extend(
            self.joint_live
                .iter()
                .map(|&i| self.joints[i as usize].clone().expect("a live joint")),
        );
        k.anchor = self.anchor;
        true
    }

    fn load_held(&mut self, held: &dyn HeldPhysics) -> Result<(), PhysicsError> {
        let Some(held) = (held as &dyn Any).downcast_ref::<Held>() else {
            self.clear();
            self.since = None;
            return Err(PhysicsError::new("not a rigid world this server held"));
        };
        world_load_state(&mut self.world, &held.world);
        let k = &held.known;
        // What is live now goes, then what was held comes back: the cost is
        // the entries live, not the table's length.
        for &i in &self.live {
            self.entries[i as usize] = None;
        }
        for (&i, e) in k.live.iter().zip(&k.entries) {
            let i = i as usize;
            if i >= self.entries.len() {
                self.entries.resize(i + 1, None);
            }
            self.entries[i] = Some(e.clone());
        }
        self.live.clone_from(&k.live);
        for &i in &self.joint_live {
            self.joints[i as usize] = None;
        }
        for (&i, j) in k.joint_live.iter().zip(&k.joints) {
            let i = i as usize;
            if i >= self.joints.len() {
                self.joints.resize(i + 1, None);
            }
            self.joints[i] = Some(j.clone());
        }
        self.joint_live.clone_from(&k.joint_live);
        self.cells.clone_from(&k.cells);
        self.touching.clone_from(&k.touching);
        self.anchor = k.anchor;
        self.loaded();
        Ok(())
    }

    fn only(&self, state: &[u8], keep: &dyn Fn(EntityId) -> bool) -> Option<Vec<u8>> {
        crate::save::only(state, keep, &mut crate::save::lock(&self.shared))
    }

    fn only_held(
        &self,
        held: &dyn HeldPhysics,
        keep: &dyn Fn(EntityId) -> bool,
    ) -> Option<Vec<u8>> {
        let Some(held) = (held as &dyn Any).downcast_ref::<Held>() else {
            let mut bytes = Vec::new();
            held.encode(&mut bytes);
            return self.only(&bytes, keep);
        };
        let mut shared = crate::save::lock(&self.shared);
        Some(crate::save::only_held(held, keep, &mut shared))
    }

    fn cuts(&self, state: &[u8], cut: &mut dyn FnMut(u64, u32, u32)) {
        let mut records = Vec::new();
        if crate::save::records(state, &mut records) {
            for r in records {
                cut(r.key, r.at, r.end - r.at);
            }
        }
    }

    fn load(&mut self, state: &[u8]) -> Result<(), PhysicsError> {
        self.load_with(state, &[])
    }

    fn load_with(&mut self, state: &[u8], blobs: &[EngineBlob]) -> Result<(), PhysicsError> {
        // Read into the world it has, its arrays and threads kept, the
        // geometry decoded again only where the state's is new.
        let loaded = {
            let mut shared = crate::save::lock(&self.shared);
            let (world, registry, mirror) = (&mut self.world, &mut self.registry, &mut self.mirror);
            crate::save::load(state, world, registry, blobs, shared.geometry(), mirror)
        };
        match loaded {
            Some(k) => {
                self.entries = k.entries;
                self.live = k.live;
                self.cells = k.cells;
                self.touching = k.touching;
                self.joints = k.joints;
                self.joint_live = k.joint_live;
                self.anchor = k.anchor;
                self.loaded();
                self.fields_unbound = true;
                Ok(())
            }
            None => {
                self.clear();
                self.since = None;
                Err(PhysicsError::new("not a rigid world this build saved"))
            }
        }
    }

    fn fork(&self) -> Box<dyn Physics> {
        let fresh = if self.planar {
            Rigid::planar()
        } else {
            Rigid::new()
        };
        Box::new(fresh.workers(self.workers))
    }
}
