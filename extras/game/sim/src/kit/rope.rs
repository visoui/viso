//! Ropes: `kit.rope(a, b, links, radius, color)` hangs a chain of capsule
//! bodies from `a` to `b`, each joined to the next by a ball joint at
//! their shared end, the first to `a` and the last to `b` where they are.
//! The rigid-body server swings it as any bodies; each link carries a
//! [`Tube`] naming the next, so the frame draws the chain as one smooth
//! tube through it.

use alloc::format;
use alloc::vec::Vec;

use viso_behavior::native::NativeError;
use viso_math::Vec3;

use super::Model;

use crate::world::{
    BodyKind, Bundle, EntityId, GameWorld, JointKind, NOBODY, Shape, Transform, Tube,
};

/// The most links a rope has.
pub const MAX_LINKS: i64 = 64;

impl GameWorld {
    /// A rope of `links` capsules of `radius` from `a` to `b`, in `color`;
    /// its links, `a`'s end first.
    pub(crate) fn rope(
        &self,
        a: EntityId,
        b: EntityId,
        links: i64,
        radius: f32,
        color: Vec3,
    ) -> Result<Vec<EntityId>, NativeError> {
        if !(1..=MAX_LINKS).contains(&links) {
            return Err(NativeError::new(format!(
                "a rope has from 1 to {MAX_LINKS} links, not {links}"
            )));
        }
        if !(radius.is_finite() && radius > 0.0 && radius <= 1.0) {
            return Err(NativeError::new(format!(
                "a rope's radius is above 0 and at most a metre, not {radius}"
            )));
        }
        if !color.to_array().iter().all(|c| c.is_finite() && *c >= 0.0) {
            return Err(NativeError::new(
                "a rope's color is finite and not negative",
            ));
        }
        // Where its ends are, spawned this hook or before.
        let writer = self.writer()?;
        let place = |id| self.part_of::<Transform>(writer, id).map(|t| t.at);
        let (Some(from), Some(to)) = (place(a), place(b)) else {
            self.skip();
            return Ok(Vec::new());
        };
        let span = to - from;
        let length = span.length();
        if length.is_nan() || length <= 1e-3 {
            return Err(NativeError::new("a rope's ends are apart"));
        }
        let along = span / length;
        let link = length / links as f32;
        // Each link a capsule along the rope: up turned onto it.
        let up = Vec3::new(0.0, 1.0, 0.0);
        let (axis, degrees) = match up.cross(along) {
            c if c.length() > 1e-6 => (c, libm::acosf(up.dot(along).clamp(-1.0, 1.0)).to_degrees()),
            _ if along.y < 0.0 => (Vec3::new(1.0, 0.0, 0.0), 180.0),
            _ => (up, 0.0),
        };
        let mut ids = Vec::with_capacity(links as usize);
        for k in 0..links {
            let centre = from + along * (link * (k as f32 + 0.5));
            // Drawn as the tube through its chain, not as its capsule.
            let body = Bundle::shaped(BodyKind::Dynamic, Shape::capsule(radius, link))
                .turn(axis, degrees)
                .model(Model::Hidden)
                .at(centre);
            ids.push(self.spawn(body)?);
        }
        // Joined at their shared ends, the ends to `a` and `b`.
        let ends = core::iter::once(a).chain(ids.iter().copied());
        for (k, (x, y)) in ends.zip(ids.iter().copied().chain([b])).enumerate() {
            let at = from + along * (link * k as f32);
            self.spawn(Bundle::joint(JointKind::Ball, x, y).at(at))?;
        }
        let Some(c) = self.store().component::<Tube>() else {
            return Err(NativeError::new("the world holds no tubes"));
        };
        for (k, &id) in ids.iter().enumerate() {
            let tube = Tube {
                next: ids.get(k + 1).copied().unwrap_or(NOBODY),
                radius,
                color,
            };
            self.set_part(writer, id, c, tube)?;
        }
        Ok(ids)
    }
}
