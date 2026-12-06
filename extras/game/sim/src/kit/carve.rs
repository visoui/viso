//! Carved solids: `kit.carve(target, op, shape, at, size)` cuts a shape out
//! of the solid a body is drawn as, adds one to it, or keeps only where
//! they meet. Each carve is an entity of its own holding a [`Carve`], so a
//! carve goes with its entity and a snapshot or a rollback holds them as
//! any; the target's model moves to a [`Carved`] and the frame draws the
//! target as that model's shape with each carve applied in the order of
//! their entities, working the mesh out once each time they change. The
//! body's collider stays as it was, and its carves turn with where it
//! faces.

use alloc::format;

use viso_behavior::native::NativeError;
use viso_behavior::schema_enum;
use viso_math::Vec3;

use super::Model;

use crate::world::{
    Appearance, Body, BodyKind, Bundle, Carve, Carved, EntityId, FORWARD, Facing, GameWorld,
    GlobalTransform, NOBODY, Transform,
};

schema_enum! {
    /// What a carve does to its target's solid.
    CarveOp = "viso::game::kit::CarveOp" {
        Subtract = "subtract", Union = "union", Intersect = "intersect",
    }
}

/// The models a solid is carved as, and carved by: those drawn as one
/// shape.
pub fn carvable(model: Model) -> bool {
    matches!(
        model,
        Model::Cube
            | Model::Sphere
            | Model::Capsule
            | Model::Cylinder
            | Model::Cone
            | Model::Wedge
            | Model::Ground
            | Model::Bark
            | Model::Leaves
            | Model::Floor
            | Model::Brick
            | Model::Roof
            | Model::Road
            | Model::Water
    )
}

impl GameWorld {
    /// `shape` of `size` (its whole extents) centred `at` in the world,
    /// applied to `target`'s solid by `op`; the carve's entity, `NOBODY`
    /// where the target is not there.
    pub(crate) fn carve(
        &self,
        target: EntityId,
        op: CarveOp,
        shape: Model,
        at: Vec3,
        size: Vec3,
    ) -> Result<EntityId, NativeError> {
        if !carvable(shape) {
            return Err(NativeError::new(format!(
                "a carve is a shape drawn whole (a cube, sphere, capsule, cylinder, cone, wedge or a ground, bark, leaves, floor, brick, roof, road or water block), not {}",
                Model::VARIANTS[shape as usize]
            )));
        }
        if !size.to_array().iter().all(|c| c.is_finite() && *c > 0.0) {
            return Err(NativeError::new("a carve's size is finite and above 0"));
        }
        if !at.to_array().iter().all(|c| c.is_finite()) {
            return Err(NativeError::new("a carve is somewhere"));
        }
        let writer = self.writer()?;
        let Some(centre) = self
            .part_of::<GlobalTransform>(writer, target)
            .map(|g| g.at)
            .or_else(|| self.part_of::<Transform>(writer, target).map(|t| t.at))
        else {
            self.skip();
            return Ok(NOBODY);
        };
        let store = self.store();
        let (Some(carves), Some(carved), Some(appearance)) = (
            store.component::<Carve>(),
            store.component::<Carved>(),
            store.component::<Appearance>(),
        ) else {
            return Err(NativeError::new("the world holds no carves"));
        };
        drop(store);
        if self.part_of::<Carved>(writer, target).is_none() {
            let kind = self
                .part_of::<Body>(writer, target)
                .and_then(|b| BodyKind::from_index(i64::from(b.kind)))
                .unwrap_or(BodyKind::Block);
            let model = self
                .part_of::<Appearance>(writer, target)
                .and_then(|a| Model::from_index(i64::from(a.model)))
                .unwrap_or(Model::Auto)
                .resolve(kind);
            if !carvable(model) {
                return Err(NativeError::new(format!(
                    "a body carved is drawn as one shape, not as {}",
                    Model::VARIANTS[model as usize]
                )));
            }
            self.set_part(
                writer,
                target,
                carved,
                Carved {
                    model: model as u16,
                },
            )?;
            self.set_part(
                writer,
                target,
                appearance,
                Appearance {
                    model: Model::Hidden as u16,
                },
            )?;
        }
        // Where it is in the target's own space: about its centre, turned
        // back from where it faces, as it is drawn.
        let [fx, fz] = self
            .part_of::<Facing>(writer, target)
            .map(|f| [f.dir.x, f.dir.y])
            .filter(|f| f[0] != 0.0 || f[1] != 0.0)
            .unwrap_or(FORWARD);
        let d = at - centre;
        let local = Vec3::new(-fz * d.x + fx * d.z, d.y, -fx * d.x - fz * d.z);
        let id = self.spawn(Bundle::empty())?;
        self.set_part(
            writer,
            id,
            carves,
            Carve {
                target,
                shape: shape as u16,
                op: op as u16,
                at: local,
                half: size * 0.5,
            },
        )?;
        Ok(id)
    }
}
