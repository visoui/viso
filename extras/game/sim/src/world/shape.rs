//! A body's shape, `viso::game::physics::Shape`: a box, a ball, a capsule,
//! or a hull, mesh, height field or distance field of a registered asset's
//! geometry, by its
//! kind and bounding half extents. A rigid engine collides the shape itself;
//! `arcade` its bounding box.

use viso_behavior::Value;
use viso_behavior::native::{
    ModelRef, NativeData, NativeFunction, NativeType, NativeValue, Param, SchemaTy, Vec3,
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
    /// The convex hull of an asset's points.
    Hull,
    /// An asset's triangles: for a static or kinematic body; a moving one
    /// collides their hull.
    Mesh,
    /// An asset's height field: for a static body; another collides the
    /// box that bounds it.
    HeightField,
    /// An asset's distance field: its surface for a static or kinematic
    /// body, the surface's hull for a moving one; balls and soft bodies
    /// the field itself.
    Field,
}

impl ShapeKind {
    /// The kind of index `index`, as `Collider.shape` holds it.
    pub fn from_index(index: i64) -> Option<ShapeKind> {
        [
            ShapeKind::Cuboid,
            ShapeKind::Ball,
            ShapeKind::Capsule,
            ShapeKind::Hull,
            ShapeKind::Mesh,
            ShapeKind::HeightField,
            ShapeKind::Field,
        ]
        .get(usize::try_from(index).ok()?)
        .copied()
    }
}

/// A body's shape: its kind, bounding half extents, and the asset of its
/// geometry (0 for none).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Shape {
    pub kind: ShapeKind,
    pub half: [f32; 3],
    pub asset: u64,
}

impl Shape {
    /// The full path of its native value type.
    pub const PATH: &'static str = "viso::game::physics::Shape";

    /// A box of full `size`.
    pub fn cuboid(size: Vec3) -> Shape {
        Shape {
            kind: ShapeKind::Cuboid,
            half: size.to_array().map(|v| v.abs() * 0.5),
            asset: 0,
        }
    }

    /// A ball of `radius`.
    pub fn ball(radius: f32) -> Shape {
        let r = radius.abs();
        Shape {
            kind: ShapeKind::Ball,
            half: [r; 3],
            asset: 0,
        }
    }

    /// An upright capsule of `radius` and full `height`, caps included, at
    /// least its width.
    pub fn capsule(radius: f32, height: f32) -> Shape {
        let r = radius.abs();
        Shape {
            kind: ShapeKind::Capsule,
            half: [r, (height.abs() * 0.5).max(r), r],
            asset: 0,
        }
    }

    /// A shape of `kind` (a hull, mesh or height field) of `asset`'s
    /// registered geometry; its bounds are the geometry's when it spawns,
    /// a unit box's until the geometry is registered.
    pub fn of_asset(kind: ShapeKind, asset: ModelRef) -> Shape {
        Shape {
            kind,
            half: [0.5; 3],
            asset: asset.0,
        }
    }
}

impl Collider {
    /// Its shape.
    pub fn shape_of(&self) -> Shape {
        Shape {
            kind: ShapeKind::from_index(i64::from(self.shape)).unwrap_or_default(),
            half: self.half.to_array(),
            asset: self.asset,
        }
    }

    /// Its volume, in cubic metres: a hull's, mesh's or field's that of its
    /// bounding box.
    pub fn volume(&self) -> f32 {
        let [x, y, z] = self.half.to_array();
        match self.shape_of().kind {
            ShapeKind::Cuboid
            | ShapeKind::Hull
            | ShapeKind::Mesh
            | ShapeKind::HeightField
            | ShapeKind::Field => 8.0 * x * y * z,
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
        let [kind, half, asset] = value.fields()? else {
            return None;
        };
        Some(Shape {
            kind: ShapeKind::from_index(kind.as_int()?)?,
            half: Vec3::from_value(half)?.to_array(),
            asset: asset.as_int()?.cast_unsigned(),
        })
    }

    fn into_value(self) -> Value {
        Value::record([
            Value::Int(self.kind as i64),
            Vec3::from_array(self.half).into_value(),
            Value::Int(self.asset.cast_signed()),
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
        Param {
            name: "asset",
            ty: i64::TY,
        },
    ];
    const TYPE: NativeType = NativeType::record("Shape", Shape::FIELDS, &SHAPE_METHODS);
}

pub(crate) static SHAPE_METHODS: [NativeFunction; 7] = [
    viso_behavior::native!(fn "hull" |_cx, model: ModelRef| -> Shape {
        Ok(Shape::of_asset(ShapeKind::Hull, model))
    })
    .constant(),
    viso_behavior::native!(fn "mesh" |_cx, model: ModelRef| -> Shape {
        Ok(Shape::of_asset(ShapeKind::Mesh, model))
    })
    .constant(),
    viso_behavior::native!(fn "height_field" |_cx, model: ModelRef| -> Shape {
        Ok(Shape::of_asset(ShapeKind::HeightField, model))
    })
    .constant(),
    viso_behavior::native!(fn "field" |_cx, model: ModelRef| -> Shape {
        Ok(Shape::of_asset(ShapeKind::Field, model))
    })
    .constant(),
    viso_behavior::native!(fn "cuboid" |_cx, size: Vec3| -> Shape { Ok(Shape::cuboid(size)) })
        .constant(),
    viso_behavior::native!(fn "ball" |_cx, radius: f32| -> Shape { Ok(Shape::ball(radius)) })
        .constant(),
    viso_behavior::native!(fn "capsule" |_cx, radius: f32, height: f32| -> Shape {
        Ok(Shape::capsule(radius, height))
    })
    .constant(),
];
