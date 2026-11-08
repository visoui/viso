//! A body's shape, `viso::game::physics::Shape`: a box, a ball or a capsule,
//! by its kind and bounding half extents. A rigid engine collides the shape
//! itself; `arcade` its bounding box.

use viso_behavior::Value;
use viso_behavior::native::{
    NativeData, NativeFunction, NativeType, NativeValue, Param, SchemaTy, Vec3,
};

use super::components::Collider;

/// What a shape is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
#[repr(u8)]
pub enum ShapeKind {
    /// A box of the half extents.
    #[default]
    Cuboid,
    /// A ball of radius the first half extent.
    Ball,
    /// A capsule along y, of radius the first half extent and half height,
    /// caps included, the second.
    Capsule,
}

impl ShapeKind {
    /// The kind of index `index`, as `Collider.shape` holds it.
    pub fn from_index(index: i64) -> Option<ShapeKind> {
        [ShapeKind::Cuboid, ShapeKind::Ball, ShapeKind::Capsule]
            .get(usize::try_from(index).ok()?)
            .copied()
    }
}

/// A body's shape: its kind and bounding half extents.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    pub kind: ShapeKind,
    pub half: [f32; 3],
}

impl Shape {
    /// The full path of its native value type.
    pub const PATH: &'static str = "viso::game::physics::Shape";

    /// A box of full `size`.
    pub fn cuboid(size: Vec3) -> Shape {
        Shape {
            kind: ShapeKind::Cuboid,
            half: size.to_array().map(|v| v.abs() * 0.5),
        }
    }

    /// A ball of `radius`.
    pub fn ball(radius: f32) -> Shape {
        let r = radius.abs();
        Shape {
            kind: ShapeKind::Ball,
            half: [r; 3],
        }
    }

    /// An upright capsule of `radius` and full `height`, caps included, at
    /// least its width.
    pub fn capsule(radius: f32, height: f32) -> Shape {
        let r = radius.abs();
        Shape {
            kind: ShapeKind::Capsule,
            half: [r, (height.abs() * 0.5).max(r), r],
        }
    }
}

impl Collider {
    /// Its shape.
    pub fn shape_of(&self) -> Shape {
        Shape {
            kind: ShapeKind::from_index(i64::from(self.shape)).unwrap_or_default(),
            half: self.half.to_array(),
        }
    }

    /// Its volume, in cubic metres.
    pub fn volume(&self) -> f32 {
        let [x, y, z] = self.half.to_array();
        match self.shape_of().kind {
            ShapeKind::Cuboid => 8.0 * x * y * z,
            ShapeKind::Ball => 4.0 / 3.0 * core::f32::consts::PI * x * x * x,
            ShapeKind::Capsule => {
                let segment = 2.0 * (y - x).max(0.0);
                core::f32::consts::PI * x * x * (segment + 4.0 / 3.0 * x)
            }
        }
    }

    /// Its mass: its density times its volume.
    pub fn mass(&self) -> f32 {
        self.density * self.volume()
    }
}

impl NativeValue for Shape {
    const TY: SchemaTy = SchemaTy::Value(Shape::PATH);

    fn from_value(value: &Value) -> Option<Shape> {
        let [kind, half] = value.fields()? else {
            return None;
        };
        Some(Shape {
            kind: ShapeKind::from_index(kind.as_int()?)?,
            half: Vec3::from_value(half)?.to_array(),
        })
    }

    fn into_value(self) -> Value {
        Value::record([
            Value::Int(self.kind as i64),
            Vec3::from_array(self.half).into_value(),
        ])
    }
}

impl NativeData for Shape {
    const PATH: &'static str = Shape::PATH;
    const FIELDS: &'static [Param] = &[
        Param {
            name: "kind",
            ty: i64::TY,
        },
        Param {
            name: "half",
            ty: Vec3::TY,
        },
    ];
    const TYPE: NativeType = NativeType::record("Shape", Shape::FIELDS, &SHAPE_METHODS);
}

pub(crate) static SHAPE_METHODS: [NativeFunction; 3] = [
    viso_behavior::native!(fn "cuboid" |_cx, size: Vec3| -> Shape { Ok(Shape::cuboid(size)) })
        .constant(),
    viso_behavior::native!(fn "ball" |_cx, radius: f32| -> Shape { Ok(Shape::ball(radius)) })
        .constant(),
    viso_behavior::native!(fn "capsule" |_cx, radius: f32, height: f32| -> Shape {
        Ok(Shape::capsule(radius, height))
    })
    .constant(),
];
