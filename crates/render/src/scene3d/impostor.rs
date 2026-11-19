//! Impostors baked from a mesh: its pictures from a grid of directions over
//! the upper half of the sphere about it, rasterized here at twice their
//! size and averaged down, each tile its albedo and coverage and its normal
//! in the tile's view (right, up, toward the eye; its depth there in the
//! alpha), the empty texels about a picture's edge filled from it so its
//! colour does not darken where it is sampled between them. Drawn as a quad
//! facing the eye ([`viso_gpu::scene::MATERIAL_IMPOSTOR`]), lit as any
//! surface with its normal map.

use viso_gpu::scene::{SceneVertex, VertexExtra, impostor_basis, impostor_direction};
use viso_gpu::srgb;
use viso_math::{LinearStraight, Vec3};

use super::model::{ImageKind, ModelImage};

/// How a baked mesh looks: its base color, times its color map over its
/// first texture coordinates (sRGB, straight alpha) where it has one; its
/// alpha cut at `cutoff` where above zero; and whether its triangles show
/// both faces.
#[derive(Debug, Clone, Copy)]
pub struct ImpostorLook<'a> {
    pub base_color: LinearStraight,
    pub color: Option<&'a ModelImage>,
    pub cutoff: f32,
    pub double_sided: bool,
}

impl Default for ImpostorLook<'_> {
    fn default() -> Self {
        ImpostorLook {
            base_color: LinearStraight::new(1.0, 1.0, 1.0, 1.0),
            color: None,
            cutoff: 0.0,
            double_sided: false,
        }
    }
}

/// A mesh's impostor: `views × views` pictures of it, each `tile` texels
/// square, in an albedo atlas (sRGB, coverage its alpha) and a normal atlas
/// (each picture's normals in its own view, its depth across the sphere
/// in the alpha), and the sphere it fills: [`Renderer::create_scene_impostor`]
/// draws it.
///
/// [`Renderer::create_scene_impostor`]: crate::Renderer::create_scene_impostor
#[derive(Debug, Clone, PartialEq)]
pub struct Impostor {
    pub albedo: ModelImage,
    pub normal: ModelImage,
    pub centre: Vec3,
    pub radius: f32,
    pub views: u32,
    pub tile: u32,
}

/// The most views along a side, and texels along a tile.
const MAX_VIEWS: u32 = 32;
const MAX_TILE: u32 = 512;

/// The impostor of the mesh of `vertices` and counter-clockwise triangle
/// `indices`, looking as `look`: `views` (at least 2) pictures along each
/// side of its grid, each `tile` texels square (a power of two, so the
/// atlas's levels never mix two pictures). `None` for a mesh of no
/// triangles.
pub fn bake_impostor(
    vertices: &[SceneVertex],
    indices: &[u32],
    look: &ImpostorLook<'_>,
    views: u32,
    tile: u32,
) -> Option<Impostor> {
    let views = views.clamp(2, MAX_VIEWS);
    let tile = tile.clamp(4, MAX_TILE).next_power_of_two();
    let tris: Vec<[usize; 3]> = indices
        .as_chunks::<3>()
        .0
        .iter()
        .map(|t| t.map(|i| i as usize))
        .filter(|t| t.iter().all(|&i| i < vertices.len()))
        .collect();
    if tris.is_empty() {
        return None;
    }
    // The sphere: about the box's middle, out to the farthest point.
    let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
    for t in &tris {
        for &i in t {
            let p = vertices[i].position;
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
    }
    let c: [f32; 3] = core::array::from_fn(|k| (lo[k] + hi[k]) * 0.5);
    let radius = tris
        .iter()
        .flatten()
        .map(|&i| {
            let p = vertices[i].position;
            ((p[0] - c[0]).powi(2) + (p[1] - c[1]).powi(2) + (p[2] - c[2]).powi(2)).sqrt()
        })
        .fold(0.0f32, f32::max)
        .max(1e-6)
        * 1.001;
    let size = views * tile;
    let mut albedo = vec![0u8; (size * size * 4) as usize];
    let mut normal = vec![0u8; (size * size * 4) as usize];
    let sample = Sampler::of(look.color);
    let mut picture = Picture::new(tile * 2);
    for j in 0..views {
        for i in 0..views {
            let last = (views - 1) as f32;
            let d = impostor_direction([i as f32 / last, j as f32 / last]);
            picture.draw(vertices, &tris, look, &sample, c, radius, d);
            picture.write(
                &mut albedo,
                &mut normal,
                size,
                [i * tile, j * tile],
                look.cutoff,
            );
        }
    }
    let image = |rgba: Vec<u8>, kind| ModelImage {
        width: size,
        height: size,
        mips: viso_image::mips::chain(&rgba, size, size, kind),
        rgba,
        kind,
        encoded: None,
    };
    Some(Impostor {
        albedo: image(albedo, ImageKind::Color),
        normal: image(normal, ImageKind::Normal),
        centre: Vec3::new(c[0], c[1], c[2]),
        radius,
        views,
        tile,
    })
}

impl Impostor {
    /// How far its pictures stray from its mesh, in the mesh's units: the
    /// most a view between three of its grid's strays from the nearest
    /// (half the grid's spacing across the sphere), or a texel, whichever
    /// is more. A mesh it is the impostor of is drawn by it where this is
    /// within the frame's pixels.
    pub fn error(&self) -> f32 {
        let spacing = core::f32::consts::PI / (self.views.max(2) - 1) as f32;
        self.radius * (0.5 * spacing).max(2.0 / self.tile.max(1) as f32)
    }

    /// Its quad: four corners at its sphere's box's, `x` and `y` saying
    /// which, and two counter-clockwise triangles.
    pub(crate) fn quad(&self) -> ([SceneVertex; 4], [VertexExtra; 4], [u32; 6]) {
        let (c, r) = (self.centre.to_array(), self.radius);
        let corner = |x: f32, y: f32, z: f32| SceneVertex {
            position: [c[0] + x * r, c[1] + y * r, c[2] + z * r],
            normal: [0.0, 0.0, 1.0],
            uv: [x * 0.5 + 0.5, 0.5 - y * 0.5],
            tangent: [1.0, 0.0, 0.0, 1.0],
        };
        let vertices = [
            corner(-1.0, -1.0, -1.0),
            corner(1.0, -1.0, 1.0),
            corner(1.0, 1.0, -1.0),
            corner(-1.0, 1.0, 1.0),
        ];
        let extra = VertexExtra::new([0.0; 2], [1.0; 4]);
        (vertices, [extra; 4], [0, 1, 2, 0, 2, 3])
    }
}

/// A color map read on the CPU: bilinear, repeating, in linear light.
struct Sampler<'a> {
    image: Option<&'a ModelImage>,
}

impl<'a> Sampler<'a> {
    fn of(image: Option<&'a ModelImage>) -> Sampler<'a> {
        Sampler {
            image: image.filter(|i| {
                i.width > 0 && i.height > 0 && i.rgba.len() >= (i.width * i.height * 4) as usize
            }),
        }
    }

    /// Linear RGB and alpha at `uv`; white without a map.
    fn at(&self, uv: [f32; 2]) -> [f32; 4] {
        let Some(img) = self.image else {
            return [1.0; 4];
        };
        let (w, h) = (img.width as i64, img.height as i64);
        let x = uv[0] * w as f32 - 0.5;
        let y = uv[1] * h as f32 - 0.5;
        let (x0, y0) = (x.floor(), y.floor());
        let (fx, fy) = (x - x0, y - y0);
        let texel = |xi: i64, yi: i64| {
            let at = ((yi.rem_euclid(h) * w + xi.rem_euclid(w)) * 4) as usize;
            let p = &img.rgba[at..at + 4];
            [
                srgb::decode(p[0]),
                srgb::decode(p[1]),
                srgb::decode(p[2]),
                f32::from(p[3]) / 255.0,
            ]
        };
        let (x0, y0) = (x0 as i64, y0 as i64);
        let (a, b, c, d) = (
            texel(x0, y0),
            texel(x0 + 1, y0),
            texel(x0, y0 + 1),
            texel(x0 + 1, y0 + 1),
        );
        core::array::from_fn(|k| {
            let top = a[k] + (b[k] - a[k]) * fx;
            let bottom = c[k] + (d[k] - c[k]) * fx;
            top + (bottom - top) * fy
        })
    }
}

/// One picture at twice a tile's size: each texel's albedo and coverage,
/// normal in the view and depth toward the eye.
struct Picture {
    size: u32,
    color: Vec<[f32; 4]>,
    normal: Vec<[f32; 3]>,
    depth: Vec<f32>,
}

impl Picture {
    fn new(size: u32) -> Picture {
        let n = (size * size) as usize;
        Picture {
            size,
            color: vec![[0.0; 4]; n],
            normal: vec![[0.0; 3]; n],
            depth: vec![f32::MIN; n],
        }
    }

    /// The mesh seen along `-d` across the sphere `c`, `radius`.
    #[allow(clippy::too_many_arguments)]
    fn draw(
        &mut self,
        vertices: &[SceneVertex],
        tris: &[[usize; 3]],
        look: &ImpostorLook<'_>,
        sample: &Sampler<'_>,
        c: [f32; 3],
        radius: f32,
        d: [f32; 3],
    ) {
        self.color.fill([0.0; 4]);
        self.normal.fill([0.0; 3]);
        self.depth.fill(f32::MIN);
        let (r, u) = impostor_basis(d);
        let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let s = self.size as f32;
        // Each vertex in the picture: texels across and down, depth toward
        // the eye, in units of the radius.
        let place = |p: [f32; 3]| {
            let q = [p[0] - c[0], p[1] - c[1], p[2] - c[2]];
            [
                (0.5 + 0.5 * dot(q, r) / radius) * s,
                (0.5 - 0.5 * dot(q, u) / radius) * s,
                dot(q, d) / radius,
            ]
        };
        let base = look.base_color;
        for t in tris {
            let v = t.map(|i| &vertices[i]);
            let p = v.map(|v| place(v.position));
            // Twice its area, positive counter-clockwise as seen (down is
            // `+y` across the picture).
            let area = (p[1][0] - p[0][0]) * (p[0][1] - p[2][1])
                - (p[0][1] - p[1][1]) * (p[2][0] - p[0][0]);
            if area.abs() < 1e-12 || (!look.double_sided && area < 0.0) {
                continue;
            }
            let x0 = p
                .iter()
                .map(|q| q[0])
                .fold(f32::MAX, f32::min)
                .floor()
                .max(0.0) as u32;
            let x1 = (p.iter().map(|q| q[0]).fold(f32::MIN, f32::max).ceil() as u32).min(self.size);
            let y0 = p
                .iter()
                .map(|q| q[1])
                .fold(f32::MAX, f32::min)
                .floor()
                .max(0.0) as u32;
            let y1 = (p.iter().map(|q| q[1]).fold(f32::MIN, f32::max).ceil() as u32).min(self.size);
            for y in y0..y1 {
                for x in x0..x1 {
                    let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                    let edge = |a: [f32; 3], b: [f32; 3]| {
                        (b[0] - a[0]) * (a[1] - py) - (a[1] - b[1]) * (px - a[0])
                    };
                    let w =
                        [edge(p[1], p[2]), edge(p[2], p[0]), edge(p[0], p[1])].map(|e| e / area);
                    if w.iter().any(|&k| k < 0.0) {
                        continue;
                    }
                    let z = w[0] * p[0][2] + w[1] * p[1][2] + w[2] * p[2][2];
                    let at = (y * self.size + x) as usize;
                    if z <= self.depth[at] {
                        continue;
                    }
                    let mix2 = |f: fn(&SceneVertex) -> [f32; 2]| {
                        let (a, b, cc) = (f(v[0]), f(v[1]), f(v[2]));
                        [
                            w[0] * a[0] + w[1] * b[0] + w[2] * cc[0],
                            w[0] * a[1] + w[1] * b[1] + w[2] * cc[1],
                        ]
                    };
                    let texel = sample.at(mix2(|v| v.uv));
                    let alpha = base.a * texel[3];
                    if look.cutoff > 0.0 && alpha < look.cutoff {
                        continue;
                    }
                    let mut n: [f32; 3] = core::array::from_fn(|k| {
                        w[0] * v[0].normal[k] + w[1] * v[1].normal[k] + w[2] * v[2].normal[k]
                    });
                    let len = dot(n, n).sqrt().max(1e-12);
                    n = n.map(|k| k / len);
                    // A face seen from behind shows its back's normal.
                    if dot(n, d) < 0.0 && area < 0.0 {
                        n = n.map(|k| -k);
                    }
                    self.depth[at] = z;
                    self.color[at] = [
                        base.r * texel[0],
                        base.g * texel[1],
                        base.b * texel[2],
                        if look.cutoff > 0.0 { 1.0 } else { alpha },
                    ];
                    self.normal[at] = [dot(n, r), dot(n, u), dot(n, d)];
                }
            }
        }
    }

    /// The picture averaged down into the atlases' tile at `at`, its empty
    /// texels filled from the nearest drawn ones.
    fn write(&self, albedo: &mut [u8], normal: &mut [u8], atlas: u32, at: [u32; 2], cutoff: f32) {
        let tile = self.size / 2;
        let mut color = vec![[0.0f32; 4]; (tile * tile) as usize];
        let mut norm = vec![[0.0f32; 4]; (tile * tile) as usize];
        for y in 0..tile {
            for x in 0..tile {
                let (mut c, mut n, mut cover) = ([0.0f32; 3], [0.0f32; 3], 0.0f32);
                let mut depth = f32::MIN;
                let mut seen = 0.0f32;
                for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                    let i = ((y * 2 + dy) * self.size + x * 2 + dx) as usize;
                    let p = self.color[i];
                    if self.depth[i] > f32::MIN {
                        seen += 1.0;
                        for k in 0..3 {
                            c[k] += p[k] * p[3];
                            n[k] += self.normal[i][k];
                        }
                        cover += p[3];
                        depth = depth.max(self.depth[i]);
                    }
                }
                let k = (y * tile + x) as usize;
                if seen > 0.0 && cover > 0.0 {
                    color[k] = [c[0] / cover, c[1] / cover, c[2] / cover, cover / 4.0];
                    let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt().max(1e-12);
                    norm[k] = [n[0] / len, n[1] / len, n[2] / len, depth];
                }
            }
        }
        // A masked mesh's coverage whole where it is mostly drawn and none
        // elsewhere, so its cut stays where the mask put it.
        if cutoff > 0.0 {
            for c in &mut color {
                c[3] = if c[3] >= 0.5 { 1.0 } else { 0.0 };
            }
        }
        fill_empty(&mut color, &mut norm, tile);
        for y in 0..tile {
            for x in 0..tile {
                let k = (y * tile + x) as usize;
                let o = (((at[1] + y) * atlas + at[0] + x) * 4) as usize;
                let c = color[k];
                albedo[o] = srgb::encode(c[0]);
                albedo[o + 1] = srgb::encode(c[1]);
                albedo[o + 2] = srgb::encode(c[2]);
                albedo[o + 3] = (c[3].clamp(0.0, 1.0) * 255.0).round() as u8;
                let n = norm[k];
                let unit = |v: f32| ((v * 0.5 + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8;
                normal[o] = unit(n[0]);
                normal[o + 1] = unit(n[1]);
                normal[o + 2] = unit(n[2]);
                normal[o + 3] = unit(n[3]);
            }
        }
    }
}

/// Each empty texel (no coverage) given the color and normal of a drawn
/// neighbour, ring by ring out from the drawn ones, its coverage left none.
fn fill_empty(color: &mut [[f32; 4]], normal: &mut [[f32; 4]], tile: u32) {
    let n = tile as i32;
    let mut filled: Vec<bool> = color.iter().map(|c| c[3] > 0.0).collect();
    if !filled.iter().any(|&f| f) {
        for v in normal.iter_mut() {
            *v = [0.0, 0.0, 1.0, -1.0];
        }
        return;
    }
    let mut next = Vec::new();
    for _ in 0..tile {
        next.clear();
        for y in 0..n {
            for x in 0..n {
                let k = (y * n + x) as usize;
                if filled[k] {
                    continue;
                }
                let (mut c, mut v, mut count) = ([0.0f32; 3], [0.0f32; 4], 0.0f32);
                for (dx, dy) in [(-1, 0), (1, 0), (0, -1), (0, 1)] {
                    let (xx, yy) = (x + dx, y + dy);
                    if xx < 0 || yy < 0 || xx >= n || yy >= n {
                        continue;
                    }
                    let j = (yy * n + xx) as usize;
                    if filled[j] {
                        for i in 0..3 {
                            c[i] += color[j][i];
                        }
                        for i in 0..4 {
                            v[i] += normal[j][i];
                        }
                        count += 1.0;
                    }
                }
                if count > 0.0 {
                    next.push((k, c.map(|x| x / count), v.map(|x| x / count)));
                }
            }
        }
        if next.is_empty() {
            break;
        }
        for &(k, c, v) in &next {
            color[k] = [c[0], c[1], c[2], 0.0];
            let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-12);
            normal[k] = [v[0] / len, v[1] / len, v[2] / len, v[3]];
            filled[k] = true;
        }
    }
}

#[cfg(test)]
mod tests;
