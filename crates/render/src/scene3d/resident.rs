//! A model resident in a renderer: its primitives uploaded as meshes, its
//! materials and the images they sample, and the rig a frame places them by.

use std::ops::Range;
use std::sync::Arc;

use viso_gpu::scene::{
    Alpha, MATERIAL_COAT, MATERIAL_DOUBLE_SIDED, MATERIAL_NORMAL_MAP, MATERIAL_SHEEN, MATERIAL_UV1,
    MaterialUniforms, Shading,
};
use viso_gpu::{AddressMode, FilterMode, GpuBackend, SamplerDesc, TextureDesc, TextureFormat};
use viso_gpu::{BufferDesc, BufferId, BufferUsage, TextureId};
use viso_math::Mat4;
use viso_shader::kernel::{Kernel, MORPH_TARGETS};

use super::model::{
    AlphaMode, ModelAsset, ModelImage, ModelLight, ModelMaterial, ModelRig, ModelSkin,
    ModelTexture, MorphTarget, Pose, TextureRef, Wrap,
};
use super::{
    LinearStraight, MaterialId, MeshId, MorphJob, SceneFrame, SceneGroup, SceneInstance, SceneLane,
};
use super::{MAX_JOINTS, SceneVertex, SkinnedVertex, VertexExtra, premultiplied};

/// A model uploaded with [`Renderer::create_scene_model`]: what
/// [`SceneFrame::push_model`] draws. Release it with
/// [`Renderer::release_scene_model`].
///
/// [`Renderer::create_scene_model`]: crate::Renderer::create_scene_model
/// [`Renderer::release_scene_model`]: crate::Renderer::release_scene_model
#[derive(Debug, Clone)]
pub struct SceneModel {
    rig: Arc<ModelRig>,
    /// Each glTF mesh's primitives, as a range of `primitives`.
    meshes: Vec<Range<u32>>,
    primitives: Vec<Primitive>,
    materials: Vec<MaterialId>,
    textures: Vec<TextureId>,
    /// The morphing primitives' vertices and targets, kept to morph them
    /// as a pose's weights ask.
    morphs: Arc<Vec<Morph>>,
    /// The bytes its buffers and textures take on the device.
    bytes: u64,
    lights: Vec<ModelLight>,
}

/// A morphing primitive's vertices as uploaded, and its targets.
#[derive(Debug)]
struct Morph {
    vertices: Vec<SceneVertex>,
    /// Each vertex's joints and weights, for a skinned primitive.
    skin: Vec<([u16; 4], [f32; 4])>,
    /// Each vertex's extra, when its mesh carries them.
    extras: Vec<VertexExtra>,
    targets: Vec<MorphTarget>,
    /// How far each target moves a vertex at most, at weight one.
    reach: Vec<f32>,
    /// The box its vertices span unmorphed.
    rest: ([f32; 3], [f32; 3]),
    /// Its vertices and targets on the device, for a backend that morphs
    /// them there ([`Kernel::Morph`]).
    source: Option<MorphSource>,
}

/// A morph's vertices and its targets' offsets in one buffer, as
/// [`Kernel::Morph`] reads them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct MorphSource {
    pub buffer: BufferId,
    pub vertices: u32,
    /// The words of one vertex.
    pub stride: u32,
    /// The word the first target's offsets start at.
    pub offsets: u32,
}

impl Morph {
    /// Writes its vertices morphed by `weights`, one a target, laid out as
    /// its mesh's, into `out`; the box the morphed positions span.
    fn write(&self, weights: &[f32], out: &mut Vec<u8>) -> ([f32; 3], [f32; 3]) {
        let stride = if self.skin.is_empty() {
            SceneVertex::SIZE
        } else {
            SkinnedVertex::SIZE
        } + if self.extras.is_empty() {
            0
        } else {
            VertexExtra::SIZE
        };
        let start = out.len();
        out.resize(start + self.vertices.len() * stride, 0);
        let live: Vec<(f32, &MorphTarget)> = weights
            .iter()
            .zip(&self.targets)
            .filter(|(w, _)| w.abs() > 1e-6)
            .map(|(&w, t)| (w, t))
            .collect();
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        let chunks = out[start..].chunks_exact_mut(stride);
        for (i, (base, chunk)) in self.vertices.iter().zip(chunks).enumerate() {
            let mut v = *base;
            let mut bent = false;
            for &(w, t) in &live {
                if let Some(d) = t.positions.get(i) {
                    (0..3).for_each(|k| v.position[k] += w * d[k]);
                }
                if let Some(d) = t.normals.get(i) {
                    (0..3).for_each(|k| v.normal[k] += w * d[k]);
                    bent = true;
                }
            }
            if bent {
                let len = v.normal.iter().map(|x| x * x).sum::<f32>().sqrt();
                if len > 1e-12 {
                    v.normal = v.normal.map(|x| x / len);
                }
            }
            for k in 0..3 {
                lo[k] = lo[k].min(v.position[k]);
                hi[k] = hi[k].max(v.position[k]);
            }
            let rest = match self.skin.get(i) {
                Some(&(j, w)) => {
                    SkinnedVertex::new(v, j, w).write_to(chunk);
                    &mut chunk[SkinnedVertex::SIZE..]
                }
                None => {
                    v.write_to(chunk);
                    &mut chunk[SceneVertex::SIZE..]
                }
            };
            if let Some(e) = self.extras.get(i) {
                e.write_to(rest);
            }
        }
        (lo, hi)
    }

    /// Its vertices and targets laid out as [`Kernel::Morph`] reads them,
    /// on the device.
    fn on_device<B: GpuBackend>(&self, backend: &mut B) -> MorphSource {
        let mut bytes = Vec::new();
        self.write(&vec![0.0; self.targets.len()], &mut bytes);
        let words = (bytes.len() / 4) as u32;
        let vertices = self.vertices.len();
        for t in &self.targets {
            for i in 0..vertices {
                let d = t.positions.get(i).copied().unwrap_or([0.0; 3]);
                let n = t.normals.get(i).copied().unwrap_or([0.0; 3]);
                for v in d.into_iter().chain(n) {
                    bytes.extend_from_slice(&v.to_le_bytes());
                }
            }
        }
        let buffer = backend.create_buffer(&BufferDesc {
            size: bytes.len().max(4),
            usage: BufferUsage::STORAGE | BufferUsage::CPU_WRITE,
            label: "scene-morph-source",
        });
        backend.write_buffer(buffer, 0, &bytes);
        MorphSource {
            buffer,
            vertices: vertices as u32,
            stride: words / vertices.max(1) as u32,
            offsets: words,
        }
    }

    /// The job morphing it by `weights` on the device: its live targets
    /// in their order, the heaviest [`MORPH_TARGETS`] of them where more
    /// are live.
    fn job(&self, source: MorphSource, weights: &[f32]) -> MorphJob {
        let mut live: Vec<(u32, f32)> = weights
            .iter()
            .enumerate()
            .take(self.targets.len())
            .filter(|(_, w)| w.abs() > 1e-6)
            .map(|(i, &w)| {
                let normals = !self.targets[i].normals.is_empty();
                (i as u32 | u32::from(normals) << 31, w)
            })
            .collect();
        if live.len() > MORPH_TARGETS {
            live.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
            live.truncate(MORPH_TARGETS);
            live.sort_by_key(|&(t, _)| t & 0x7fff_ffff);
        }
        let mut targets = [(0, 0.0); MORPH_TARGETS];
        targets[..live.len()].copy_from_slice(&live);
        MorphJob {
            source,
            targets,
            live: live.len() as u32,
        }
    }

    /// How far `weights` move a vertex at most.
    fn reach(&self, weights: &[f32]) -> f32 {
        weights
            .iter()
            .zip(&self.reach)
            .map(|(w, r)| w.abs() * r)
            .sum()
    }
}

/// One primitive on the device.
#[derive(Debug, Clone, Copy)]
struct Primitive {
    mesh: MeshId,
    material: MaterialId,
    /// Its mesh is skinned: its joints pose it.
    skinned: bool,
    /// Its place among the model's morphs, when it has targets.
    morph: Option<u32>,
    /// Its material blends or is glass: drawn sorted along the view.
    sorted: bool,
}

/// A material's maps in the order its program samples them, each with
/// whether it holds color.
fn maps(m: &ModelMaterial) -> [(Option<TextureRef>, bool); 5] {
    [
        (m.base_color_texture, true),
        (m.metallic_roughness_texture, false),
        (m.normal_texture, false),
        (m.occlusion_texture, false),
        (m.emissive_texture, true),
    ]
}

/// `img` on the device, sampled as color (sRGB) or as data; with how many
/// bytes it took. `None` for an empty image or one the device cannot
/// sample and that does not decode.
pub(super) fn image_on_device<B: GpuBackend>(
    backend: &mut B,
    img: &ModelImage,
    color: bool,
    label: &'static str,
) -> Option<(TextureId, u64)> {
    if img.width == 0 || img.height == 0 {
        return None;
    }
    // A converted image as encoded where the device samples its
    // format, decoded level by level where it does not.
    let mut decoded = Vec::new();
    let (format, levels): (TextureFormat, Vec<&[u8]>) = match &img.encoded {
        Some(e) => {
            let format = if color {
                e.format.srgb().unwrap_or(e.format)
            } else {
                e.format.linear()
            };
            if backend.caps().samples(format) {
                (format, e.levels.iter().map(Vec::as_slice).collect())
            } else {
                for (k, level) in e.levels.iter().enumerate() {
                    let (w, h) = viso_image::texture::level_size(img.width, img.height, k as u32);
                    let texels = viso_image::codec::decode(e.format, w, h, level)?;
                    decoded.push(texels.into_iter().flatten().collect::<Vec<u8>>());
                }
                let format = if color {
                    TextureFormat::Rgba8UnormSrgb
                } else {
                    TextureFormat::Rgba8Data
                };
                (format, decoded.iter().map(Vec::as_slice).collect())
            }
        }
        None if img.rgba.is_empty() => return None,
        None => {
            let format = if color {
                TextureFormat::Rgba8UnormSrgb
            } else {
                TextureFormat::Rgba8Data
            };
            let mut levels: Vec<&[u8]> = vec![&img.rgba];
            levels.extend(img.mips.iter().map(Vec::as_slice));
            (format, levels)
        }
    };
    let t = backend.create_texture_mipped(
        &TextureDesc {
            width: img.width,
            height: img.height,
            format,
            render_target: false,
            label,
        },
        &levels,
    );
    let bytes = levels.iter().map(|l| l.len() as u64).sum::<u64>();
    Some((t, bytes))
}

/// The sampler of a texture.
fn sampler(texture: &ModelTexture) -> SamplerDesc {
    SamplerDesc {
        filter: if texture.nearest {
            FilterMode::Nearest
        } else {
            FilterMode::MipmapLinear
        },
        address: match texture.wrap {
            Wrap::Repeat => AddressMode::Repeat,
            Wrap::Clamp => AddressMode::ClampToEdge,
            Wrap::Mirror => AddressMode::Mirror,
        },
    }
}

impl SceneModel {
    /// Uploads `asset`'s primitives, images and materials into `lane`.
    pub(crate) fn upload<B: GpuBackend>(
        asset: &ModelAsset,
        lane: &mut SceneLane,
        backend: &mut B,
    ) -> SceneModel {
        let mut bytes = 0u64;
        // Each image on the device once per encoding it is sampled in.
        let mut uploaded: Vec<[Option<TextureId>; 2]> = vec![[None; 2]; asset.images.len()];
        let mut textures = Vec::new();
        let mut image_texture = |image: u32, color: bool, backend: &mut B| -> Option<TextureId> {
            let held = uploaded.get_mut(image as usize)?;
            if let Some(t) = held[usize::from(color)] {
                return Some(t);
            }
            let (t, size) = image_on_device(
                backend,
                &asset.images[image as usize],
                color,
                "scene-model-image",
            )?;
            bytes += size;
            held[usize::from(color)] = Some(t);
            textures.push(t);
            Some(t)
        };
        let mut materials = Vec::with_capacity(asset.materials.len() + 1);
        for m in asset.materials.iter().chain([&ModelMaterial::default()]) {
            let mut on_device = [None; 5];
            let mut first_sampler = None;
            for (slot, (texture, color)) in maps(m).into_iter().enumerate() {
                let Some(texture) = texture.and_then(|t| asset.textures.get(t.texture as usize))
                else {
                    continue;
                };
                first_sampler.get_or_insert(sampler(texture));
                on_device[slot] = texture
                    .image
                    .and_then(|image| image_texture(image, color, backend));
            }
            let uniforms = uniforms(m, on_device[2].is_some());
            let sampler = first_sampler.unwrap_or(SamplerDesc {
                filter: FilterMode::MipmapLinear,
                address: AddressMode::Repeat,
            });
            materials.push(lane.create_material(backend, &uniforms, on_device, sampler));
        }
        let default_material = *materials.last().expect("the default material is made");
        let mut meshes = Vec::with_capacity(asset.meshes.len());
        let mut primitives = Vec::new();
        let mut vertices = Vec::new();
        let mut skinned = Vec::new();
        let mut extras = Vec::new();
        let mut morphs = Vec::new();
        // A backend that dispatches morphs its meshes itself.
        let on_device =
            backend.caps().compute_dispatch && Kernel::Morph.code(backend.shader_lang()).is_some();
        for mesh in &asset.meshes {
            let start = primitives.len() as u32;
            for p in &mesh.primitives {
                vertices.clear();
                vertices.extend(
                    p.positions
                        .iter()
                        .enumerate()
                        .map(|(i, &position)| SceneVertex {
                            position,
                            normal: p.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]),
                            uv: p.uvs.get(i).copied().unwrap_or([0.0; 2]),
                            tangent: p.tangents.get(i).copied().unwrap_or([0.0; 4]),
                        }),
                );
                let material = p
                    .material
                    .and_then(|m| materials.get(m as usize).copied())
                    .unwrap_or(default_material);
                // The extras only where they change what is drawn: a color
                // other than white, or a second set a map reads.
                let reads_uv1 = !p.uvs1.is_empty()
                    && p.material
                        .and_then(|m| asset.materials.get(m as usize))
                        .is_some_and(|m| {
                            maps(m)
                                .iter()
                                .any(|(t, _)| t.is_some_and(|t| t.uv_set == 1))
                        });
                let colored = p.colors.iter().any(|&c| c != [1.0; 4]);
                extras.clear();
                if reads_uv1 || colored {
                    extras.extend((0..p.positions.len()).map(|i| {
                        VertexExtra::new(
                            p.uvs1.get(i).or(p.uvs.get(i)).copied().unwrap_or([0.0; 2]),
                            p.colors.get(i).copied().unwrap_or([1.0; 4]),
                        )
                    }));
                }
                let extra_bytes = extras.len() * VertexExtra::SIZE;
                let mesh = if p.skinned() {
                    skinned.clear();
                    skinned.extend(
                        vertices
                            .iter()
                            .zip(p.joints.iter().zip(&p.weights))
                            .map(|(&v, (&j, &w))| SkinnedVertex::new(v, j, w)),
                    );
                    bytes += (skinned.len() * SkinnedVertex::SIZE
                        + extra_bytes
                        + p.indices.len() * 4) as u64;
                    if extras.is_empty() {
                        lane.create_skinned_mesh(backend, &skinned, &p.indices)
                    } else {
                        lane.create_skinned_mesh_extra(backend, &skinned, &extras, &p.indices)
                    }
                } else {
                    bytes += (vertices.len() * SceneVertex::SIZE
                        + extra_bytes
                        + p.indices.len() * 4) as u64;
                    let mesh = if extras.is_empty() {
                        lane.create_mesh(backend, &vertices, &p.indices)
                    } else {
                        lane.create_mesh_extra(backend, &vertices, &extras, &p.indices)
                    };
                    // Its simpler levels, drawn where an instance is small.
                    if !p.lods.is_empty() && p.targets.is_empty() {
                        let levels: Vec<(&[u32], f32)> =
                            p.lods.iter().map(|l| (&l.indices[..], l.error)).collect();
                        bytes += p
                            .lods
                            .iter()
                            .map(|l| l.indices.len() as u64 * 4)
                            .sum::<u64>();
                        lane.set_mesh_lods(backend, mesh, &levels);
                    }
                    mesh
                };
                let morph = (!p.targets.is_empty()).then(|| {
                    morphs.push(Morph {
                        vertices: vertices.clone(),
                        skin: if p.skinned() {
                            p.joints
                                .iter()
                                .copied()
                                .zip(p.weights.iter().copied())
                                .collect()
                        } else {
                            Vec::new()
                        },
                        extras: extras.clone(),
                        reach: p
                            .targets
                            .iter()
                            .map(|t| {
                                t.positions
                                    .iter()
                                    .map(|d| (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt())
                                    .fold(0.0, f32::max)
                            })
                            .collect(),
                        targets: p.targets.clone(),
                        rest: vertices.iter().fold(
                            ([f32::MAX; 3], [f32::MIN; 3]),
                            |(lo, hi), v| {
                                (
                                    core::array::from_fn(|k| lo[k].min(v.position[k])),
                                    core::array::from_fn(|k| hi[k].max(v.position[k])),
                                )
                            },
                        ),
                        source: None,
                    });
                    let m = morphs.last_mut().expect("just pushed");
                    if on_device {
                        m.source = Some(m.on_device(backend));
                    }
                    (morphs.len() - 1) as u32
                });
                let sorted = p
                    .material
                    .and_then(|m| asset.materials.get(m as usize))
                    .is_some_and(|m| {
                        m.alpha == AlphaMode::Blend || (m.transmission > 0.0 && !m.unlit)
                    });
                primitives.push(Primitive {
                    mesh,
                    material,
                    skinned: p.skinned(),
                    morph,
                    sorted,
                });
            }
            meshes.push(start..primitives.len() as u32);
        }
        SceneModel {
            rig: Arc::clone(&asset.rig),
            meshes,
            primitives,
            materials,
            textures,
            morphs: Arc::new(morphs),
            bytes,
            lights: asset.lights.clone(),
        }
    }

    /// Destroy what [`upload`](Self::upload) made.
    pub(crate) fn release<B: GpuBackend>(&self, lane: &mut SceneLane, backend: &mut B) {
        for p in &self.primitives {
            lane.release_mesh(backend, p.mesh);
        }
        for &m in &self.materials {
            lane.release_material(backend, m);
        }
        for &t in &self.textures {
            backend.destroy_texture(t);
        }
        for m in self.morphs.iter() {
            if let Some(source) = m.source {
                backend.destroy_buffer(source.buffer);
            }
        }
    }

    /// The bytes its buffers and textures take on the device.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// The box, in the model's space, its meshes stay inside in `pose`
    /// (solved): its least and greatest corners, or `None` when it draws
    /// nothing. Frame a camera on it, or place the model by it.
    pub fn bounds(&self, pose: &Pose) -> Option<([f32; 3], [f32; 3])> {
        let rig = &self.rig;
        let mut lo = [f32::MAX; 3];
        let mut hi = [f32::MIN; 3];
        let mut grow = |a: [f32; 3], b: [f32; 3]| {
            for k in 0..3 {
                lo[k] = lo[k].min(a[k]);
                hi[k] = hi[k].max(b[k]);
            }
        };
        for &n in &rig.order {
            let node = &rig.nodes[n as usize];
            let Some(mesh) = node.mesh else { continue };
            if let Some(skin) = node.skin.and_then(|s| rig.skins.get(s as usize)) {
                if let Some((a, b)) = posed_skin_bounds(skin, pose) {
                    grow(a, b);
                }
                continue;
            }
            let Some(&(a, b)) = rig.mesh_bounds.get(mesh as usize) else {
                continue;
            };
            let world = pose
                .world
                .get(n as usize)
                .copied()
                .unwrap_or(Mat4::IDENTITY);
            for i in 0..8 {
                let corner = super::vec3(
                    if i & 1 == 0 { a[0] } else { b[0] },
                    if i & 2 == 0 { a[1] } else { b[1] },
                    if i & 4 == 0 { a[2] } else { b[2] },
                );
                let p = world.transform_point(corner).to_array();
                grow(p, p);
            }
        }
        (lo[0] <= hi[0]).then_some((lo, hi))
    }

    /// Its hierarchy, skins and animations: what a [`Pose`] of it is posed
    /// against.
    pub fn rig(&self) -> &Arc<ModelRig> {
        &self.rig
    }

    /// Its `KHR_lights_punctual` lights, each at a node.
    pub fn lights(&self) -> &[ModelLight] {
        &self.lights
    }

    /// Whether `pose` draws it as plain instances: none of its primitives
    /// skinned, none morphed by a weight. A rigid model in a pose that does
    /// not change can be retained ([`SceneGroup::push_model`]).
    pub fn is_rigid(&self, pose: &Pose) -> bool {
        let rig = &self.rig;
        rig.order.iter().all(|&n| {
            let node = &rig.nodes[n as usize];
            let Some(range) = node.mesh.and_then(|m| self.meshes.get(m as usize)) else {
                return true;
            };
            let morphing = pose
                .weights_of(rig, n)
                .is_some_and(|w| w.iter().any(|w| w.abs() > 1e-6));
            self.primitives[range.start as usize..range.end as usize]
                .iter()
                .all(|p| !p.skinned && !(morphing && p.morph.is_some()))
        })
    }

    /// Calls `put` with each primitive of the model in `pose`, placed in
    /// the world by `transform` and tinted by `tint`, as one plain instance
    /// of its mesh in its material, and whether that material is drawn
    /// sorted along the view (it blends, or is glass): what
    /// [`SceneFrame::push_model`] draws of a model [`is_rigid`](Self::is_rigid)
    /// in `pose`. A skinned primitive is skipped.
    pub fn rigid_parts(
        &self,
        pose: &Pose,
        transform: &Mat4,
        tint: LinearStraight,
        mut put: impl FnMut(MeshId, MaterialId, SceneInstance, bool),
    ) {
        let rig = &self.rig;
        let color = premultiplied(tint);
        for &n in &rig.order {
            let node = &rig.nodes[n as usize];
            let Some(range) = node.mesh.and_then(|m| self.meshes.get(m as usize)) else {
                continue;
            };
            let world = match pose.world.get(n as usize) {
                Some(at) => transform.mul(at),
                None => *transform,
            };
            let instance = placed(&world, color);
            for p in &self.primitives[range.start as usize..range.end as usize] {
                if !p.skinned {
                    put(p.mesh, p.material, instance, p.sorted);
                }
            }
        }
    }
}

impl SceneGroup {
    /// Adds `model` in `pose`, placed by `transform` and tinted by `tint`:
    /// each of its primitives an instance of its mesh in its material, its
    /// blended and glass ones drawn sorted with the frame's. Nothing, and
    /// `false`, for a model not [rigid](SceneModel::is_rigid) in `pose`,
    /// which only [`SceneFrame::push_model`] draws.
    pub fn push_model(
        &mut self,
        model: &SceneModel,
        pose: &Pose,
        transform: &Mat4,
        tint: LinearStraight,
    ) -> bool {
        if !model.is_rigid(pose) {
            return false;
        }
        model.rigid_parts(pose, transform, tint, |mesh, material, instance, _| {
            self.push_with(mesh, material, instance);
        });
        true
    }
}

/// The uniform block of glTF material `m`, `normal_map` when its normal
/// texture is on the device.
fn uniforms(m: &ModelMaterial, normal_map: bool) -> MaterialUniforms {
    let (alpha, cutoff) = match m.alpha {
        AlphaMode::Opaque => (Alpha::Opaque, 0.5),
        AlphaMode::Mask(cutoff) => (Alpha::Mask, cutoff),
        AlphaMode::Blend => (Alpha::Blend, 0.5),
    };
    let shading = if m.unlit {
        Shading::Unlit
    } else if m.transmission > 0.0 {
        Shading::Glass
    } else {
        Shading::Lit
    };
    let mut flags = 0;
    if normal_map {
        flags |= MATERIAL_NORMAL_MAP;
    }
    if m.double_sided {
        flags |= MATERIAL_DOUBLE_SIDED;
    }
    if m.clearcoat > 0.0 && !m.unlit {
        flags |= MATERIAL_COAT;
    }
    if m.sheen.iter().any(|&c| c > 0.0) && !m.unlit {
        flags |= MATERIAL_SHEEN;
    }
    for (k, (texture, _)) in maps(m).into_iter().enumerate() {
        if texture.is_some_and(|t| t.uv_set == 1) {
            flags |= MATERIAL_UV1 << k;
        }
    }
    MaterialUniforms {
        base_color: m.base_color,
        emissive: [
            m.emissive[0],
            m.emissive[1],
            m.emissive[2],
            1.0 - m.specular.clamp(0.0, 1.0),
        ],
        params: [
            m.metallic,
            m.roughness,
            m.normal_scale,
            m.occlusion_strength,
        ],
        mode: [
            shading as u8 as f32,
            alpha as u8 as f32,
            cutoff,
            flags as f32,
        ],
        coat: [m.clearcoat, m.clearcoat_roughness, 0.0, 256.0],
        glass: [m.transmission, m.ior, m.thickness, 0.0],
        layers: [1.0; 4],
        terrain: [0.0; 4],
        interior: [[0.0; 4]; 2],
        flow: [[0.0; 4]; 2],
        sway: [0.0; 4],
        sheen: [m.sheen[0], m.sheen[1], m.sheen[2], m.sheen_roughness],
        parallax: [0.0; 4],
        fade: [0.0; 4],
    }
}

/// The instance placing a mesh by the affine part of `m`, tinted `color`
/// (premultiplied).
fn placed(m: &Mat4, color: [f32; 4]) -> SceneInstance {
    let v = &m.v;
    SceneInstance {
        rows: core::array::from_fn(|r| [v[r], v[4 + r], v[8 + r], v[12 + r]]),
        color,
        motion: [0.0; 4],
    }
}

impl SceneFrame {
    /// Lights the frame with `model`'s point and spot lights in `pose`
    /// (solved against its rig), placed in the world by `transform`, each
    /// its intensity times `scale` ([`ModelLight::light`]).
    pub fn push_model_lights(
        &mut self,
        model: &SceneModel,
        pose: &Pose,
        transform: &Mat4,
        scale: f32,
    ) {
        for l in &model.lights {
            let world = pose
                .world
                .get(l.node as usize)
                .map_or(*transform, |at| transform.mul(at));
            if let Some(light) = l.light(&world, scale) {
                self.push_light(light);
            }
        }
    }

    /// Draws `model` in `pose` (solved against its rig), placed in the world
    /// by `transform` and tinted by `tint`: every node of the model's scene
    /// that holds a mesh, each primitive in its material; a skinned one
    /// moved by its skin's joints as `pose` places them.
    pub fn push_model(
        &mut self,
        model: &SceneModel,
        pose: &Pose,
        transform: &Mat4,
        tint: LinearStraight,
    ) {
        let rig = &model.rig;
        let color = premultiplied(tint);
        for &n in &rig.order {
            let node = &rig.nodes[n as usize];
            let Some(range) = node.mesh.and_then(|m| model.meshes.get(m as usize)) else {
                continue;
            };
            let skin = node.skin.and_then(|s| rig.skins.get(s as usize));
            let world = match pose.world.get(n as usize) {
                // A skinned mesh is placed by its joints, not its node.
                Some(_) if skin.is_some() => *transform,
                Some(at) => transform.mul(at),
                None => *transform,
            };
            let instance = placed(&world, color);
            let weights = pose
                .weights_of(rig, n)
                .filter(|w| w.iter().any(|w| w.abs() > 1e-6));
            for p in &model.primitives[range.start as usize..range.end as usize] {
                if let (Some(weights), Some(m)) =
                    (weights, p.morph.and_then(|m| model.morphs.get(m as usize)))
                {
                    self.push_morph(p, m, weights, instance, skin.filter(|_| p.skinned), pose);
                    continue;
                }
                match skin {
                    Some(skin) if p.skinned => {
                        self.push_posed(p.mesh, p.material, instance, skin, pose);
                    }
                    // A skinned mesh no skin moves is drawn in its bind pose.
                    _ if p.skinned => {
                        let bounds = node
                            .mesh
                            .and_then(|m| rig.mesh_bounds.get(m as usize))
                            .copied()
                            .unwrap_or(([0.0; 3], [0.0; 3]));
                        let still = [Mat4::IDENTITY; MAX_JOINTS];
                        self.push_skinned(p.mesh, p.material, instance, &still, bounds);
                    }
                    _ => self.push_with(p.mesh, p.material, instance),
                }
            }
        }
    }

    /// Adds `instance` of `p` drawn from its vertices `m` morphed by
    /// `weights`, posed by `skin` in `pose` when given (a skinned mesh
    /// without one in its bind pose).
    fn push_morph(
        &mut self,
        p: &Primitive,
        m: &Morph,
        weights: &[f32],
        instance: SceneInstance,
        skin: Option<&ModelSkin>,
        pose: &Pose,
    ) {
        let draw = (p.mesh, p.material, instance);
        // Morphed on the device: no vertex is written here, and the box is
        // the unmorphed one grown by how far the targets reach.
        let job = m.source.map(|source| m.job(source, weights));
        let write = |out: &mut Vec<u8>| match job {
            Some(_) => m.rest,
            None => m.write(weights, out),
        };
        if !p.skinned {
            let none = None::<core::iter::Empty<Mat4>>;
            let pad = if job.is_some() { m.reach(weights) } else { 0.0 };
            self.push_morphed(draw, write, none, None, pad, job);
            return;
        }
        let (palette, posed): (Vec<Mat4>, _) = match skin {
            Some(skin) => {
                let Some(bounds) = posed_skin_bounds(skin, pose) else {
                    return;
                };
                let palette = (0..skin.joints.len().min(MAX_JOINTS))
                    .map(|j| {
                        let at = skin.joints[j] as usize;
                        let world = pose.world.get(at).copied().unwrap_or(Mat4::IDENTITY);
                        let ibm = skin.inverse_bind.get(j).copied().unwrap_or(Mat4::IDENTITY);
                        world.mul(&ibm)
                    })
                    .collect();
                (palette, Some(bounds))
            }
            None => (vec![Mat4::IDENTITY; MAX_JOINTS], None),
        };
        // The posed box is its joints' reach, the morph's offsets past it;
        // so is the unmorphed one the device morphs.
        let pad = if posed.is_some() || job.is_some() {
            m.reach(weights)
        } else {
            0.0
        };
        self.push_morphed(draw, write, Some(palette.into_iter()), posed, pad, job);
    }

    /// Adds `instance` of skinned mesh `mesh` in `material`, its joints
    /// those of `skin` in `pose`, within the box their reach spheres span.
    fn push_posed(
        &mut self,
        mesh: MeshId,
        material: MaterialId,
        instance: SceneInstance,
        skin: &ModelSkin,
        pose: &Pose,
    ) {
        let joint = |j: usize| -> Mat4 {
            let at = skin.joints[j] as usize;
            pose.world.get(at).copied().unwrap_or(Mat4::IDENTITY)
        };
        let Some((lo, hi)) = posed_skin_bounds(skin, pose) else {
            return;
        };
        let palette = (0..skin.joints.len()).map(|j| {
            let ibm = skin.inverse_bind.get(j).copied().unwrap_or(Mat4::IDENTITY);
            joint(j).mul(&ibm)
        });
        self.push_posed_joints(mesh, material, instance, palette, (lo, hi));
    }
}

/// The box, in the model's space, that `skin`'s vertices stay inside in
/// `pose`: around each joint's reach sphere where the pose puts it. `None`
/// when no joint moves a vertex.
fn posed_skin_bounds(skin: &ModelSkin, pose: &Pose) -> Option<([f32; 3], [f32; 3])> {
    let mut lo = [f32::MAX; 3];
    let mut hi = [f32::MIN; 3];
    for (j, &(centre, radius)) in skin.reach.iter().enumerate().take(skin.joints.len()) {
        if radius <= 0.0 {
            continue;
        }
        let m = pose
            .world
            .get(skin.joints[j] as usize)
            .copied()
            .unwrap_or(Mat4::IDENTITY);
        let c = m.transform_point(super::vec3(centre[0], centre[1], centre[2]));
        let v = &m.v;
        let scale = (0..3)
            .map(|col| {
                (v[col * 4].powi(2) + v[col * 4 + 1].powi(2) + v[col * 4 + 2].powi(2)).sqrt()
            })
            .fold(0.0f32, f32::max);
        let r = radius * scale;
        for (k, c) in [c.x, c.y, c.z].into_iter().enumerate() {
            lo[k] = lo[k].min(c - r);
            hi[k] = hi[k].max(c + r);
        }
    }
    (lo[0] <= hi[0]).then_some((lo, hi))
}
