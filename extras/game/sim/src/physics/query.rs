//! What a physics server answers between steps: the nearest body or static
//! box a ray or a moving box meets, and the bodies a box overlaps.

use alloc::vec::Vec;

use viso_behavior::native::{NativeData, NativeType, NativeValue, Param, SchemaTy, Vec3};

use viso_behavior::Value;

use super::{Arcade, Broadphase, NearScratch, grids_meeting};
use crate::grid::bounds;
use crate::storage::Store;
use crate::world::{BodyKind, EntityId};

/// The shape a query asks about.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum QueryShape {
    /// A ray from `from` along the unit `dir`, up to `max` metres.
    Ray {
        from: [f32; 3],
        dir: [f32; 3],
        max: f32,
    },
    /// A box of half extents `half` moved from `from` along the unit `dir`,
    /// up to `max` metres.
    Cast {
        half: [f32; 3],
        from: [f32; 3],
        dir: [f32; 3],
        max: f32,
    },
    /// The box at `center` of half extents `half`.
    Overlap { center: [f32; 3], half: [f32; 3] },
}

/// A query, as a server answers it at [`Physics::query`](super::Physics::query).
pub struct PhysicsQuery<'a> {
    pub(crate) shape: QueryShape,
    pub(crate) store: &'a Store,
}

impl PhysicsQuery<'_> {
    /// What it asks about.
    pub fn shape(&self) -> &QueryShape {
        &self.shape
    }

    /// Whether `id` is still alive: a body despawned since the last step is
    /// met by no query.
    pub fn alive(&self, id: EntityId) -> bool {
        self.store.contains(id)
    }
}

/// What a query met: the body, `None` for a static box; the point on its
/// surface; the normal of the face met, out of it; and how far along the ray
/// or the cast it lies, `0` for an overlap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysicsHit {
    pub entity: Option<EntityId>,
    pub point: [f32; 3],
    pub normal: [f32; 3],
    pub distance: f32,
}

impl PhysicsHit {
    /// Its type's path in the physics library.
    pub const PATH: &'static str = "viso::game::physics::PhysicsHit";
}

impl NativeValue for PhysicsHit {
    const TY: SchemaTy = SchemaTy::Value(PhysicsHit::PATH);

    fn from_value(value: &Value) -> Option<PhysicsHit> {
        let [entity, point, normal, distance] = value.fields()? else {
            return None;
        };
        Some(PhysicsHit {
            entity: Option::<EntityId>::from_value(entity)?,
            point: Vec3::from_value(point)?.to_array(),
            normal: Vec3::from_value(normal)?.to_array(),
            distance: f32::from_value(distance)?,
        })
    }

    fn into_value(self) -> Value {
        Value::record([
            self.entity.into_value(),
            Vec3::from_array(self.point).into_value(),
            Vec3::from_array(self.normal).into_value(),
            self.distance.into_value(),
        ])
    }
}

impl NativeData for PhysicsHit {
    const PATH: &'static str = PhysicsHit::PATH;
    const FIELDS: &'static [Param] = &[
        Param {
            name: "entity",
            ty: <Option<EntityId> as NativeValue>::TY,
        },
        Param {
            name: "point",
            ty: Vec3::TY,
        },
        Param {
            name: "normal",
            ty: Vec3::TY,
        },
        Param {
            name: "distance",
            ty: f32::TY,
        },
    ];
    const TYPE: NativeType = NativeType::record("PhysicsHit", PhysicsHit::FIELDS, &[]);
}

/// Where the ray from `from` along `dir` enters the box `lo..hi`: how far,
/// and the axis it enters across. `None` when it misses the box, starts
/// inside it, or runs along a face.
fn enter(from: [f32; 3], dir: [f32; 3], lo: [f32; 3], hi: [f32; 3]) -> Option<(f32, usize)> {
    let mut inside = true;
    let (mut near, mut far, mut axis) = (f32::NEG_INFINITY, f32::INFINITY, 0);
    for k in 0..3 {
        let within = lo[k] < from[k] && from[k] < hi[k];
        inside &= within;
        if dir[k] == 0.0 {
            if !within {
                return None;
            }
            continue;
        }
        let a = (lo[k] - from[k]) / dir[k];
        let b = (hi[k] - from[k]) / dir[k];
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        if a > near {
            near = a;
            axis = k;
        }
        far = far.min(b);
    }
    (!inside && near >= 0.0 && near <= far).then_some((near, axis))
}

/// The cast of `half` from `from` along `dir` against the box `at ± size`,
/// when it meets it no farther than `best`.
fn cast_at(
    (half, from, dir): ([f32; 3], [f32; 3], [f32; 3]),
    at: [f32; 3],
    size: [f32; 3],
    best: f32,
) -> Option<PhysicsHit> {
    let lo: [f32; 3] = core::array::from_fn(|k| at[k] - size[k]);
    let hi: [f32; 3] = core::array::from_fn(|k| at[k] + size[k]);
    let grown_lo = core::array::from_fn(|k| lo[k] - half[k]);
    let grown_hi = core::array::from_fn(|k| hi[k] + half[k]);
    let (t, axis) = enter(from, dir, grown_lo, grown_hi)?;
    if t >= best {
        return None;
    }
    let mut normal = [0.0; 3];
    normal[axis] = if dir[axis] > 0.0 { -1.0 } else { 1.0 };
    let point = core::array::from_fn(|k| {
        if k == axis {
            if dir[k] > 0.0 { lo[k] } else { hi[k] }
        } else {
            (from[k] + dir[k] * t).clamp(lo[k], hi[k])
        }
    });
    Some(PhysicsHit {
        entity: None,
        point,
        normal,
        // A cast starting on the face meets it at `+0`.
        distance: if t == 0.0 { 0.0 } else { t },
    })
}

impl Arcade {
    /// [`Physics::query`](super::Physics::query) over its body mirror and the
    /// static grids of its last step.
    pub(super) fn answer(&mut self, query: &PhysicsQuery<'_>, hits: &mut Vec<PhysicsHit>) {
        match query.shape {
            QueryShape::Ray { from, dir, max } => self.cast(query, [0.0; 3], from, dir, max, hits),
            QueryShape::Cast {
                half,
                from,
                dir,
                max,
            } => self.cast(query, half, from, dir, max, hits),
            QueryShape::Overlap { center, half } => {
                let b = &self.bodies;
                for &slot in &b.order {
                    let s = slot as usize;
                    let id = b.ids[s];
                    let meets = (0..3).all(|k| {
                        let reach = half[k] + b.half[s][k];
                        (center[k] - b.pos[s][k]).abs() < reach
                    });
                    if b.alive[s] && b.kind[s] != BodyKind::Sensor && meets && query.alive(id) {
                        hits.push(PhysicsHit {
                            entity: Some(id),
                            point: b.pos[s],
                            normal: [0.0; 3],
                            distance: 0.0,
                        });
                    }
                }
            }
        }
    }

    /// The nearest static box or body the box `half` meets moving from
    /// `from` along `dir`, up to `max`: the static boxes first, by rank, then
    /// the terrain and the voxel terrain, then the bodies in query order, an
    /// earlier one kept on a tie.
    fn cast(
        &mut self,
        query: &PhysicsQuery<'_>,
        half: [f32; 3],
        from: [f32; 3],
        dir: [f32; 3],
        max: f32,
        hits: &mut Vec<PhysicsHit>,
    ) {
        if max.is_nan() || max < 0.0 {
            return;
        }
        let ray = (half, from, dir);
        let mut best: Option<PhysicsHit> = None;
        let limit = |best: &Option<PhysicsHit>| best.map_or(max.next_up(), |h| h.distance);
        let Broadphase {
            statics,
            extents,
            coarse,
            flat,
            static_count,
            scratch,
            found,
            ..
        } = &mut self.bp;
        if *static_count > 0 {
            let end: [f32; 3] = core::array::from_fn(|k| from[k] + dir[k] * max);
            let mid = core::array::from_fn(|k| (from[k] + end[k]) * 0.5);
            let reach = core::array::from_fn(|k| (end[k] - from[k]).abs() * 0.5 + half[k]);
            let region = bounds(mid, reach);
            let NearScratch { grids, ids } = scratch;
            grids_meeting(statics.len(), extents, coarse, region, grids);
            found.clear();
            for &g in grids.iter() {
                statics[g as usize].query(region, ids, found);
            }
            found.sort_unstable();
            found.dedup();
            for &rank in found.iter() {
                let (at, size) = flat[rank as usize];
                // A removed box has no extent.
                if size[0].is_nan() || size[0] < 0.0 {
                    continue;
                }
                if let Some(hit) = cast_at(ray, at, size, limit(&best)) {
                    best = Some(hit);
                }
            }
        }
        // The terrain, met by the box's lowest centre.
        let low = [from[0], from[1] - half[1], from[2]];
        for tile in self.bp.ground.iter().flat_map(|c| &c.terrain) {
            if let Some((t, normal)) = tile.ray(low, dir, limit(&best).min(max)) {
                best = Some(PhysicsHit {
                    entity: None,
                    point: core::array::from_fn(|k| low[k] + dir[k] * t),
                    normal,
                    distance: t,
                });
            }
        }
        // The voxel terrain, met by a ball as wide as the box's narrowest
        // side about its centre.
        if let Some(field) = self.voxels.field() {
            let radius = half[0].min(half[1]).min(half[2]);
            let far = limit(&best).min(max);
            if let Some(t) = field.sphere_cast(from, dir, radius, far)
                && t < limit(&best)
            {
                let centre: [f32; 3] = core::array::from_fn(|k| from[k] + dir[k] * t);
                let normal = field.normal(centre);
                best = Some(PhysicsHit {
                    entity: None,
                    point: core::array::from_fn(|k| centre[k] - normal[k] * radius),
                    normal,
                    distance: t,
                });
            }
        }
        let b = &self.bodies;
        for &slot in &b.order {
            let s = slot as usize;
            if !b.alive[s] || b.kind[s] == BodyKind::Sensor || !query.alive(b.ids[s]) {
                continue;
            }
            if let Some(hit) = cast_at(ray, b.pos[s], b.half[s], limit(&best)) {
                best = Some(PhysicsHit {
                    entity: Some(b.ids[s]),
                    ..hit
                });
            }
        }
        hits.extend(best);
    }
}
