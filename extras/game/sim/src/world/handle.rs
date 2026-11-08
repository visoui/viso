//! The `viso::game::physics::Physics` handle every hook context carries
//! (`frame.physics`, `cx.physics`, `event.physics`): the physics plugin's
//! surface over the world's bodies. Writes go in place to the body
//! components and add up in system order; reads see the bodies as the last
//! commit left them, and reading an entity that is not alive is a native
//! error. Whichever engine steps the world, the same `.vs` runs on it.

use viso_behavior::native::{
    Determinism, NativeError, NativeFunction, NativeLibrary, NativeObject, NativeType, Obj, Quat,
    Vec3,
};

use super::components::{Character, Transform, Velocity};
use super::{EntityId, GameWorld, dead};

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

    /// Adds `v` to `id`'s linear velocity; a body without a `Velocity`
    /// takes none.
    fn impulse(&self, id: EntityId, v: Vec3) -> Result<(), NativeError> {
        self.writer()?;
        if !self.write(id, self.ids.velocity, |c: &mut Velocity| c.linear += v) {
            self.skip();
        }
        Ok(())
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

pub(crate) static PHYSICS_METHODS: [NativeFunction; 10] = [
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
];

/// The physics plugins' common surface: the `Physics` handle.
pub static PHYSICS: NativeLibrary = NativeLibrary {
    path: "viso::game::physics",
    version: 1,
    functions: &[],
    types: &[NativeType::new("Physics", &PHYSICS_METHODS).borrowed()],
    traits: &[],
    derives: &[],
    widgets: &[],
    session: None,
};
