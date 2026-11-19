//! Collision geometry a host registers by asset: a hull's points, a mesh's
//! triangles, a height field's grid, a distance field. A collider of shape
//! `hull`, `mesh`, `height_field` or `field` names one by its asset id; the physics engine reads it at
//! its sync. Like a static cell's data it is the host's, not the world's: a
//! snapshot holds the ids, and the game it restores into registers the
//! same geometry.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;

use viso_behavior::native::ModelRef;

use super::GameWorld;
use crate::field::DistanceField;

/// A collider's geometry, in the body's local space.
#[derive(Debug, Clone, PartialEq)]
pub enum CollisionShape {
    /// The convex hull of the points.
    Hull { points: Vec<[f32; 3]> },
    /// Triangles over vertices, wound counter-clockwise seen from outside.
    Mesh {
        vertices: Vec<[f32; 3]>,
        triangles: Vec<[u32; 3]>,
    },
    /// Heights over a grid of `columns` along x and `rows` along z, row by
    /// row from the body's place, `cell` metres apart along x and z.
    HeightField {
        columns: u32,
        rows: u32,
        heights: Vec<f32>,
        cell: [f32; 2],
    },
    /// Signed distances on a grid, negative inside, in the body's space.
    Field(Arc<DistanceField>),
}

impl CollisionShape {
    /// The half extents of the box about the body's place that holds it.
    pub fn half(&self) -> [f32; 3] {
        let mut half = [0.0f32; 3];
        let mut grow = |p: [f32; 3]| {
            for k in 0..3 {
                half[k] = half[k].max(p[k].abs());
            }
        };
        match self {
            CollisionShape::Hull { points } => points.iter().copied().for_each(&mut grow),
            CollisionShape::Mesh { vertices, .. } => vertices.iter().copied().for_each(&mut grow),
            CollisionShape::HeightField {
                columns,
                rows,
                heights,
                cell,
            } => {
                let top = heights.iter().fold(0.0f32, |m, h| m.max(h.abs()));
                grow([
                    cell[0] * columns.saturating_sub(1) as f32,
                    top,
                    cell[1] * rows.saturating_sub(1) as f32,
                ]);
            }
            CollisionShape::Field(field) => {
                let (lo, hi) = field.bounds();
                grow(lo);
                grow(hi);
            }
        }
        half
    }

    /// Whether it is whole: a hull of 4 points at least, a mesh whose
    /// triangles name its vertices, a field of 2 × 2 heights at least, as
    /// many as its grid; a distance field always is.
    pub fn is_valid(&self) -> bool {
        match self {
            CollisionShape::Hull { points } => points.len() >= 4,
            CollisionShape::Mesh {
                vertices,
                triangles,
            } => {
                !triangles.is_empty()
                    && triangles
                        .iter()
                        .flatten()
                        .all(|&i| (i as usize) < vertices.len())
            }
            CollisionShape::HeightField {
                columns,
                rows,
                heights,
                cell,
            } => {
                *columns >= 2
                    && *rows >= 2
                    && heights.len() == (*columns as usize) * (*rows as usize)
                    && cell.iter().all(|c| *c > 0.0)
            }
            CollisionShape::Field(_) => true,
        }
    }
}

/// The geometry registered, by asset id, and a count of its changes.
#[derive(Debug, Default)]
pub(crate) struct GeometryLibrary {
    pub(crate) shapes: BTreeMap<u64, Arc<CollisionShape>>,
    pub(crate) epoch: u64,
}

impl GameWorld {
    /// Registers `shape` as the collision geometry of `asset`, replacing
    /// what it held: the colliders naming it are made again at the next
    /// step. A shape that is not whole is refused.
    pub fn register_geometry(&self, asset: ModelRef, shape: CollisionShape) -> bool {
        if !shape.is_valid() {
            return false;
        }
        let mut library = self.geometry.borrow_mut();
        library.shapes.insert(asset.0, Arc::new(shape));
        library.epoch += 1;
        true
    }

    /// The collision geometry of `asset`, if it is registered.
    pub fn geometry(&self, asset: ModelRef) -> Option<Arc<CollisionShape>> {
        self.geometry.borrow().shapes.get(&asset.0).cloned()
    }
}
