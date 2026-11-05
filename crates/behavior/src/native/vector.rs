//! `viso::math` vectors and rotations: `Vec2F32`, `Vec3F32`, `Vec4F32` and
//! `QuatF32`, native value types of `F32` components, carried as the
//! `viso-math` [`Vec2`], [`Vec3`], [`Vec4`] and [`Quat`]. As plain values they compare by content, live in any state
//! and snapshot; their arithmetic is IEEE single precision with no fused
//! operations, so it reproduces bit for bit on every target.

use alloc::rc::Rc;

use super::{NativeFunction, NativeValue, SchemaTy};
use crate::value::{Aggregate, Value};

pub use viso_math::{Quat, Vec2, Vec3, Vec4};

/// The full path of the `Vec2F32` native value type.
pub const VEC2_PATH: &str = "viso::math::Vec2F32";

/// The full path of the `Vec3F32` native value type.
pub const VEC3_PATH: &str = "viso::math::Vec3F32";

/// The full path of the `Vec4F32` native value type.
pub const VEC4_PATH: &str = "viso::math::Vec4F32";

/// The full path of the `QuatF32` native value type: a rotation, `x y z`
/// the vector part and `w` the scalar.
pub const QUAT_PATH: &str = "viso::math::QuatF32";

/// The `N` components of a vector value.
fn components<const N: usize>(value: &Value) -> Option<[f32; N]> {
    let Value::Agg(agg) = value else {
        return None;
    };
    let fields: &[Value; N] = agg.fields[..].try_into().ok()?;
    let mut out = [0.0; N];
    for (out, field) in out.iter_mut().zip(fields) {
        *out = field.as_float()? as f32;
    }
    Some(out)
}

fn aggregate(components: &[f32]) -> Value {
    Value::Agg(Rc::new(Aggregate {
        tag: 0,
        fields: components
            .iter()
            .map(|&c| Value::Float(f64::from(c)))
            .collect(),
    }))
}

impl NativeValue for Vec2 {
    const TY: SchemaTy = SchemaTy::Value(VEC2_PATH);

    fn from_value(value: &Value) -> Option<Vec2> {
        components(value).map(|[x, y]| Vec2::new(x, y))
    }

    fn into_value(self) -> Value {
        aggregate(&[self.x, self.y])
    }
}

impl NativeValue for Vec3 {
    const TY: SchemaTy = SchemaTy::Value(VEC3_PATH);

    fn from_value(value: &Value) -> Option<Vec3> {
        components(value).map(|[x, y, z]| Vec3::new(x, y, z))
    }

    fn into_value(self) -> Value {
        aggregate(&[self.x, self.y, self.z])
    }
}

impl NativeValue for Vec4 {
    const TY: SchemaTy = SchemaTy::Value(VEC4_PATH);

    fn from_value(value: &Value) -> Option<Vec4> {
        components(value).map(|[x, y, z, w]| Vec4::new(x, y, z, w))
    }

    fn into_value(self) -> Value {
        aggregate(&[self.x, self.y, self.z, self.w])
    }
}

impl NativeValue for Quat {
    const TY: SchemaTy = SchemaTy::Value(QUAT_PATH);

    fn from_value(value: &Value) -> Option<Quat> {
        components(value).map(|[x, y, z, w]| Quat::new(x, y, z, w))
    }

    fn into_value(self) -> Value {
        aggregate(&[self.x, self.y, self.z, self.w])
    }
}

/// The rotation of `radians` about `axis`, normalized first: the identity
/// for a zero axis. `libm`'s single-precision sine and cosine, the same on
/// every target.
pub fn axis_angle(axis: Vec3, radians: f32) -> Quat {
    let len = libm::sqrtf(axis.x * axis.x + axis.y * axis.y + axis.z * axis.z);
    if len == 0.0 || !len.is_finite() || !radians.is_finite() {
        return Quat::IDENTITY;
    }
    let half = radians * 0.5;
    let (s, c) = (libm::sinf(half) / len, libm::cosf(half));
    Quat::new(axis.x * s, axis.y * s, axis.z * s, c)
}

/// `q` applied to `v`, with no fused operation.
pub fn rotate(q: Quat, v: Vec3) -> Vec3 {
    // t = 2 (q.xyz × v); v + w t + q.xyz × t
    let (x, y, z, w) = (q.x, q.y, q.z, q.w);
    let tx = 2.0 * (y * v.z - z * v.y);
    let ty = 2.0 * (z * v.x - x * v.z);
    let tz = 2.0 * (x * v.y - y * v.x);
    Vec3::new(
        v.x + w * tx + (y * tz - z * ty),
        v.y + w * ty + (z * tx - x * tz),
        v.z + w * tz + (x * ty - y * tx),
    )
}

/// The product `a b`: `b` applied first.
pub fn compose(a: Quat, b: Quat) -> Quat {
    Quat::new(
        a.w * b.x + a.x * b.w + a.y * b.z - a.z * b.y,
        a.w * b.y - a.x * b.z + a.y * b.w + a.z * b.x,
        a.w * b.z + a.x * b.y - a.y * b.x + a.z * b.w,
        a.w * b.w - a.x * b.x - a.y * b.y - a.z * b.z,
    )
}

pub(super) static VEC4_METHODS: [NativeFunction; 9] = [
    crate::native!(fn "new" |_cx, x: f32, y: f32, z: f32, w: f32| -> Vec4 {
        Ok(Vec4::new(x, y, z, w))
    })
    .constant()
    .realtime_safe(),
    crate::native!(fn "x" |_cx, this: Vec4| -> f32 { Ok(this.x) })
        .deterministic()
        .realtime_safe()
        .property(),
    crate::native!(fn "y" |_cx, this: Vec4| -> f32 { Ok(this.y) })
        .deterministic()
        .realtime_safe()
        .property(),
    crate::native!(fn "z" |_cx, this: Vec4| -> f32 { Ok(this.z) })
        .deterministic()
        .realtime_safe()
        .property(),
    crate::native!(fn "w" |_cx, this: Vec4| -> f32 { Ok(this.w) })
        .deterministic()
        .realtime_safe()
        .property(),
    crate::native!(fn "add" |_cx, this: Vec4, other: Vec4| -> Vec4 {
        Ok(Vec4::new(this.x + other.x, this.y + other.y, this.z + other.z, this.w + other.w))
    })
    .deterministic(),
    crate::native!(fn "sub" |_cx, this: Vec4, other: Vec4| -> Vec4 {
        Ok(Vec4::new(this.x - other.x, this.y - other.y, this.z - other.z, this.w - other.w))
    })
    .deterministic(),
    crate::native!(fn "scale" |_cx, this: Vec4, factor: f32| -> Vec4 {
        Ok(Vec4::new(this.x * factor, this.y * factor, this.z * factor, this.w * factor))
    })
    .deterministic(),
    crate::native!(fn "dot" |_cx, this: Vec4, other: Vec4| -> f32 {
        Ok(this.x * other.x + this.y * other.y + this.z * other.z + this.w * other.w)
    })
    .deterministic()
    .realtime_safe(),
];

pub(super) static QUAT_METHODS: [NativeFunction; 9] = [
    crate::native!(fn "identity" |_cx| -> Quat { Ok(Quat::IDENTITY) })
        .constant()
        .realtime_safe(),
    crate::native!(fn "axis_angle" |_cx, axis: Vec3, radians: f32| -> Quat {
        Ok(axis_angle(axis, radians))
    })
    .deterministic()
    .realtime_safe(),
    crate::native!(fn "x" |_cx, this: Quat| -> f32 { Ok(this.x) })
        .deterministic()
        .realtime_safe()
        .property(),
    crate::native!(fn "y" |_cx, this: Quat| -> f32 { Ok(this.y) })
        .deterministic()
        .realtime_safe()
        .property(),
    crate::native!(fn "z" |_cx, this: Quat| -> f32 { Ok(this.z) })
        .deterministic()
        .realtime_safe()
        .property(),
    crate::native!(fn "w" |_cx, this: Quat| -> f32 { Ok(this.w) })
        .deterministic()
        .realtime_safe()
        .property(),
    crate::native!(fn "mul" |_cx, this: Quat, other: Quat| -> Quat {
        Ok(compose(this, other))
    })
    .deterministic()
    .realtime_safe(),
    crate::native!(fn "rotate" |_cx, this: Quat, v: Vec3| -> Vec3 { Ok(rotate(this, v)) })
        .deterministic()
        .realtime_safe(),
    crate::native!(fn "inverse" |_cx, this: Quat| -> Quat {
        Ok(Quat::new(-this.x, -this.y, -this.z, this.w))
    })
    .deterministic()
    .realtime_safe(),
];

pub(super) static VEC2_METHODS: [NativeFunction; 7] = [
    crate::native!(fn "new" |_cx, x: f32, y: f32| -> Vec2 { Ok(Vec2::new(x, y)) })
        .constant()
        .realtime_safe(),
    crate::native!(fn "x" |_cx, this: Vec2| -> f32 { Ok(this.x) })
        .deterministic()
        .realtime_safe()
        .property(),
    crate::native!(fn "y" |_cx, this: Vec2| -> f32 { Ok(this.y) })
        .deterministic()
        .realtime_safe()
        .property(),
    crate::native!(fn "add" |_cx, this: Vec2, other: Vec2| -> Vec2 {
        Ok(Vec2::new(this.x + other.x, this.y + other.y))
    })
    .deterministic(),
    crate::native!(fn "sub" |_cx, this: Vec2, other: Vec2| -> Vec2 {
        Ok(Vec2::new(this.x - other.x, this.y - other.y))
    })
    .deterministic(),
    crate::native!(fn "scale" |_cx, this: Vec2, factor: f32| -> Vec2 {
        Ok(Vec2::new(this.x * factor, this.y * factor))
    })
    .deterministic(),
    crate::native!(fn "length" |_cx, this: Vec2| -> f32 { Ok(this.length()) })
        .deterministic()
        .realtime_safe(),
];

pub(super) static VEC3_METHODS: [NativeFunction; 8] = [
    crate::native!(fn "new" |_cx, x: f32, y: f32, z: f32| -> Vec3 {
        Ok(Vec3::new(x, y, z))
    })
    .constant()
    .realtime_safe(),
    crate::native!(fn "x" |_cx, this: Vec3| -> f32 { Ok(this.x) })
        .deterministic()
        .realtime_safe()
        .property(),
    crate::native!(fn "y" |_cx, this: Vec3| -> f32 { Ok(this.y) })
        .deterministic()
        .realtime_safe()
        .property(),
    crate::native!(fn "z" |_cx, this: Vec3| -> f32 { Ok(this.z) })
        .deterministic()
        .realtime_safe()
        .property(),
    crate::native!(fn "add" |_cx, this: Vec3, other: Vec3| -> Vec3 {
        Ok(Vec3::new(this.x + other.x, this.y + other.y, this.z + other.z))
    })
    .deterministic(),
    crate::native!(fn "sub" |_cx, this: Vec3, other: Vec3| -> Vec3 {
        Ok(Vec3::new(this.x - other.x, this.y - other.y, this.z - other.z))
    })
    .deterministic(),
    crate::native!(fn "scale" |_cx, this: Vec3, factor: f32| -> Vec3 {
        Ok(Vec3::new(this.x * factor, this.y * factor, this.z * factor))
    })
    .deterministic(),
    crate::native!(fn "length" |_cx, this: Vec3| -> f32 { Ok(this.length()) })
        .deterministic()
        .realtime_safe(),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quarter_turn_about_y_takes_x_to_minus_z() {
        let q = axis_angle(Vec3::new(0.0, 2.0, 0.0), core::f32::consts::FRAC_PI_2);
        let v = rotate(q, Vec3::new(1.0, 0.0, 0.0));
        assert!((v.x).abs() < 1e-6 && (v.y).abs() < 1e-6 && (v.z + 1.0).abs() < 1e-6);
        // Composed with its inverse, nothing turns.
        let back = compose(q, Quat::new(-q.x, -q.y, -q.z, q.w));
        assert!((back.w - 1.0).abs() < 1e-6);
        assert_eq!(axis_angle(Vec3::new(0.0, 0.0, 0.0), 1.0), Quat::IDENTITY);
        // The same bits everywhere: `libm`, no fused operation.
        assert_eq!(q.y.to_bits(), 0x3f35_04f3);
        let round = Quat::from_value(&q.into_value()).unwrap();
        assert_eq!(round, q);
    }
}
