//! Grass: blades grown on the GPU over a raster of where it grows, drawn
//! in tiles about the camera, a quadtree of them coarser with distance,
//! each tile one instance of a template of blades.

use std::sync::Arc;

use viso_gpu::scene::{
    GRASS_BLADE_VERTICES, GRASS_BLADES, GRASS_TRAMPLERS, GrassUniforms, SceneInstance, SceneVertex,
    grass_tile,
};

/// The coarsest level a grass's tiles reach: a blade cell's level fits the
/// vertex stage's search over eight bits.
const MAX_LEVEL: u32 = 7;

/// Where grass grows: a raster over the ground, `columns` by `rows` samples
/// `cell` world units apart from `origin` (world `x` and `z`), each the
/// ground's height, how much grass grows and how much of it flowers.
/// Between samples each is interpolated; outside it nothing grows.
#[derive(Debug, Clone, PartialEq)]
pub struct GrassField {
    pub origin: [f32; 2],
    pub cell: f32,
    pub columns: u32,
    pub rows: u32,
    /// The ground's height at each sample, row by row along `x`; empty for
    /// level ground at `0.0`.
    pub ground: Vec<f32>,
    /// How much grass grows at each sample, `0` none to `255` all; empty
    /// for all of it everywhere.
    pub cover: Vec<u8>,
    /// How much of it flowers, `0` none to `255` all; empty for none.
    pub flowers: Vec<u8>,
}

impl GrassField {
    /// Grass over all of level ground at height `ground`, `size` world
    /// units along `x` and `z` from `origin`, none of it flowering.
    pub fn meadow(origin: [f32; 2], size: [f32; 2], ground: f32) -> GrassField {
        GrassField {
            origin,
            cell: size[0].max(size[1]).max(1e-3),
            columns: 2,
            rows: 2,
            ground: vec![ground; 4],
            cover: Vec::new(),
            flowers: Vec::new(),
        }
    }

    /// The raster at world `x`, `z`: the ground's height, how much grows
    /// and how much flowers, each `0.0` to `1.0`.
    pub fn at(&self, x: f32, z: f32) -> (f32, f32, f32) {
        let (cols, rows) = (self.columns.max(1) as usize, self.rows.max(1) as usize);
        let fx = (x - self.origin[0]) / self.cell;
        let fz = (z - self.origin[1]) / self.cell;
        let inside = fx >= 0.0 && fz >= 0.0 && fx <= (cols - 1) as f32 && fz <= (rows - 1) as f32;
        let fx = fx.clamp(0.0, (cols - 1) as f32);
        let fz = fz.clamp(0.0, (rows - 1) as f32);
        let (ix, iz) = (
            (fx.floor() as usize).min(cols.saturating_sub(2)),
            (fz.floor() as usize).min(rows.saturating_sub(2)),
        );
        let (ax, az) = (fx - ix as f32, fz - iz as f32);
        let corner =
            |dx: usize, dz: usize| (iz + dz).min(rows - 1) * cols + (ix + dx).min(cols - 1);
        let lerp = |f: &dyn Fn(usize) -> f32| {
            let top = f(corner(0, 0)) + (f(corner(1, 0)) - f(corner(0, 0))) * ax;
            let bottom = f(corner(0, 1)) + (f(corner(1, 1)) - f(corner(0, 1))) * ax;
            top + (bottom - top) * az
        };
        let ground = if self.ground.is_empty() {
            0.0
        } else {
            lerp(&|i| self.ground.get(i).copied().unwrap_or(0.0))
        };
        let cover = if !inside {
            0.0
        } else if self.cover.is_empty() {
            1.0
        } else {
            lerp(&|i| f32::from(self.cover.get(i).copied().unwrap_or(0)) / 255.0)
        };
        let flowers = if self.flowers.is_empty() {
            0.0
        } else {
            lerp(&|i| f32::from(self.flowers.get(i).copied().unwrap_or(0)) / 255.0)
        };
        (ground, cover, flowers)
    }

    /// The world `x` and `z` it spans, least then most.
    fn span(&self) -> ([f32; 2], [f32; 2]) {
        let far = [
            self.origin[0] + self.columns.saturating_sub(1) as f32 * self.cell,
            self.origin[1] + self.rows.saturating_sub(1) as f32 * self.cell,
        ];
        (self.origin, far)
    }
}

/// A grass: where it grows, its blades' shape and colors, and what
/// tramples it. The frame's [`Wind`](super::Wind) sways it.
#[derive(Debug, Clone, PartialEq)]
pub struct Grass {
    pub field: Arc<GrassField>,
    /// The tallest blade's height, in world units.
    pub height: f32,
    /// A blade's width at its root, in world units.
    pub width: f32,
    /// Its blades per square world unit near the camera.
    pub density: f32,
    /// How far from the camera every blade stands; past it they thin with
    /// the square of the distance, wider, about as many to a pixel.
    pub near: f32,
    /// How far from the camera it grows.
    pub reach: f32,
    /// The linear color at a blade's root, at its tip, when dry, and of a
    /// flower's head.
    pub root: [f32; 3],
    pub tip: [f32; 3],
    pub dry: [f32; 3],
    pub flower: [f32; 3],
    /// How much of the dry color a blade takes at most, `0.0` to `1.0`.
    pub variation: f32,
    /// How much of the sun comes through a blade lit from behind.
    pub translucency: f32,
    /// What tramples it: spheres, each a centre and radius (`0.0` none),
    /// pushing the blades in them away and down.
    pub trample: [[f32; 4]; GRASS_TRAMPLERS],
}

impl Grass {
    /// A meadow's grass over `field`: knee-high green blades going dry
    /// here and there, white flowers where the field flowers.
    pub fn new(field: Arc<GrassField>) -> Grass {
        Grass {
            field,
            height: 0.35,
            width: 0.012,
            density: 144.0,
            near: 8.0,
            reach: 60.0,
            root: [0.04, 0.09, 0.015],
            tip: [0.2, 0.4, 0.06],
            dry: [0.35, 0.3, 0.1],
            flower: [0.8, 0.78, 0.6],
            variation: 0.4,
            translucency: 0.5,
            trample: [[0.0; 4]; GRASS_TRAMPLERS],
        }
    }

    /// A tile's side at the finest level.
    fn tile_side(&self) -> f32 {
        GRASS_BLADES as f32 / self.density.max(1e-3).sqrt()
    }

    /// The distance every blade stands to, held far enough past the
    /// finest tile that a tile's blades morph into the next level's before
    /// it takes over; and the coarsest level, the last whose blades all
    /// stand closer than the reach.
    fn levels(&self) -> (f32, u32) {
        let near = self.near.max(4.0 * self.tile_side());
        let mut top = 0;
        while top < MAX_LEVEL && near * (1u32 << (top + 1)) as f32 <= self.reach {
            top += 1;
        }
        (near, top)
    }

    /// Its block.
    pub(crate) fn uniforms(&self) -> GrassUniforms {
        let (near, top) = self.levels();
        let rgb = |c: [f32; 3], w: f32| [c[0].max(0.0), c[1].max(0.0), c[2].max(0.0), w];
        GrassUniforms {
            shape: [
                self.height.max(0.0),
                self.width.max(0.0),
                near,
                self.reach.max(1e-3),
            ],
            place: [top as f32, 0.0, 0.0, 0.0],
            root: rgb(self.root, self.variation.clamp(0.0, 1.0)),
            tip: rgb(self.tip, self.translucency.max(0.0)),
            dry: rgb(self.dry, 0.0),
            flower: rgb(self.flower, 0.0),
            trample: self.trample,
        }
    }

    /// The tiles about the camera at `eye` that `sees` (a box's centre and
    /// half size) keeps, into `out`: a quadtree from the coarsest level, a
    /// tile split while it comes closer than its level's blades stand, and
    /// none past the reach, outside the field or where its samples grow
    /// nothing. Those closer than [`near`](Self::near) come first, those
    /// beyond gathered in `rest` and then appended: how many come first is
    /// returned.
    pub(crate) fn tiles(
        &self,
        eye: [f32; 3],
        sees: &dyn Fn([f32; 3], [f32; 3]) -> bool,
        out: &mut Vec<SceneInstance>,
        rest: &mut Vec<SceneInstance>,
    ) -> usize {
        let (near, top) = self.levels();
        let side = self.tile_side() * (1u32 << top) as f32;
        let (lo, hi) = self.field.span();
        let from = [
            (eye[0] - self.reach).max(lo[0]),
            (eye[2] - self.reach).max(lo[1]),
        ];
        let to = [
            (eye[0] + self.reach).min(hi[0]),
            (eye[2] + self.reach).min(hi[1]),
        ];
        if from[0] >= to[0] || from[1] >= to[1] {
            return 0;
        }
        let first = [
            (from[0] / side).floor() as i64,
            (from[1] / side).floor() as i64,
        ];
        let last = [(to[0] / side).ceil() as i64, (to[1] / side).ceil() as i64];
        let start = out.len();
        rest.clear();
        for tz in first[1]..last[1] {
            for tx in first[0]..last[0] {
                let corner = [tx as f32 * side, tz as f32 * side];
                self.tile(eye, near, sees, corner, side, top, [&mut *out, &mut *rest]);
            }
        }
        let nearest = out.len() - start;
        out.append(rest);
        nearest
    }

    #[allow(clippy::too_many_arguments)]
    fn tile(
        &self,
        eye: [f32; 3],
        near: f32,
        sees: &dyn Fn([f32; 3], [f32; 3]) -> bool,
        corner: [f32; 2],
        side: f32,
        level: u32,
        [out, rest]: [&mut Vec<SceneInstance>; 2],
    ) {
        let dx = (corner[0] - eye[0]).max(eye[0] - corner[0] - side).max(0.0);
        let dz = (corner[1] - eye[2]).max(eye[2] - corner[1] - side).max(0.0);
        let closest = dx.hypot(dz);
        if closest >= self.reach {
            return;
        }
        if level > 0 && closest < near * (1u32 << level) as f32 {
            let half = side * 0.5;
            for (ox, oz) in [(0.0, 0.0), (half, 0.0), (0.0, half), (half, half)] {
                let at = [corner[0] + ox, corner[1] + oz];
                self.tile(
                    eye,
                    near,
                    sees,
                    at,
                    half,
                    level - 1,
                    [&mut *out, &mut *rest],
                );
            }
            return;
        }
        let mut ground = [0.0f32; 9];
        let mut cover = [0.0f32; 9];
        let mut flowers = [0.0f32; 9];
        for k in 0..9 {
            let x = corner[0] + (k % 3) as f32 * side * 0.5;
            let z = corner[1] + (k / 3) as f32 * side * 0.5;
            (ground[k], cover[k], flowers[k]) = self.field.at(x, z);
        }
        if cover.iter().all(|&c| c <= 0.0) {
            return;
        }
        let low = ground.iter().copied().fold(f32::MAX, f32::min);
        let high = ground.iter().copied().fold(f32::MIN, f32::max) + self.height * 1.25;
        // The blades lean out of their tile by up to their height.
        let half = [
            side * 0.5 + self.height,
            (high - low) * 0.5,
            side * 0.5 + self.height,
        ];
        let centre = [
            corner[0] + side * 0.5,
            (high + low) * 0.5,
            corner[1] + side * 0.5,
        ];
        if !sees(centre, half) {
            return;
        }
        let tile = grass_tile(corner, side, level, ground, cover, flowers);
        if closest < self.near {
            out.push(tile);
        } else {
            rest.push(tile);
        }
    }
}

/// The template one grass tile's instance draws: [`GRASS_BLADES`] squared
/// blades, each [`GRASS_BLADE_VERTICES`] vertices whose position is its
/// cell in the tile (`x`, `z`) and its index along it (`y`), in strips
/// of five triangles up to its tip.
pub(crate) fn grass_mesh() -> (Vec<SceneVertex>, Vec<u32>) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for j in 0..GRASS_BLADES {
        for i in 0..GRASS_BLADES {
            let first = vertices.len() as u32;
            for k in 0..GRASS_BLADE_VERTICES {
                vertices.push(SceneVertex {
                    position: [i as f32, k as f32, j as f32],
                    normal: [0.0, 1.0, 0.0],
                    ..SceneVertex::default()
                });
            }
            for [a, b, c] in [[0, 1, 2], [2, 1, 3], [2, 3, 4], [4, 3, 5], [4, 5, 6]] {
                indices.extend([first + a, first + b, first + c]);
            }
        }
    }
    (vertices, indices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tiles_cover_the_reach_once_coarser_with_distance() {
        let grass = Grass::new(Arc::new(GrassField::meadow(
            [-100.0, -100.0],
            [200.0, 200.0],
            0.0,
        )));
        let (near, top) = grass.levels();
        assert_eq!(top, 2);
        let eye = [0.3, 1.7, -0.2];
        let mut tiles = Vec::new();
        grass.tiles(eye, &|_, _| true, &mut tiles, &mut Vec::new());
        // No two overlap, and each coarse tile stands as far as its level's
        // blades do.
        let mut area = 0.0;
        for (k, a) in tiles.iter().enumerate() {
            let [x, z, side, level] = a.rows[0];
            area += side * side;
            if level > 0.0 {
                let dx = (x - eye[0]).max(eye[0] - x - side).max(0.0);
                let dz = (z - eye[2]).max(eye[2] - z - side).max(0.0);
                assert!(dx.hypot(dz) >= near * 2f32.powf(level) - 1e-3);
            }
            for b in &tiles[k + 1..] {
                let [bx, bz, bs, _] = b.rows[0];
                let e = 1e-3;
                let apart = x + e >= bx + bs
                    || bx + e >= x + side
                    || z + e >= bz + bs
                    || bz + e >= z + side;
                assert!(apart, "{:?} overlaps {:?}", a.rows[0], b.rows[0]);
            }
        }
        // They hold the disc of the reach, and not much past it.
        let disc = core::f32::consts::PI * grass.reach * grass.reach;
        assert!(
            area > disc && area < disc * 1.3,
            "{area} over a disc of {disc}"
        );
        assert!(tiles.len() < 1500, "{} tiles", tiles.len());
    }

    #[test]
    fn the_field_grows_nothing_outside_it_and_reads_between_its_samples() {
        let field = GrassField {
            origin: [0.0, 0.0],
            cell: 2.0,
            columns: 2,
            rows: 2,
            ground: vec![0.0, 2.0, 0.0, 2.0],
            cover: vec![0, 255, 0, 255],
            flowers: Vec::new(),
        };
        let (g, c, f) = field.at(1.0, 1.0);
        assert!((g - 1.0).abs() < 1e-5 && (c - 0.5).abs() < 1e-5 && f == 0.0);
        assert_eq!(field.at(-0.5, 1.0).1, 0.0);
        let (vertices, indices) = grass_mesh();
        assert_eq!(
            vertices.len() as u32,
            GRASS_BLADES * GRASS_BLADES * GRASS_BLADE_VERTICES
        );
        assert!(vertices.len() < 65536);
        assert_eq!(indices.len() as u32, GRASS_BLADES * GRASS_BLADES * 15);
    }
}
