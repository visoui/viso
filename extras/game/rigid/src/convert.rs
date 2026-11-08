//! The game's vectors and Box3D's.

use viso_box3d::math_functions as b3;
use viso_game::EntityId;
use viso_math::Quat;

pub(crate) fn v3(v: [f32; 3]) -> b3::Vec3 {
    b3::Vec3 {
        x: v[0],
        y: v[1],
        z: v[2],
    }
}

pub(crate) fn arr(v: b3::Vec3) -> [f32; 3] {
    [v.x, v.y, v.z]
}

pub(crate) fn quat(q: Quat) -> b3::Quat {
    b3::Quat {
        v: v3([q.x, q.y, q.z]),
        s: q.w,
    }
}

pub(crate) fn rot(q: b3::Quat) -> Quat {
    Quat {
        x: q.v.x,
        y: q.v.y,
        z: q.v.z,
        w: q.s,
    }
}

/// The user data a body of the world holds: its entity's bits.
pub(crate) fn data(id: EntityId) -> u64 {
    (u64::from(id.generation()) << 32) | u64::from(id.index())
}

/// The user data of a static cell's body.
pub(crate) const STATIC: u64 = u64::MAX;

/// The entity of a body's user data; `None` for a static cell's.
pub(crate) fn entity(data: u64) -> Option<EntityId> {
    (data != STATIC).then(|| EntityId::new(data as u32, (data >> 32) as u32))
}

/// The bits of `v`, to tell a request from what was last read or written.
pub(crate) fn bits<const N: usize>(v: [f32; N]) -> [u32; N] {
    v.map(f32::to_bits)
}
