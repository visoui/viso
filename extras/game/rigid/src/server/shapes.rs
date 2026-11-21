//! The shapes of a body: its collider's, made of a box, a ball, a capsule or
//! a registered asset's geometry, and its child colliders' at their places.
//! A distance field's body holds the field itself as well, which balls
//! collide with in place of its surface.

use std::collections::BTreeMap;
use std::sync::Arc;

use viso_box3d::body::{body_get_shape_count, body_get_shapes};
use viso_box3d::field::DistanceField as Solid;
use viso_box3d::height_field::create_height_field;
use viso_box3d::hull::{create_hull, make_box_hull};
use viso_box3d::id::{BodyId, ShapeId};
use viso_box3d::math_functions::{self as b3, rotate_vector};
use viso_box3d::mesh::create_mesh;
use viso_box3d::physics_world::World;
use viso_box3d::shape::{
    create_capsule_shape, create_field_shape, create_height_field_shape, create_hull_shape,
    create_mesh_shape, create_sphere_shape, shape_bind_field, shape_get_type,
};
use viso_box3d::types::{
    HeightFieldData, HeightFieldDef, HullData, MeshData, MeshDef, ShapeDef, ShapeType, Sphere,
};
use viso_game::field::DistanceField;
use viso_game::{BodyKind, Collider, CollisionShape, EntityId, PhysicsSync, ShapeKind};

use crate::convert::{bits, v3};

use super::capsule_of;

/// The most points a hull keeps.
const HULL_POINTS: i32 = 64;

/// The collision category of a ball's shapes. A distance field's own shape
/// collides with balls alone, and its surface's with all but balls: a ball
/// meets the field once, where the field puts it.
const BALL: u64 = 1 << 63;

/// A distance field as Box3D's solid: the grid's distance and way out.
#[derive(Debug)]
struct Grid(Arc<DistanceField>);

impl Solid for Grid {
    fn distance(&self, p: b3::Vec3) -> (f32, b3::Vec3) {
        let p = [p.x, p.y, p.z];
        (self.0.distance(p), v3(self.0.normal(p)))
    }

    fn bounds(&self) -> b3::AABB {
        let (lo, hi) = self.0.bounds();
        b3::AABB {
            lower_bound: v3(lo),
            upper_bound: v3(hi),
        }
    }
}

/// A child collider of a body: its entity, its place in the body's space,
/// and its collider.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Part {
    pub(crate) root: EntityId,
    pub(crate) id: EntityId,
    pub(crate) at: [f32; 3],
    pub(crate) turn: [f32; 4],
    pub(crate) collider: Collider,
}

impl Part {
    /// Folds its bits into `hash`.
    fn hash(&self, hash: u64) -> u64 {
        let words = [self.id.index(), self.id.generation()]
            .into_iter()
            .chain(bits(self.at))
            .chain(bits(self.turn))
            .chain(collider_bits(&self.collider));
        words.fold(hash, |h, w| {
            (h ^ u64::from(w)).wrapping_mul(0x100_0000_01b3)
        })
    }
}

/// The hash of `parts`, 0 for none.
pub(crate) fn parts_hash(parts: &[Part]) -> u64 {
    if parts.is_empty() {
        return 0;
    }
    parts
        .iter()
        .fold(0xcbf2_9ce4_8422_2325, |h, p| p.hash(h))
        .max(1)
}

/// A collider's bits: half extents, shape, density, friction, bounce and
/// the asset's two words.
pub(crate) fn collider_bits(c: &Collider) -> [u32; 9] {
    [
        c.half.x.to_bits(),
        c.half.y.to_bits(),
        c.half.z.to_bits(),
        u32::from(c.shape),
        c.density.to_bits(),
        c.friction.to_bits(),
        c.bounce.to_bits(),
        c.asset as u32,
        (c.asset >> 32) as u32,
    ]
}

/// The geometry made of the registered assets, by asset, for the epoch it
/// was made in: a mesh's, a height field's, a distance field's solid, and
/// the hull of each.
#[derive(Debug, Clone, Default)]
pub(crate) struct Geometry {
    /// `None` until the first sync and after a load or a reset, when the
    /// sync takes the world's epoch as its own.
    pub(crate) epoch: Option<u64>,
    hulls: BTreeMap<u64, Option<Arc<HullData>>>,
    meshes: BTreeMap<u64, Option<Arc<MeshData>>>,
    fields: BTreeMap<u64, Arc<HeightFieldData>>,
    solids: BTreeMap<u64, Arc<dyn Solid>>,
}

impl Geometry {
    /// Whether the world's geometry changed since the bodies were made of
    /// it; it forgets what it made then.
    pub(crate) fn changed(&mut self, epoch: u64) -> bool {
        let changed = self.epoch.is_some_and(|e| e != epoch);
        if self.epoch != Some(epoch) {
            self.hulls.clear();
            self.meshes.clear();
            self.fields.clear();
            self.solids.clear();
            self.epoch = Some(epoch);
        }
        changed
    }

    pub(crate) fn forget(&mut self) {
        *self = Geometry::default();
    }

    fn hull(&mut self, asset: u64, shape: &CollisionShape) -> Option<Arc<HullData>> {
        self.hulls
            .entry(asset)
            .or_insert_with(|| hull_of(&points_of(shape), None))
            .clone()
    }

    fn mesh(&mut self, asset: u64, shape: &CollisionShape) -> Option<Arc<MeshData>> {
        self.meshes
            .entry(asset)
            .or_insert_with(|| mesh_of(shape))
            .clone()
    }

    fn solid(&mut self, asset: u64, shape: &CollisionShape) -> Option<Arc<dyn Solid>> {
        let CollisionShape::Field(field) = shape else {
            return None;
        };
        let solid = self
            .solids
            .entry(asset)
            .or_insert_with(|| Arc::new(Grid(field.clone())));
        Some(solid.clone())
    }

    fn field(&mut self, asset: u64, shape: &CollisionShape) -> Option<Arc<HeightFieldData>> {
        if let Some(f) = self.fields.get(&asset) {
            return Some(f.clone());
        }
        let field = field_of(shape)?;
        self.fields.insert(asset, field.clone());
        Some(field)
    }
}

/// The points of a shape's hull: a hull's and a mesh's own, a height
/// field's box, a distance field's surface's.
fn points_of(shape: &CollisionShape) -> Vec<b3::Vec3> {
    match shape {
        CollisionShape::Field(field) => {
            let (vertices, _) = field.surface();
            vertices.iter().map(|&p| v3(zeroed(p))).collect()
        }
        CollisionShape::Hull { points } => points.iter().map(|&p| v3(zeroed(p))).collect(),
        CollisionShape::Mesh { vertices, .. } => vertices.iter().map(|&p| v3(zeroed(p))).collect(),
        CollisionShape::HeightField {
            columns,
            rows,
            heights,
            cell,
        } => {
            let (lo, hi) = heights
                .iter()
                .fold((f32::MAX, f32::MIN), |(lo, hi), &h| (lo.min(h), hi.max(h)));
            let hi = if hi > lo { hi } else { lo + 0.01 };
            let x = cell[0] * (columns - 1) as f32;
            let z = cell[1] * (rows - 1) as f32;
            let mut points = Vec::with_capacity(8);
            for k in 0..8 {
                points.push(v3([
                    if k & 1 == 0 { 0.0 } else { x },
                    if k & 2 == 0 { lo } else { hi },
                    if k & 4 == 0 { 0.0 } else { z },
                ]));
            }
            points
        }
    }
}

/// Each zero +0: the same geometry hashes alike on every target.
fn zeroed(p: [f32; 3]) -> [f32; 3] {
    p.map(|v| v + 0.0)
}

/// The hull of `points`, placed by `place`.
fn hull_of(points: &[b3::Vec3], place: Option<(b3::Vec3, b3::Quat)>) -> Option<Arc<HullData>> {
    let placed: Vec<b3::Vec3>;
    let points = match place {
        Some((p, q)) => {
            placed = points
                .iter()
                .map(|&v| {
                    let r = rotate_vector(q, v);
                    v3([r.x + p.x + 0.0, r.y + p.y + 0.0, r.z + p.z + 0.0])
                })
                .collect();
            &placed[..]
        }
        None => points,
    };
    create_hull(points, HULL_POINTS)
}

/// A mesh's triangles, or the surface a distance field bounds.
fn mesh_of(shape: &CollisionShape) -> Option<Arc<MeshData>> {
    let surface;
    let (vertices, triangles) = match shape {
        CollisionShape::Mesh {
            vertices,
            triangles,
        } => (vertices, triangles),
        CollisionShape::Field(field) => {
            surface = field.surface();
            (&surface.0, &surface.1)
        }
        _ => return None,
    };
    if triangles.is_empty() {
        return None;
    }
    let vertices: Vec<b3::Vec3> = vertices.iter().map(|&p| v3(zeroed(p))).collect();
    let indices: Vec<i32> = triangles.iter().flatten().map(|&i| i as i32).collect();
    create_mesh(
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
    )
}

fn field_of(shape: &CollisionShape) -> Option<Arc<HeightFieldData>> {
    let CollisionShape::HeightField {
        columns,
        rows,
        heights,
        cell,
    } = shape
    else {
        return None;
    };
    let heights: Vec<f32> = heights.iter().map(|h| h + 0.0).collect();
    let (lo, hi) = heights
        .iter()
        .fold((f32::MAX, f32::MIN), |(lo, hi), &h| (lo.min(h), hi.max(h)));
    Some(create_height_field(&HeightFieldDef {
        heights: &heights,
        material_indices: &[],
        scale: v3([cell[0], 1.0, cell[1]]),
        count_x: *columns as i32,
        count_z: *rows as i32,
        global_minimum_height: lo,
        global_maximum_height: hi.max(lo),
        clockwise_winding: false,
    }))
}

/// Adds the shape of `collider` to `body` of `kind`, placed by `place` in
/// its space (`None` for its centre): a mesh for a static or kinematic
/// body's own collider (a distance field's surface), a height field for a
/// static one's, the hull of each otherwise; a box of its half extents when its asset has no geometry.
/// A body's own distance field, but a sensor's, a character's or a one-way
/// one's, is a shape of its body as well, the one balls collide with.
#[allow(clippy::too_many_arguments)]
pub(crate) fn add_shape(
    world: &mut World,
    geometry: &mut Geometry,
    sync: &PhysicsSync<'_>,
    body: BodyId,
    kind: BodyKind,
    collider: &Collider,
    def: &ShapeDef,
    place: Option<(b3::Vec3, b3::Quat)>,
) {
    let half = collider.half.to_array();
    let shape = collider.shape_of().kind;
    let asset = sync.geometry(collider.asset);
    let main = place.is_none();
    let (p, q) = place.unwrap_or((b3::Vec3::ZERO, b3::Quat::IDENTITY));
    let solid = match (kind, shape, asset) {
        (BodyKind::Block | BodyKind::Kinematic | BodyKind::Dynamic, ShapeKind::Field, Some(g))
            if main && !collider.one_way =>
        {
            geometry.solid(collider.asset, g)
        }
        _ => None,
    };
    let mut def = def.clone();
    if let Some(solid) = solid {
        let mut balls = def.clone();
        balls.filter.mask_bits = BALL;
        create_field_shape(world, body, &balls, &solid);
        def.filter.mask_bits &= !BALL;
    }
    let def = &mut def;
    let hull = match (kind, shape, asset) {
        (BodyKind::Character, ..) if main => {
            let capsule = capsule_of(half);
            create_capsule_shape(world, body, def, &capsule);
            return;
        }
        (_, ShapeKind::Capsule, _) => {
            let mut capsule = capsule_of(half);
            let at = |c: b3::Vec3| {
                let r = rotate_vector(q, c);
                v3([r.x + p.x, r.y + p.y, r.z + p.z])
            };
            capsule.center1 = at(capsule.center1);
            capsule.center2 = at(capsule.center2);
            create_capsule_shape(world, body, def, &capsule);
            return;
        }
        (_, ShapeKind::Ball, _) => {
            let sphere = Sphere {
                center: p,
                radius: half[0],
            };
            def.filter.category_bits = BALL;
            create_sphere_shape(world, body, def, &sphere);
            return;
        }
        (
            BodyKind::Block | BodyKind::Sensor | BodyKind::Kinematic,
            ShapeKind::Mesh | ShapeKind::Field,
            Some(g),
        ) if main => {
            if let Some(mesh) = geometry.mesh(collider.asset, g) {
                create_mesh_shape(world, body, def, &mesh, b3::Vec3::ONE);
                return;
            }
            None
        }
        (BodyKind::Block | BodyKind::Sensor, ShapeKind::HeightField, Some(g)) if main => {
            if let Some(field) = geometry.field(collider.asset, g) {
                create_height_field_shape(world, body, def, &field);
                return;
            }
            None
        }
        (
            _,
            ShapeKind::Hull | ShapeKind::Mesh | ShapeKind::HeightField | ShapeKind::Field,
            Some(g),
        ) => match place {
            None => geometry.hull(collider.asset, g),
            Some(place) => hull_of(&points_of(g), Some(place)),
        },
        _ => None,
    };
    let hull = hull.unwrap_or_else(|| match place {
        None => make_box_hull(half[0], half[1], half[2]),
        Some(place) => {
            let [x, y, z] = half;
            let corners: Vec<b3::Vec3> = (0..8)
                .map(|k| {
                    v3([
                        if k & 1 == 0 { -x } else { x },
                        if k & 2 == 0 { -y } else { y },
                        if k & 4 == 0 { -z } else { z },
                    ])
                })
                .collect();
            hull_of(&corners, Some(place)).unwrap_or_else(|| make_box_hull(x, y, z))
        }
    });
    create_hull_shape(world, body, def, &hull);
}

/// Gives `body`'s distance field shapes their field again, that of
/// `asset`: a world read from a save holds only their boxes.
pub(crate) fn bind_fields(
    world: &mut World,
    geometry: &mut Geometry,
    sync: &PhysicsSync<'_>,
    body: BodyId,
    asset: u64,
) {
    let Some(solid) = sync.geometry(asset).and_then(|g| geometry.solid(asset, g)) else {
        return;
    };
    if !viso_box3d::physics_world::body_is_valid(world, body) {
        return;
    }
    let mut shapes = vec![ShapeId::default(); body_get_shape_count(world, body) as usize];
    body_get_shapes(world, body, &mut shapes);
    for shape in shapes {
        if shape_get_type(world, shape) == ShapeType::Field {
            shape_bind_field(world, shape, &solid);
        }
    }
}

/// Whether a query meets `shape`: a distance field's own shape is met as
/// its surface's shape.
pub(crate) fn answers_queries(world: &World, shape: ShapeId) -> bool {
    shape_get_type(world, shape) != ShapeType::Field
}
