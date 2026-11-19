//! A model's stand-in: its still meshes in its rest pose as one coarse mesh
//! of one colour a vertex, for drawing it from afar, where a cell's models
//! merge into one mesh rather than drawing each in its materials.

use viso_math::{Mat4, Vec3};

use super::super::simplify::simplify;
use super::super::{SceneMesh, SceneVertex};
use super::{AlphaMode, ModelAsset, ModelImage};

/// The widest level of a color map a vertex's colour is read from: about
/// what the map averages to over the few pixels a far model covers.
const SAMPLED_WIDTH: u32 = 64;

impl ModelAsset {
    /// It as one mesh in its rest pose, in its own space: every primitive
    /// its scene's nodes draw (a skinned one in its bind pose), each vertex
    /// coloured by its material's base colour times its color map there and
    /// its own colour, simplified while no point strays farther than
    /// `detail` of the model's size from it; a primitive smaller than that
    /// left out, and a blended one more clear than not. `None` for a model
    /// of no triangles.
    pub fn stand_in(&self, detail: f32) -> Option<SceneMesh> {
        let rig = &self.rig;
        let pose = rig.rest_pose();
        // Each drawn primitive, placed.
        let mut placed = Vec::new();
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for &n in &rig.order {
            let node = &rig.nodes[n as usize];
            let Some(mesh) = node.mesh.and_then(|m| self.meshes.get(m as usize)) else {
                continue;
            };
            let at = pose
                .world
                .get(n as usize)
                .copied()
                .unwrap_or(Mat4::IDENTITY);
            for p in &mesh.primitives {
                let material = p.material.and_then(|m| self.materials.get(m as usize));
                if material.is_some_and(|m| m.alpha == AlphaMode::Blend && m.base_color[3] < 0.5) {
                    continue;
                }
                // A skinned mesh is placed by its joints, in its bind pose.
                let world = if node.skin.is_some() && p.skinned() {
                    Mat4::IDENTITY
                } else {
                    at
                };
                let (a, b) = p.bounds;
                for corner in 0..8 {
                    let c = [0, 1, 2].map(|k| if corner >> k & 1 == 0 { a[k] } else { b[k] });
                    let w = world.transform_point(Vec3::from_array(c)).to_array();
                    for k in 0..3 {
                        lo[k] = lo[k].min(w[k]);
                        hi[k] = hi[k].max(w[k]);
                    }
                }
                placed.push((p, material, world));
            }
        }
        let size = (0..3)
            .map(|k| (hi[k] - lo[k]).max(0.0).powi(2))
            .sum::<f32>()
            .sqrt();
        let error = detail.max(0.0) * size;
        let mut vertices: Vec<SceneVertex> = Vec::new();
        let mut colors: Vec<[f32; 4]> = Vec::new();
        let mut indices: Vec<u32> = Vec::new();
        let mut remap: Vec<u32> = Vec::new();
        for (p, material, world) in placed {
            if p.positions.is_empty() || p.indices.len() < 3 {
                continue;
            }
            let (a, b) = p.bounds;
            let extent = (0..3).map(|k| (b[k] - a[k]).powi(2)).sum::<f32>().sqrt();
            let scale = largest_scale(&world);
            if extent * scale < error {
                continue;
            }
            let positions: Vec<[f32; 3]> = p
                .positions
                .iter()
                .map(|&q| world.transform_point(Vec3::from_array(q)).to_array())
                .collect();
            let kept = simplify(&positions, &p.indices, 0, error).indices;
            if kept.is_empty() {
                continue;
            }
            let normal = normal_matrix(&world);
            let base = material.map_or([1.0; 4], |m| m.base_color);
            let map = material
                .and_then(|m| m.base_color_texture)
                .and_then(|t| self.textures.get(t.texture as usize))
                .and_then(|t| self.images.get(t.image? as usize))
                .and_then(sampled_level);
            let uv_set = material
                .and_then(|m| m.base_color_texture)
                .map_or(0, |t| t.uv_set);
            remap.clear();
            remap.resize(p.positions.len(), u32::MAX);
            for &i in &kept {
                let i = i as usize;
                if remap[i] != u32::MAX {
                    continue;
                }
                remap[i] = vertices.len() as u32;
                let n = p.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
                let n = normalized(normal.map(|r| r[0] * n[0] + r[1] * n[1] + r[2] * n[2]));
                vertices.push(SceneVertex {
                    position: positions[i],
                    normal: n,
                    uv: [0.0; 2],
                    tangent: [1.0, 0.0, 0.0, 1.0],
                });
                let uvs = if uv_set == 1 && !p.uvs1.is_empty() {
                    &p.uvs1
                } else {
                    &p.uvs
                };
                let texel = match (&map, uvs.get(i)) {
                    (Some(level), Some(&uv)) => level.at(uv),
                    _ => [1.0; 4],
                };
                let own = p.colors.get(i).copied().unwrap_or([1.0; 4]);
                colors.push(core::array::from_fn(|k| base[k] * texel[k] * own[k]));
            }
            indices.extend(kept.iter().map(|&i| remap[i as usize]));
        }
        (!indices.is_empty()).then(|| SceneMesh::new(vertices, &colors, &indices))
    }
}

/// The most `m`'s linear part stretches any length by, about.
fn largest_scale(m: &Mat4) -> f32 {
    let v = &m.v;
    let col =
        |j: usize| v[j * 4] * v[j * 4] + v[j * 4 + 1] * v[j * 4 + 1] + v[j * 4 + 2] * v[j * 4 + 2];
    col(0).max(col(1)).max(col(2)).sqrt()
}

/// The rows of the matrix turning `m`'s normals: its linear part's inverse,
/// transposed.
fn normal_matrix(m: &Mat4) -> [[f32; 3]; 3] {
    let inv = m.invert();
    let v = &inv.v;
    // Row `r` of the transpose is column `r` of the inverse.
    core::array::from_fn(|r| [v[r * 4], v[r * 4 + 1], v[r * 4 + 2]])
}

fn normalized(n: [f32; 3]) -> [f32; 3] {
    let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
    if l > 1e-12 {
        n.map(|c| c / l)
    } else {
        [0.0, 1.0, 0.0]
    }
}

/// A level of a color map, its texels sRGB.
struct Level<'a> {
    width: u32,
    height: u32,
    rgba: &'a [u8],
}

/// The level of `image` a stand-in reads, the widest no wider than
/// [`SAMPLED_WIDTH`]; `None` for an image whose texels a build encoded.
fn sampled_level(image: &ModelImage) -> Option<Level<'_>> {
    let (mut width, mut height) = (image.width, image.height);
    if image.rgba.len() < (width * height * 4) as usize || width == 0 || height == 0 {
        return None;
    }
    let mut rgba = &image.rgba[..];
    for mip in &image.mips {
        if width <= SAMPLED_WIDTH {
            break;
        }
        let (w, h) = ((width / 2).max(1), (height / 2).max(1));
        if mip.len() < (w * h * 4) as usize {
            break;
        }
        (width, height, rgba) = (w, h, mip);
    }
    Some(Level {
        width,
        height,
        rgba,
    })
}

impl Level<'_> {
    /// Its texel nearest `uv`, repeating, as linear RGBA.
    fn at(&self, uv: [f32; 2]) -> [f32; 4] {
        let wrap = |t: f32, n: u32| ((t - t.floor()) * n as f32).min(n as f32 - 1.0) as usize;
        let (x, y) = (wrap(uv[0], self.width), wrap(uv[1], self.height));
        let i = (y * self.width as usize + x) * 4;
        let t = &self.rgba[i..i + 4];
        [
            viso_gpu::srgb::decode(t[0]),
            viso_gpu::srgb::decode(t[1]),
            viso_gpu::srgb::decode(t[2]),
            f32::from(t[3]) / 255.0,
        ]
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use viso_math::{Quat, Vec3, vec3};

    use super::super::{
        ImageKind, ModelMaterial, ModelMesh, ModelNode, ModelPrimitive, ModelRig, ModelTexture,
        TextureRef, Trs, Wrap,
    };
    use super::*;

    /// A unit sphere of `rings × 2 rings` quads, its texture coordinates
    /// around and up it.
    fn sphere(rings: u32) -> ModelPrimitive {
        let mut p = ModelPrimitive::default();
        let (w, h) = (rings * 2, rings);
        for y in 0..=h {
            for x in 0..=w {
                let (u, v) = (x as f32 / w as f32, y as f32 / h as f32);
                let (a, b) = (u * core::f32::consts::TAU, v * core::f32::consts::PI);
                let n = [b.sin() * a.cos(), b.cos(), b.sin() * a.sin()];
                p.positions.push(n);
                p.normals.push(n);
                p.uvs.push([u, v]);
            }
        }
        for y in 0..h {
            for x in 0..w {
                let i = y * (w + 1) + x;
                p.indices
                    .extend([i, i + 1, i + w + 1, i + 1, i + w + 2, i + w + 1]);
            }
        }
        p.bounds = ([-1.0; 3], [1.0; 3]);
        p
    }

    fn node(name: &str, mesh: u32, at: Vec3, scale: f32) -> ModelNode {
        ModelNode {
            name: name.into(),
            parent: None,
            children: Vec::new(),
            rest: Trs {
                translation: at,
                rotation: Quat::IDENTITY,
                scale: Vec3::splat(scale),
            },
            mesh: Some(mesh),
            skin: None,
        }
    }

    /// A red sphere under a grey map at `(10, 0, 0)`, twice as large; a
    /// speck of it far off; and a pane of glass.
    fn model() -> ModelAsset {
        let mut speck = sphere(4);
        speck.material = Some(0);
        let mut glass = sphere(4);
        glass.material = Some(1);
        let mut ball = sphere(32);
        ball.material = Some(0);
        let grey = 188u8;
        ModelAsset {
            rig: Arc::new(ModelRig {
                nodes: vec![
                    node("ball", 0, vec3(10.0, 0.0, 0.0), 2.0),
                    node("speck", 1, vec3(10.0, 5.0, 0.0), 0.001),
                    node("glass", 2, vec3(10.0, -5.0, 0.0), 1.0),
                ],
                roots: vec![0, 1, 2],
                order: vec![0, 1, 2],
                mesh_bounds: vec![([-1.0; 3], [1.0; 3]); 3],
                ..ModelRig::default()
            }),
            meshes: [ball, speck, glass]
                .into_iter()
                .map(|p| ModelMesh {
                    name: String::new(),
                    primitives: vec![p],
                })
                .collect(),
            materials: vec![
                ModelMaterial {
                    base_color: [1.0, 0.25, 0.25, 1.0],
                    base_color_texture: Some(TextureRef {
                        texture: 0,
                        uv_set: 0,
                    }),
                    ..ModelMaterial::default()
                },
                ModelMaterial {
                    base_color: [0.8, 0.9, 1.0, 0.2],
                    alpha: AlphaMode::Blend,
                    ..ModelMaterial::default()
                },
            ],
            textures: vec![ModelTexture {
                image: Some(0),
                wrap: Wrap::Repeat,
                nearest: false,
            }],
            images: vec![ModelImage::mipped(
                128,
                128,
                [grey, grey, grey, 255].repeat(128 * 128),
                ImageKind::Color,
            )],
            lights: Vec::new(),
            far: None,
        }
    }

    #[test]
    fn a_stand_in_is_the_model_coarser_placed_and_coloured() {
        let model = model();
        let full = model.meshes[0].primitives[0].indices.len() / 3;
        let mesh = model.stand_in(1.0 / 64.0).expect("a stand-in");
        let tris = mesh.indices().len() / 3;
        assert!(tris * 8 < full, "{tris} of {full} triangles");
        assert!(tris >= 8, "still a ball: {tris}");
        // The ball where its node puts it, as large; within the error of
        // its size (the speck and glass left out).
        let error = 1.0 / 64.0 * (4.0f32 * 4.0 * 3.0).sqrt().max(2.0);
        for v in mesh.vertices() {
            let r = (Vec3::from_array(v.position) - vec3(10.0, 0.0, 0.0)).length();
            assert!((r - 2.0).abs() <= error + 1e-3, "{r}");
            let n = Vec3::from_array(v.normal);
            assert!((n.length() - 1.0).abs() < 1e-3);
        }
        // Its colour the base colour times the map's grey.
        let g = viso_gpu::srgb::decode(188);
        for e in &mesh.extras {
            let c = e.rgba();
            for (k, want) in [1.0 * g, 0.25 * g, 0.25 * g, 1.0].into_iter().enumerate() {
                assert!((c[k] - want).abs() < 2e-3, "{c:?}");
            }
        }
        // Nothing of no triangles.
        let empty = ModelAsset {
            meshes: Vec::new(),
            ..model
        };
        assert!(empty.stand_in(1.0 / 64.0).is_none());
    }

    #[test]
    fn merged_stand_ins_are_placed_turned_and_keep_their_colours() {
        let mesh = model().stand_in(1.0 / 64.0).unwrap();
        // A quarter turn about `y` (`x` to `-z`, `z` to `x`), then 100 along
        // `z`.
        let turned = Mat4 {
            v: [
                0.0, 0.0, -1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 100.0, 1.0,
            ],
        };
        let both = SceneMesh::merged([(&mesh, Mat4::IDENTITY), (&mesh, turned)]);
        let n = mesh.vertices().len();
        assert_eq!(both.vertices().len(), 2 * n);
        assert_eq!(both.indices().len(), 2 * mesh.indices().len());
        assert_eq!(
            both.indices()[mesh.indices().len()],
            mesh.indices()[0] + n as u32
        );
        assert_eq!(both.extras[n], mesh.extras[0]);
        for (a, b) in mesh.vertices().iter().zip(&both.vertices()[n..]) {
            let want = turned.transform_point(Vec3::from_array(a.position));
            assert!((Vec3::from_array(b.position) - want).length() < 1e-3);
            let normal = turned.transform_point(Vec3::from_array(a.normal))
                - turned.transform_point(Vec3::ZERO);
            assert!((Vec3::from_array(b.normal) - normal).length() < 1e-3);
        }
    }

    #[test]
    #[ignore]
    fn how_long_a_stand_in_takes() {
        let mut model = model();
        model.meshes[0].primitives[0] = ModelPrimitive {
            material: Some(0),
            ..sphere(128)
        };
        let full = model.meshes[0].primitives[0].indices.len() / 3;
        let t = std::time::Instant::now();
        let mesh = model.stand_in(1.0 / 64.0).unwrap();
        eprintln!(
            "{full} triangles to {} in {:?}",
            mesh.indices().len() / 3,
            t.elapsed()
        );
    }
}
