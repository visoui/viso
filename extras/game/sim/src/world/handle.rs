//! The `viso::game::physics::Physics` handle every hook context carries
//! (`frame.physics`, `cx.physics`, `event.physics`): the physics plugin's
//! surface over the world's bodies. Writes go in place to the body
//! components and add up in system order; reads see the bodies as the last
//! commit left them, and reading an entity that is not alive is a native
//! error. Whichever engine steps the world, the same `.vs` runs on it.

use viso_behavior::native::{
    Determinism, NativeData, NativeError, NativeFunction, NativeLibrary, NativeObject, NativeType,
    Obj, Quat, Vec3,
};

use alloc::vec::Vec;

use super::BodyKind;
use super::components::{Body, Character, Collider, Transform, Velocity};
use super::{EntityId, GameWorld, dead};
use crate::physics::{PhysicsHit, PhysicsQuery, QueryShape};

/// The world's physics, behind a `viso::game::physics::Physics` handle.
#[derive(Debug)]
pub struct WorldPhysics {
    world: Obj<GameWorld>,
}

impl WorldPhysics {
    pub(crate) fn new(world: &Obj<GameWorld>) -> Obj<WorldPhysics> {
        Obj::new(WorldPhysics {
            world: world.clone(),
        })
    }
}

impl NativeObject for WorldPhysics {
    const PATH: &'static str = "viso::game::physics::Physics";
}

impl GameWorld {
    /// `id`'s `T` as the last write left it; a native error if `id` is not
    /// alive.
    fn body<T: crate::storage::Component, R>(
        &self,
        id: EntityId,
        f: impl FnOnce(Option<&T>) -> R,
    ) -> Result<R, NativeError> {
        let store = self.store.borrow();
        if !store.contains(id) {
            return Err(dead(id));
        }
        Ok(f(store.get::<T>(id)))
    }

    /// Gives `id` the impulse `v`: a dynamic body's velocity changes by `v`
    /// over its mass, a kinematic one's by `v`; a body without a `Velocity`
    /// takes none.
    fn impulse(&self, id: EntityId, v: Vec3) -> Result<(), NativeError> {
        self.writer()?;
        // A rigid body takes the impulse over its mass; a kinematic one,
        // which has none, as a change of velocity.
        let v = {
            let store = self.store.borrow();
            let kind = store
                .get::<Body>(id)
                .and_then(|b| BodyKind::from_index(i64::from(b.kind)));
            match (kind, store.get::<Collider>(id)) {
                (Some(BodyKind::Dynamic), Some(c)) if c.mass() > 0.0 => v / c.mass(),
                _ => v,
            }
        };
        if !self.write(id, self.ids.velocity, |c: &mut Velocity| c.linear += v) {
            self.skip();
        }
        Ok(())
    }

    /// The height of the first thing under `at` within `reach` metres that
    /// `skip` does not pass over: a ray down, cast again from past each hit
    /// it skips (a ray answers the nearest hit alone). `None` for nothing.
    pub(crate) fn ground_under(
        &self,
        at: [f32; 3],
        reach: f32,
        skip: impl Fn(EntityId) -> bool,
    ) -> Option<f32> {
        let mut from = at;
        let mut left = reach;
        for _ in 0..8 {
            let ray = QueryShape::Ray {
                from,
                dir: [0.0, -1.0, 0.0],
                max: left,
            };
            let hits = self.physics_query(ray).ok()?;
            let hit = hits
                .iter()
                .min_by(|a, b| a.distance.total_cmp(&b.distance))?;
            match hit.entity {
                Some(e) if skip(e) => {
                    let past = hit.distance + 1e-3;
                    from[1] -= past;
                    left -= past;
                    if left <= 0.0 {
                        return None;
                    }
                }
                _ => return Some(from[1] - hit.distance),
            }
        }
        None
    }

    /// What the engine answers `shape` ([`Physics::query`]): the bodies and
    /// static cells as the last step left them, less those despawned since.
    /// A direction is a unit vector.
    ///
    /// # Errors
    ///
    /// While the engine steps.
    ///
    /// [`Physics::query`]: crate::Physics::query
    pub fn physics_query(&self, shape: QueryShape) -> Result<Vec<PhysicsHit>, NativeError> {
        let store = self.store.borrow();
        let Ok(mut physics) = self.physics.try_borrow_mut() else {
            return Err(NativeError::new("the physics is stepping"));
        };
        let mut hits = Vec::new();
        physics.query(
            &PhysicsQuery {
                shape,
                store: &store,
            },
            &mut hits,
        );
        Ok(hits)
    }

    /// Whether `id` is a character.
    pub(crate) fn is_character(&self, id: EntityId) -> bool {
        self.store.borrow().has_component(id, self.ids.character)
    }

    /// The nearest hit of a box of half extents `half` moved from `from` to
    /// `to`, a ray when it has none; none when they are the same point.
    fn cast(&self, half: Vec3, from: Vec3, to: Vec3) -> Result<Option<PhysicsHit>, NativeError> {
        let (from, to) = (from.to_array(), to.to_array());
        let way: [f32; 3] = core::array::from_fn(|k| to[k] - from[k]);
        let max = Vec3::from_array(way).length();
        if !(max > 0.0 && max.is_finite()) {
            return Ok(None);
        }
        let dir = way.map(|d| d / max);
        let shape = if half == Vec3::ZERO {
            QueryShape::Ray { from, dir, max }
        } else {
            let half = half.to_array().map(f32::abs);
            QueryShape::Cast {
                half,
                from,
                dir,
                max,
            }
        };
        Ok(self.physics_query(shape)?.pop())
    }

    /// Adds `v` to `id`'s angular velocity.
    fn twist(&self, id: EntityId, v: Vec3) -> Result<(), NativeError> {
        self.writer()?;
        if !self.write(id, self.ids.velocity, |c: &mut Velocity| c.angular += v) {
            self.skip();
        }
        Ok(())
    }
}

/// A physics native: it reads or writes the world, so it is not
/// `deterministic`, yet it reproduces on every target.
const fn physics(f: NativeFunction) -> NativeFunction {
    f.reproducible(Determinism::CrossPlatform).reaches_all()
}

pub(crate) static PHYSICS_METHODS: [NativeFunction; 13] = [
    physics(
        viso_behavior::native!(action "walk" |_cx, this: Obj<WorldPhysics>, id: EntityId, x: f32, z: f32| -> () {
            this.world.walk(id, x, z)
        }),
    ),
    physics(
        viso_behavior::native!(action "jump" |_cx, this: Obj<WorldPhysics>, id: EntityId, speed: f32| -> () {
            this.world.jump(id, speed)
        }),
    ),
    physics(
        viso_behavior::native!(action "teleport" |_cx, this: Obj<WorldPhysics>, id: EntityId, at: Vec3| -> () {
            this.world.teleport(id, at.to_array())
        }),
    ),
    physics(
        viso_behavior::native!(action "impulse" |_cx, this: Obj<WorldPhysics>, id: EntityId, v: Vec3| -> () {
            this.world.impulse(id, v)
        }),
    ),
    physics(
        viso_behavior::native!(action "twist" |_cx, this: Obj<WorldPhysics>, id: EntityId, v: Vec3| -> () {
            this.world.twist(id, v)
        }),
    ),
    physics(
        viso_behavior::native!(fn "position" |_cx, this: Obj<WorldPhysics>, id: EntityId| -> Vec3 {
            this.world.position(id).ok_or_else(|| dead(id))
        }),
    ),
    physics(
        viso_behavior::native!(fn "rotation" |_cx, this: Obj<WorldPhysics>, id: EntityId| -> Quat {
            this.world.body::<Transform, _>(id, |t| t.map_or(Quat::IDENTITY, |t| t.rot))
        }),
    ),
    physics(
        viso_behavior::native!(fn "velocity" |_cx, this: Obj<WorldPhysics>, id: EntityId| -> Vec3 {
            this.world.body::<Velocity, _>(id, |v| v.map_or(Vec3::ZERO, |v| v.linear))
        }),
    ),
    physics(
        viso_behavior::native!(fn "spin" |_cx, this: Obj<WorldPhysics>, id: EntityId| -> Vec3 {
            this.world.body::<Velocity, _>(id, |v| v.map_or(Vec3::ZERO, |v| v.angular))
        }),
    ),
    physics(
        viso_behavior::native!(fn "on_floor" |_cx, this: Obj<WorldPhysics>, id: EntityId| -> bool {
            this.world.body::<Character, _>(id, |c| c.is_some_and(|c| c.on_floor))
        }),
    ),
    physics(
        viso_behavior::native!(fn "raycast" |_cx, this: Obj<WorldPhysics>, from: Vec3, to: Vec3| -> Option<PhysicsHit> {
            this.world.cast(Vec3::ZERO, from, to)
        }),
    ),
    physics(
        viso_behavior::native!(fn "shapecast" |_cx, this: Obj<WorldPhysics>, half: Vec3, from: Vec3, to: Vec3| -> Option<PhysicsHit> {
            this.world.cast(half, from, to)
        }),
    ),
    physics(
        viso_behavior::native!(fn "overlap" |_cx, this: Obj<WorldPhysics>, half: Vec3, at: Vec3| -> Vec<EntityId> {
            let shape = QueryShape::Overlap { center: at.to_array(), half: half.to_array().map(f32::abs) };
            let hits = this.world.physics_query(shape)?;
            Ok(hits.into_iter().filter_map(|h| h.entity).collect::<Vec<_>>())
        }),
    ),
];

/// The physics plugins' common surface: the `Physics` handle.
pub static PHYSICS: NativeLibrary = NativeLibrary {
    path: "viso::game::physics",
    version: 1,
    functions: &[],
    types: &[
        NativeType::new("Physics", &PHYSICS_METHODS).borrowed(),
        <PhysicsHit as NativeData>::TYPE,
        <super::Shape as NativeData>::TYPE,
        NativeType::enumeration("JointKind", super::JointKind::VARIANTS),
    ],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};
