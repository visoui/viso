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

/// Box3D's rotation of `q`, made unit when it is further from unit than
/// Box3D takes: Box3D turns and sizes a body's shapes by it as given.
pub(crate) fn quat(q: Quat) -> b3::Quat {
    let q = b3::Quat {
        v: v3([q.x, q.y, q.z]),
        s: q.w,
    };
    if b3::is_normalized_quat(q) {
        q
    } else {
        b3::normalize_quat(q)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rotation_reaches_box3d_unit() {
        let q = |x, w| Quat {
            x,
            y: 0.0,
            z: 0.0,
            w,
        };
        let doubled = quat(q(0.0, 2.0));
        assert_eq!((doubled.v.x, doubled.s), (0.0, 1.0));
        assert!(b3::is_normalized_quat(quat(q(0.6, 0.81))));
        assert!(b3::is_normalized_quat(quat(q(0.0, 0.0))));
        // One already unit goes as it is.
        assert_eq!(rot(quat(q(0.6, 0.8))), q(0.6, 0.8));
    }
}
