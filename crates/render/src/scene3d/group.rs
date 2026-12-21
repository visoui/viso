//! Retained instance groups: instances uploaded once into a buffer of their
//! own and drawn from it by every frame that holds the group, culled whole
//! by its world box, and casting into the cascades their box reaches.
//!
//! A scene's static content (a level cell's walls, scatter, props) changes
//! when the content does, not when the frame does: as a group it costs a
//! frame one box test and a draw per mesh and material, where pushed with
//! the frame's instances it is culled and uploaded instance by instance on
//! every fill.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use viso_math::Mat4;

use super::{
    Batches, LampBake, Light, MaterialId, MeshId, SceneInstance, SceneVertex, VertexExtra,
};

/// A frame's hold on a group, the part of its pixels it keeps and how far
/// it moves the group's instances: groups compare by identity, not content.
#[derive(Debug, Clone)]
pub(crate) struct GroupRef(
    pub(crate) Arc<SceneGroup>,
    pub(crate) Dither,
    pub(crate) [f32; 3],
);

impl PartialEq for GroupRef {
    fn eq(&self, other: &GroupRef) -> bool {
        Arc::ptr_eq(&self.0, &other.0) && self.1 == other.1 && self.2 == other.2
    }
}

/// The part of each 4 × 4 block of pixels a draw keeps, by the block's
/// ordered thresholds. The two sides of a crossfade
/// ([`Dither::crossfade`]) keep the two parts, so where both are drawn
/// each pixel shows one of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dither {
    lo: u8,
    hi: u8,
}

impl Dither {
    /// Every pixel.
    pub const ALL: Dither = Dither { lo: 0, hi: 16 };

    /// A crossfade `share` (`0.0` to `1.0`) of the way from one draw to
    /// another: the part the first keeps, and the second.
    pub fn crossfade(share: f32) -> (Dither, Dither) {
        let cut = 16 - viso_gpu::scene::dither_kept(share.clamp(0.0, 1.0)) as u8;
        (Dither { lo: 0, hi: cut }, Dither { lo: cut, hi: 16 })
    }

    /// Whether it keeps no pixel.
    pub fn is_empty(self) -> bool {
        self.lo >= self.hi
    }

    /// Its band in a material's block ([`viso_gpu::scene::dither_band`]),
    /// `0.0` for every pixel.
    pub(crate) fn band(self) -> f32 {
        if self == Dither::ALL {
            0.0
        } else {
            viso_gpu::scene::dither_band(u32::from(self.lo), u32::from(self.hi))
        }
    }

    /// Whether a draw keeping it casts its shadow: of a crossfade's two
    /// sides, the one keeping the middle threshold, so the shadow switches
    /// whole half way.
    pub(crate) fn casts(self) -> bool {
        self.lo <= 8 && 8 < self.hi
    }
}

/// Instances of meshes in materials a frame draws as one retained group
/// ([`SceneFrame::push_group`](super::SceneFrame::push_group)): the lane
/// uploads them the first time a frame names the group, keeps them while a
/// slot's frame does, and lets them go after the first fill of every slot
/// that no longer names it. A blended material's are drawn with the frame's
/// blended instances, each sorted along the view among them, from the
/// group's buffer; a glass material's are drawn with the rest of the glass.
#[derive(Debug, PartialEq)]
pub struct SceneGroup {
    pub(crate) batches: Batches,
    /// The meshes it owns, each with its material and instances.
    pub(crate) owned: Vec<Owned>,
    /// Its identity in the lane's cache: unique to each group made or
    /// cloned.
    pub(crate) key: u64,
    /// How far from the camera its runs are drawn and cast.
    pub(crate) reach: f32,
    /// What the lane draws in its place while the upload budget holds it
    /// back: a coarser, smaller group.
    pub(crate) stand_in: Option<Arc<SceneGroup>>,
}

/// A mesh a group owns and its instances in one material.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Owned {
    pub(crate) mesh: Arc<SceneMesh>,
    pub(crate) material: MaterialId,
    pub(crate) instances: Vec<SceneInstance>,
}

/// A mesh made by the app rather than loaded (a terrain tile, a road, a
/// generated rock): vertices in the mesh's own space, each with a second
/// texture coordinate and a color that multiplies its material's, and
/// triangles over them wound counter-clockwise seen from outside. The groups
/// that push it upload it with themselves and let it go with themselves:
/// one upload per group, however many frames draw it.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneMesh {
    pub(crate) vertices: Vec<SceneVertex>,
    pub(crate) extras: Vec<VertexExtra>,
    pub(crate) indices: Vec<u32>,
    pub(crate) lightmap: Option<Lightmap>,
    /// Its vertices' sky occlusion left to the device
    /// ([`TracedWorld::occluded`](super::TracedWorld::occluded)): a texel a
    /// vertex, [`VERTEX_OCCLUSION_WIDTH`](viso_gpu::scene::VERTEX_OCCLUSION_WIDTH)
    /// to a row.
    pub(crate) occlusion: Option<Lightmap>,
}

/// The sun's baked visibility over a still mesh, `width × height` texels
/// row by row, each 0 (in shadow) to 255 (in the sun), read at the mesh's
/// second texture coordinates (`(0, 0)` the first texel's centre side,
/// `(1, 1)` the last's). A mesh lit by one takes the directional light as
/// the lesser of its shadow map's share and the lightmap's; where it holds
/// the sky's occlusion too, the ambient light takes it, and where it holds
/// still lamps' light, the diffuse color takes that.
#[derive(Debug, Clone, PartialEq)]
pub struct Lightmap {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) sun: Vec<u8>,
    pub(crate) sky: Option<Vec<u8>>,
    /// The sun's shadow as a distance field at each texel, as
    /// `viso_gpu::scene::pack_sun_field` stores it.
    pub(crate) field: Option<Vec<[u8; 2]>>,
    pub(crate) lamps: Option<Vec<[u8; 4]>>,
    /// What the device bakes it from, for one baked there: its texels'
    /// points, its sun and sky left to the device.
    pub(crate) device: Option<Arc<DeviceLightmap>>,
}

/// A lightmap's texels as the device bakes them
/// ([`TracedWorld::lightmap`](super::TracedWorld::lightmap)): each texel's
/// point, rounded to half floats and what that rounding left, and its
/// normal, against the world; how it takes the sun and the sky, and the
/// still lamps it bakes.
#[derive(Debug, Clone)]
pub(crate) struct DeviceLightmap {
    pub(crate) world: Arc<super::TracedWorld>,
    pub(crate) points: [Vec<[u16; 4]>; 3],
    /// Each texel's world steps a texel right and a texel down the map,
    /// half floats, for the sun's distance field.
    pub(crate) steps: [Vec<[u16; 4]>; 2],
    pub(crate) sun: Option<super::SunBake>,
    pub(crate) sky: Option<super::OcclusionBake>,
    pub(crate) lamps: Vec<Light>,
    pub(crate) lamp_bake: LampBake,
}

impl PartialEq for DeviceLightmap {
    fn eq(&self, other: &DeviceLightmap) -> bool {
        core::ptr::eq(self, other)
    }
}

impl Lightmap {
    /// The lightmap of `sun`, `width × height` texels; `None` where they
    /// do not fill it or it holds none.
    pub fn new(width: u32, height: u32, sun: Vec<u8>) -> Option<Lightmap> {
        (width > 0 && height > 0 && sun.len() == (width * height) as usize).then_some(Lightmap {
            width,
            height,
            sun,
            sky: None,
            field: None,
            lamps: None,
            device: None,
        })
    }

    /// The lightmap holding `sky`, the sky's occlusion at each texel (0
    /// none of it, 255 all), too; unchanged where it does not fill it.
    pub fn with_sky(mut self, sky: Vec<u8>) -> Lightmap {
        if sky.len() == self.sun.len() && self.device.is_none() {
            self.sky = Some(sky);
        }
        self
    }

    /// The lightmap holding `lamps`, the light still lamps leave at each
    /// texel as [`pack_lamp`](viso_gpu::scene::pack_lamp) stores it, too
    /// (as [`BakeScene::lamps`](super::BakeScene::lamps) bakes it); a
    /// mesh's material then takes it over its emission's map. Unchanged
    /// where it does not fill it.
    pub fn with_lamps(mut self, lamps: Vec<[u8; 4]>) -> Lightmap {
        if lamps.len() == (self.width * self.height) as usize {
            self.lamps = Some(lamps);
        }
        self
    }

    /// A lightmap baked on the device
    /// ([`TracedWorld::lightmap`](super::TracedWorld::lightmap)) baking
    /// `lamps` there too, as [`BakeScene::lamps`](super::BakeScene::lamps)
    /// bakes them by `bake`: the lamps the frame then need not light, the
    /// material taking their light over its emission's map. Unchanged for
    /// one baked on the CPU, which takes its lamps by
    /// [`with_lamps`](Self::with_lamps).
    pub fn with_device_lamps(mut self, lamps: &[Light], bake: LampBake) -> Lightmap {
        if let Some(d) = &mut self.device {
            let d = Arc::make_mut(d);
            d.lamps = lamps.to_vec();
            d.lamp_bake = bake;
        }
        self
    }

    /// The lamps' baked light at each texel, where it holds it.
    pub fn lamps(&self) -> Option<&[[u8; 4]]> {
        self.lamps.as_deref()
    }

    /// The sky's occlusion at each texel, where it holds it.
    pub fn sky(&self) -> Option<&[u8]> {
        self.sky.as_deref()
    }

    /// Its texels a row and its rows.
    pub fn size(&self) -> [u32; 2] {
        [self.width, self.height]
    }

    /// Its texels, row by row; none for one baked on the device.
    pub fn sun(&self) -> &[u8] {
        &self.sun
    }
}

impl SceneMesh {
    /// The mesh of `vertices`, each colored by `colors` (straight linear,
    /// white past them), and triangle `indices` into them; an index past the
    /// vertices drops its triangle.
    pub fn new(vertices: Vec<SceneVertex>, colors: &[[f32; 4]], indices: &[u32]) -> SceneMesh {
        let extras = vertices
            .iter()
            .enumerate()
            .map(|(i, v)| VertexExtra::new(v.uv, colors.get(i).copied().unwrap_or([1.0; 4])))
            .collect();
        let n = vertices.len() as u32;
        let indices = indices
            .as_chunks::<3>()
            .0
            .iter()
            .filter(|t| t.iter().all(|&i| i < n))
            .flatten()
            .copied()
            .collect();
        SceneMesh {
            vertices,
            extras,
            indices,
            lightmap: None,
            occlusion: None,
        }
    }

    /// One mesh of `parts`, each placed by its affine: their vertices in
    /// the world, normals and tangents turned with them, colours kept; no
    /// lightmap. Many still meshes drawn from afar as one: a stand-in.
    pub fn merged<'a>(parts: impl IntoIterator<Item = (&'a SceneMesh, Mat4)>) -> SceneMesh {
        let mut out = SceneMesh {
            vertices: Vec::new(),
            extras: Vec::new(),
            indices: Vec::new(),
            lightmap: None,
            occlusion: None,
        };
        for (mesh, at) in parts {
            let first = out.vertices.len() as u32;
            let v = &at.v;
            let turn = |d: [f32; 3]| -> [f32; 3] {
                core::array::from_fn(|r| v[r] * d[0] + v[4 + r] * d[1] + v[8 + r] * d[2])
            };
            // Normals turn by the inverse transpose.
            let inv = at.invert();
            let w = &inv.v;
            let normal = |n: [f32; 3]| -> [f32; 3] {
                let m: [f32; 3] = core::array::from_fn(|r| {
                    w[r * 4] * n[0] + w[r * 4 + 1] * n[1] + w[r * 4 + 2] * n[2]
                });
                let l = (m[0] * m[0] + m[1] * m[1] + m[2] * m[2]).sqrt().max(1e-12);
                m.map(|c| c / l)
            };
            out.vertices.extend(mesh.vertices.iter().map(|q| {
                let p = turn(q.position);
                let t = turn([q.tangent[0], q.tangent[1], q.tangent[2]]);
                let l = (t[0] * t[0] + t[1] * t[1] + t[2] * t[2]).sqrt().max(1e-12);
                SceneVertex {
                    position: [p[0] + v[12], p[1] + v[13], p[2] + v[14]],
                    normal: normal(q.normal),
                    uv: q.uv,
                    tangent: [t[0] / l, t[1] / l, t[2] / l, q.tangent[3]],
                }
            }));
            out.extras.extend_from_slice(&mesh.extras);
            out.indices.extend(mesh.indices.iter().map(|&i| first + i));
        }
        out
    }

    /// The mesh lit by `lightmap`, each vertex reading it at `uv1` (its
    /// first texture coordinates past them).
    pub fn lit_by(mut self, lightmap: Lightmap, uv1: &[[f32; 2]]) -> SceneMesh {
        for (extra, uv) in self.extras.iter_mut().zip(uv1) {
            extra.uv1 = *uv;
        }
        self.lightmap = Some(lightmap);
        self
    }

    /// The lightmap it is lit by.
    pub fn lightmap(&self) -> Option<&Lightmap> {
        self.lightmap.as_ref()
    }

    /// Its vertices.
    pub fn vertices(&self) -> &[SceneVertex] {
        &self.vertices
    }

    /// Its triangles' vertex indices, three a triangle.
    pub fn indices(&self) -> &[u32] {
        &self.indices
    }

    /// The bytes it takes on the device.
    pub fn bytes(&self) -> usize {
        // Indices are 16 bits wide while they can be.
        let index = if self.vertices.len() <= usize::from(u16::MAX) + 1 {
            2
        } else {
            4
        };
        let lightmap = self.lightmap.as_ref().map_or(0, |l| {
            (l.width * l.height) as usize * if l.lamps.is_some() { 8 } else { 4 }
        });
        self.vertices.len() * (SceneVertex::SIZE + VertexExtra::SIZE)
            + self.indices.len() * index
            + lightmap
    }
}

/// The next group's key.
static NEXT_KEY: AtomicU64 = AtomicU64::new(1);

impl Default for SceneGroup {
    fn default() -> SceneGroup {
        SceneGroup {
            batches: Batches::default(),
            owned: Vec::new(),
            key: NEXT_KEY.fetch_add(1, Ordering::Relaxed),
            reach: f32::INFINITY,
            stand_in: None,
        }
    }
}

impl Clone for SceneGroup {
    /// The same instances, a group of its own.
    fn clone(&self) -> SceneGroup {
        SceneGroup {
            batches: self.batches.clone(),
            owned: self.owned.clone(),
            reach: self.reach,
            stand_in: self.stand_in.clone(),
            ..SceneGroup::default()
        }
    }
}

impl SceneGroup {
    pub fn new() -> SceneGroup {
        SceneGroup::default()
    }

    /// Draws (and casts) only its runs whose box comes within `metres` of
    /// the camera: scatter, foliage and small props that a distant view
    /// does not need. Each instance dithers out over the last
    /// [`FADE_BAND`](super::FADE_BAND) of the reach by its distance, unless
    /// it fades nearer of its own (`motion.w`). Unbounded by default.
    pub fn set_reach(&mut self, metres: f32) {
        self.reach = if metres.is_nan() {
            f32::INFINITY
        } else {
            metres.max(0.0)
        };
    }

    /// How far from the camera its runs are drawn.
    pub fn reach(&self) -> f32 {
        self.reach
    }

    /// Draws `stand_in` in its place while the lane's upload budget holds
    /// it back: when the device is new, or many groups arrive at once. The
    /// stand-in itself is uploaded whatever the budget, so keep it small.
    pub fn set_stand_in(&mut self, stand_in: Arc<SceneGroup>) {
        self.stand_in = Some(stand_in);
    }

    /// What the lane draws in its place while it waits to be uploaded.
    pub fn stand_in(&self) -> Option<&Arc<SceneGroup>> {
        self.stand_in.as_ref()
    }

    /// The bytes its upload writes: its instances and the meshes it owns.
    pub fn bytes(&self) -> usize {
        self.instance_count() * SceneInstance::SIZE
            + self.owned.iter().map(|o| o.mesh.bytes()).sum::<usize>()
    }

    /// Drop every instance and owned mesh, keeping the storage.
    pub fn clear(&mut self) {
        self.batches.clear();
        self.owned.clear();
    }

    /// Add `instance` of `mesh`, which it uploads with itself, in
    /// `material`.
    pub fn push_mesh(
        &mut self,
        mesh: &Arc<SceneMesh>,
        material: MaterialId,
        instance: SceneInstance,
    ) {
        match self
            .owned
            .iter_mut()
            .find(|o| Arc::ptr_eq(&o.mesh, mesh) && o.material == material)
        {
            Some(o) => o.instances.push(instance),
            None => self.owned.push(Owned {
                mesh: mesh.clone(),
                material,
                instances: vec![instance],
            }),
        }
    }

    /// Each mesh it owns, with its material and instances.
    pub fn meshes(&self) -> impl Iterator<Item = (&Arc<SceneMesh>, MaterialId, &[SceneInstance])> {
        self.owned
            .iter()
            .map(|o| (&o.mesh, o.material, o.instances.as_slice()))
    }

    /// Add `instance` of `mesh` in [`MaterialId::LIT`].
    pub fn push(&mut self, mesh: impl Into<MeshId>, instance: SceneInstance) {
        self.batches.push(mesh.into(), MaterialId::LIT, instance);
    }

    /// Add `instance` of `mesh` in `material`.
    pub fn push_with(
        &mut self,
        mesh: impl Into<MeshId>,
        material: MaterialId,
        instance: SceneInstance,
    ) {
        self.batches.push(mesh.into(), material, instance);
    }

    /// Add each of `instances` of `mesh` in `material`.
    pub fn push_all(
        &mut self,
        mesh: impl Into<MeshId>,
        material: MaterialId,
        instances: &[SceneInstance],
    ) {
        self.batches.extend(mesh.into(), material, instances);
    }

    /// Each material and mesh with instances, with its instances, in the
    /// order they were first pushed.
    pub fn batches(&self) -> impl Iterator<Item = (MaterialId, MeshId, &[SceneInstance])> {
        self.batches.iter()
    }

    /// How many instances it holds, of shared meshes and its own.
    pub fn instance_count(&self) -> usize {
        self.batches.iter().map(|(_, _, b)| b.len()).sum::<usize>()
            + self.owned.iter().map(|o| o.instances.len()).sum::<usize>()
    }

    pub fn is_empty(&self) -> bool {
        self.instance_count() == 0
    }
}
