//! The renderer's side of the scene lane: the meshes and materials on the
//! device, each slot's frame, targets, environment and instance buffer, and
//! the passes that render them.

use core::ptr::NonNull;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use viso_gpu::backend::{
    DepthAttachment, Dispatch, DrawCommand, Geometry, IndexFormat, InlineUniforms,
};
use viso_gpu::backend::{RenderPass, RenderTarget};
use viso_gpu::scene::{
    AO_LEVELS, Alpha, AoUniforms, DofUniforms, ENV_HEIGHT, ENV_WIDTH, FADE_BAND, FrameUniforms,
    GrassUniforms, HOOK_PARAMS, HOOKED_MATERIAL_SIZE, LIGHT_MAP_HEIGHT, LIGHT_MAP_PROBE_ROW,
    LIGHT_MAP_WIDTH, LOCAL_SHADOWS, MATERIAL_BAKED_LAMPS, MATERIAL_BAKED_SUN, MATERIAL_COAT,
    MATERIAL_DOUBLE_SIDED, MATERIAL_IMPOSTOR, MATERIAL_INTERIOR, MATERIAL_NORMAL_MAP,
    MATERIAL_PARALLAX, MATERIAL_REVEAL, MATERIAL_SHEEN, MATERIAL_SWAY, MATERIAL_TERRAIN,
    MATERIAL_UNMAPPED, MATERIAL_UV1, MATERIAL_VERTEX_OCCLUSION, MAX_JOINTS, MotionBlurUniforms,
    MotionUniforms, OutlineUniforms, PARTICLE_CHUNK, ParticleUniforms, PostUniforms,
    SHADOW_CASCADES, SHADOW_TILES, SSR_LEVELS, SSR_STEPS, SceneProgram, Shading, ShaftUniforms,
    SkinnedVertex, SkyUniforms, SplatUniforms, SsrUniforms, TEXTURE_SLOTS, TaaUniforms,
    VertexExtra, WaterUniforms, blur_atlas_size, glass_blurs, particle_chunk, sway_reach,
};
use viso_gpu::{
    AddressMode, BindGroupDesc, BindGroupId, Binding, BlendMode, BufferDesc, BufferId, BufferUsage,
    BuiltinShader, CompareFunction, ComputePipelineDesc, CullMode, DepthState, FilterMode,
    GpuBackend, GpuPod, LoadOp, MULTIVIEW_VARIANT, PipelineDesc, PipelineId, SamplerDesc,
    SamplerId, TextureDesc, TextureFormat, TextureId,
};
use viso_shader::kernel::{CULL_THREADS, JOB_BYTES, Kernel, MORPH_THREADS, SORT_THREADS};

use super::pass::{PassDraw, PassPipelines, PassStage};
use viso_shader::program::SurfaceHooks;
use viso_shader::{
    hooked_multiview_scene_program_code, hooked_scene_program_code, multiview_scene_program_code,
    scene_program_code,
};

mod baking;
mod probing;
mod traced;

use super::Camera;
use super::ColorLut;
use super::Dither;
use super::Kinds;
use super::Sky;
use super::clusters::LightMap;
use super::cull::{CLUSTER_MESH_TRIANGLES, CLUSTER_ROWS, Cull, CullJob, GPU_CULL_ROWS, morton};
use super::environment::DomeMap;
use super::local::{self, LocalAtlas, Want};
use super::occluders::{Faces, OCCLUDER_SHARE, OCCLUDER_TRIANGLES, Occluder, OcclusionMap, Offer};
use super::occlusion::BIAS_PER_DISTANCE;
use super::particles::ParticleLook;
use super::post::{
    self, DEFOCUSED, FOCUSED, FROXELS, METERED, METERED_BEFORE, NEARED, OUTLINED, OUTPUT, PASSED,
    PASSED_AGAIN, PREVIOUS, RESOLVED, SHAFT_LIGHT, SHAFTED, SHOWN, SHOWN_AGAIN, STREAKED, STREAKS,
    Step, StepKind, TAA_KEEP, TILED, UNFOCUSED,
};
use super::shadow::{self, Cascade, SpotShadow};
use super::splats::{SortJob, SortKernels, Splat, SplatCloud, SplatHarmonics};
use super::{
    AlphaMode, Bounds, Environment, Frustum, Material, MaterialId, MaterialUniforms, premultiplied,
};
use super::{
    BODY_PAGE, BodySet, MeshId, SceneFrame, SceneGroup, SceneInstance, SceneMesh, SceneVertex,
    Shape,
};
use super::{fit_view, jitter_view};
use crate::primitive::{ImageDraw, Rect, SceneDraw, SceneSlot};

/// The pixel step a scene's targets grow and shrink by.
const TARGET_STEP: u32 = 64;

/// The radius, in pixels, a sprite is drawn at least at: its soft disc
/// covers about a pixel at its centre.
const MIN_SPRITE_PIXELS: f32 = 1.5;

/// The color format of a scene's target: what an image texture holds.
const COLOR_FORMAT: TextureFormat = TextureFormat::Bgra8UnormSrgb;

/// The format of a picture past white, tone mapped by its last pass.
const HDR_FORMAT: TextureFormat = TextureFormat::Rgba16Float;

/// How many mesh pipelines draw into one format; the pipelines into a
/// picture past white follow those into the target.
const MESH_PIPELINES: usize = 66;

/// The first of the [`SceneProgram::LitMesh`] pipelines, one per culling
/// past it: a plain mesh's instances that are whole and opaque in a plain
/// lit material.
const LIT_FIRST: usize = 24;

/// The first of the detail mesh pipelines ([`SceneProgram::DetailMesh`]
/// and its kin), in the order of those before [`LIT_FIRST`]: a material's
/// with a sheen or parallax.
const DETAIL_FIRST: usize = 27;

/// The first of the [`SceneProgram::FlatMesh`] pipelines, one per culling
/// past it: the [`LIT_FIRST`] draws of a faceted mesh in a material that
/// [`GpuMaterial::flat`] allows.
const FLAT_FIRST: usize = 51;

/// The first of the [`SceneProgram::WholeMesh`] pipelines and their kin,
/// by sheen or parallax, extras and culling: the opaque draws of an
/// unskinned mesh's whole instances in a material [`GpuMaterial::whole`]
/// allows, that the lean program does not draw.
const WHOLE_FIRST: usize = 54;

/// A material's hooks and the pipelines of the programs that call them,
/// each made on first use: shared by every material with hooks alike.
#[derive(Debug)]
struct HookedPrograms {
    hooks: Arc<SurfaceHooks>,
    pipelines: MeshPipelines,
    /// The depth programs', as [`SceneLane::depth_pipelines`].
    depth: [Option<PipelineId>; 4],
}

/// Mesh pipeline `index` into a picture past white or not, if made, of
/// the built-in `pipelines` and the `hooked` programs'.
fn made_in(
    pipelines: &MeshPipelines,
    hooked: &[HookedPrograms],
    hdr: bool,
    index: usize,
) -> Option<PipelineId> {
    let (set, within) = (index / HOOKED_SET, index % HOOKED_SET);
    let pipelines = match set.checked_sub(1) {
        Some(k) => &hooked.get(k)?.pipelines,
        None => pipelines,
    };
    pipelines[usize::from(hdr)][within % MESH_PIPELINES]
}

/// The depth pipeline, if made, that draws `mesh` in `material`, of
/// `materials`, their `hooked` programs and the built-in `depth` ones (see
/// [`SceneLane::depth_key`]).
fn depth_in(
    materials: &[Option<GpuMaterial>],
    hooked: &[HookedPrograms],
    depth: &[Option<PipelineId>; DEPTH_SET],
    mesh: &GpuMesh,
    (material, whole): (MaterialId, bool),
) -> Option<PipelineId> {
    let k = depth_index(mesh);
    match materials.get(material.index()).copied().flatten() {
        Some(GpuMaterial { hooks: Some(h), .. })
            if hooked[usize::from(h)]
                .hooks
                .has(viso_shader::program::Hook::Clip) =>
        {
            hooked[usize::from(h)].depth[k]
        }
        _ if whole && !mesh.skinned => depth[WHOLE_DEPTH + usize::from(mesh.extra)],
        _ => depth[k],
    }
}

/// Whether mesh pipeline `index` draws only whole instances and drops none
/// of their fragments: the lean, flat and whole programs'.
fn drops_none(index: usize) -> bool {
    let p = index % HOOKED_SET % MESH_PIPELINES;
    (LIT_FIRST..DETAIL_FIRST).contains(&p) || p >= FLAT_FIRST
}

/// A hooked material's block: `uniforms`, then `params`.
fn hooked_block(
    uniforms: &MaterialUniforms,
    params: &[[f32; 4]; HOOK_PARAMS],
) -> [u8; HOOKED_MATERIAL_SIZE] {
    let mut bytes = [0u8; HOOKED_MATERIAL_SIZE];
    uniforms.write_to(&mut bytes[..MaterialUniforms::SIZE]);
    for (k, v) in params.iter().flatten().enumerate() {
        let at = MaterialUniforms::SIZE + k * 4;
        bytes[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    bytes
}

/// How far apart the pipeline indices of each hooked material's programs
/// are: past the built-ins', a set of [`MeshPipelines`] for each.
const HOOKED_SET: usize = 2 * MESH_PIPELINES;

/// The mesh pipelines into the target's format and into a picture past
/// white, each made on first use.
#[derive(Debug)]
struct MeshPipelines([[Option<PipelineId>; MESH_PIPELINES]; 2]);

impl Default for MeshPipelines {
    fn default() -> MeshPipelines {
        MeshPipelines([[None; MESH_PIPELINES]; 2])
    }
}

impl core::ops::Deref for MeshPipelines {
    type Target = [[Option<PipelineId>; MESH_PIPELINES]; 2];
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl core::ops::DerefMut for MeshPipelines {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

/// How many sky environments the lane keeps built for frames that name none.
const KEPT_SKIES: usize = 4;

/// How far a sky's sun turns from one the lane lit by, as the cosine of
/// the angle, before the light the sky gives is made again: about a degree.
const SKY_HOLD: f32 = 0.999_85;

/// Half floats as a device takes them, little-endian: on a little-endian
/// target their own bytes, seen in place.
fn half_bytes(halves: &[u16]) -> std::borrow::Cow<'_, [u8]> {
    if cfg!(target_endian = "little") {
        // SAFETY: a `u16` is two initialized bytes with no padding, and a
        // `u8` has no alignment to keep; the view reads the slice's own
        // `2 * len` bytes for as long as the slice is borrowed.
        let bytes = unsafe {
            core::slice::from_raw_parts(halves.as_ptr().cast::<u8>(), size_of_val(halves))
        };
        std::borrow::Cow::Borrowed(bytes)
    } else {
        std::borrow::Cow::Owned(halves.iter().flat_map(|h| h.to_le_bytes()).collect())
    }
}

/// The kept environment whose sky's sun is nearest `sky`'s, of those of
/// the same haze and strength; else the latest kept of any sky.
#[cfg(not(target_arch = "wasm32"))]
fn nearest_sky(
    skies: &[([u32; 7], Option<Sky>, Arc<Environment>)],
    sky: &Option<Sky>,
) -> Option<usize> {
    let sky = sky.as_ref()?;
    let alike = skies
        .iter()
        .enumerate()
        .filter_map(|(i, (_, kept, _))| Some((i, kept.as_ref()?.nearness(sky)?)))
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i);
    alike.or_else(|| skies.iter().rposition(|(_, kept, _)| kept.is_some()))
}

/// What names the environment of `sky` among the lane's kept ones.
fn sky_key(sky: &Sky) -> [u32; 7] {
    let k = sky.key();
    [1, k[0], k[1], k[2], k[3], k[4], k[5]]
}

/// The format of a shadow atlas: a packed depth in every texel.
const SHADOW_FORMAT: TextureFormat = TextureFormat::Rgba8Data;

/// The scene vertex as the pipeline's vertex layout reads it.
#[repr(C)]
#[derive(Clone, Copy, GpuPod)]
struct VertexLayout {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    tangent: [f32; 4],
}

/// The skinned scene vertex as the pipeline's vertex layout reads it.
#[repr(C)]
#[derive(Clone, Copy, GpuPod)]
struct SkinnedLayout {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    tangent: [f32; 4],
    joints: [u32; 2],
    weights: [u32; 2],
}

/// The scene vertex with its extra as the pipeline's vertex layout reads
/// it.
#[repr(C)]
#[derive(Clone, Copy, GpuPod)]
struct ExtraLayout {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    tangent: [f32; 4],
    uv1: [f32; 2],
    color: [u32; 2],
}

/// The skinned scene vertex with its extra as the pipeline's vertex layout
/// reads it.
#[repr(C)]
#[derive(Clone, Copy, GpuPod)]
struct SkinnedExtraLayout {
    position: [f32; 3],
    normal: [f32; 3],
    uv: [f32; 2],
    tangent: [f32; 4],
    joints: [u32; 2],
    weights: [u32; 2],
    uv1: [f32; 2],
    color: [u32; 2],
}

/// The bytes of a joint palette's uniform block.
const PALETTE_SIZE: usize = MAX_JOINTS * 48;

/// What the scene lane did in the frames since the counters were last
/// taken.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SceneStats {
    /// Scene passes rendered.
    pub passes: u32,
    /// Instanced draws issued.
    pub draws: u32,
    /// Instances drawn.
    pub instances: u32,
    /// Instances culled against the frustum.
    pub culled: u32,
    /// Target pairs (color and depth) allocated for scenes, not counting
    /// shadow atlases.
    pub allocations: u32,
    /// Environments uploaded to a slot.
    pub environments: u32,
    /// Shadow caster passes rendered, one per filled scene with shadows.
    pub shadow_passes: u32,
    /// Instanced draws of shadow casters, across all cascades and lights'
    /// views, and the quads clearing a kept atlas's tiles drawn anew.
    pub shadow_draws: u32,
    /// Lights' shadow views the fills gave tiles, and those of them kept
    /// as the atlas held them, not drawn again.
    pub shadow_views: u32,
    pub shadow_views_kept: u32,
    /// Ambient occlusion rendered, one per filled scene with it: each its
    /// depth, occlusion and two blur passes.
    pub occlusion_passes: u32,
    /// Post chains rendered, one per filled scene with bloom or FXAA: each
    /// its downsamples, upsamples and last pass.
    pub post_passes: u32,
    /// Instanced draws of what moved into a view's motion target, which
    /// its temporal resolve reads.
    pub motion_draws: u32,
    /// Retained groups drawn, and those culled whole.
    pub groups: u32,
    pub groups_culled: u32,
    /// New groups the upload budget held back to a later frame.
    pub groups_waiting: u32,
    /// Groups drawn moved otherwise than before, their instances laid out
    /// again.
    pub groups_moved: u32,
    /// Rows of body sets drawn, and those culled by their page's box.
    pub bodies: u32,
    pub bodies_culled: u32,
    /// Occluders drawn into the views' coarse depth, and the instances,
    /// groups' runs and body pages culled wholly behind them.
    pub occluders: u32,
    pub occluded: u32,
    /// Instances drawn by a simpler level of their mesh.
    pub simpler: u32,
    /// Instances drawn by two levels of their mesh at once, crossfading
    /// in a dither from one to the next coarser.
    pub crossfading: u32,
    /// Gaussian splats drawn.
    pub splats: u32,
    /// Instance bytes written to the device: fills' and groups'.
    pub uploaded: u64,
    /// Point and spot lights the fills lit with.
    pub lights: u32,
    /// Body buckets and frame batches culled on the GPU row by row,
    /// placements of a large mesh culled by clusters on the GPU, and the
    /// dispatches that culled them.
    pub gpu_culled_buckets: u32,
    pub gpu_culled_batches: u32,
    /// Of those, the batches the device read where they lie, uncopied.
    pub batches_in_place: u32,
    pub gpu_clustered_draws: u32,
    pub compute_dispatches: u32,
    /// Fills drawn straight into the surface they cover, in place of their
    /// picture and its composite.
    pub direct: u32,
    /// Paths a pixel traced into traced views.
    pub traced: u32,
    /// Lightmaps queued to bake on the device.
    pub lightmaps_baked: u32,
}

/// A mesh on the device.
#[derive(Debug, Clone, Copy)]
struct GpuMesh {
    vertices: BufferId,
    /// Each triangle's vertices share one normal (a box's faces): lit as
    /// one color a triangle where [`GpuMaterial::flat`].
    faceted: bool,
    indices: BufferId,
    format: IndexFormat,
    count: u32,
    bounds: Bounds,
    /// Its vertices are [`SkinnedVertex`]es.
    skinned: bool,
    /// Each of its vertices carries a [`VertexExtra`].
    extra: bool,
    /// The joints a skinned mesh's vertices follow with some weight, a bit
    /// each.
    joints: [u64; MAX_JOINTS / 64],
    /// A large still mesh's clusters on the device, and how many.
    clusters: Option<(BufferId, u32)>,
    /// How many vertices it has.
    vertex_count: u32,
    /// Its simpler levels, by their index in [`SceneLane::lods`]; or
    /// [`NO_LODS`].
    lods: u32,
    /// Its vertices are another mesh's: a level of it, its indices alone
    /// its own.
    shares: bool,
    /// An impostor's quad: the material it is drawn in whatever an
    /// instance's is, and how far its pictures stray from the mesh baked,
    /// in the mesh's units.
    paints: Option<(MaterialId, f32)>,
}

/// A box: its least corner and its greatest.
type Aabb = ([f32; 3], [f32; 3]);

/// A mesh without simpler levels.
const NO_LODS: u32 = u32::MAX;

/// A mesh's simpler levels, the finest first: each a mesh over its
/// vertices, and how far its surface strays from the mesh's; its impostor,
/// drawn past them; and the two in the order they are chosen by.
#[derive(Debug, Clone, Default)]
struct Lods {
    levels: Vec<(MeshId, f32)>,
    impostor: Option<MeshId>,
    chain: Vec<(MeshId, f32)>,
}

/// How large a world unit is on screen at a depth along the view: what a
/// level's error is weighed by.
#[derive(Debug, Clone, Copy)]
struct LodView {
    eye: [f32; 3],
    forward: [f32; 3],
    near: f32,
    /// A pixel's size in world units at depth `d`: `flat + per_depth * d`.
    flat: f32,
    per_depth: f32,
    /// How many pixels a level may stray by.
    pixels: f32,
}

impl LodView {
    fn of(camera: &super::Camera, height: u32, pixels: f32) -> LodView {
        let (_, _, forward) = camera.basis();
        let h = height.max(1) as f32;
        let (flat, per_depth) = match camera.projection {
            super::Projection::Orthographic { height } => (height / h, 0.0),
            p => (0.0, p.span().unwrap_or(0.0) / h),
        };
        LodView {
            eye: camera.eye.to_array(),
            forward: forward.to_array(),
            near: camera.near,
            flat,
            per_depth,
            pixels,
        }
    }
}

/// How many instances of a retained group one of its runs holds at most:
/// fewer for a mesh with simpler levels, each run drawn at a level of its
/// own, so the near few hold no far ones to their level.
const GROUP_RUN: usize = 256;
const LEVELED_RUN: usize = 16;
/// How many instances of a run one of its parts holds at most.
const GROUP_PART: usize = 16;

/// How far past the view's pixels, as a part of them, the next coarser
/// level of a mesh starts to crossfade in over the one drawn.
const LEVEL_BAND: f32 = 0.25;

/// An instance's two copies crossfading between a level and the next
/// coarser, which takes `share` of the 16 dither thresholds: each with the
/// band of thresholds it keeps, either `None` where it keeps none.
fn crossfade(
    instance: &SceneInstance,
    eye: [f32; 3],
    share: u32,
) -> (Option<SceneInstance>, Option<SceneInstance>) {
    use viso_gpu::scene::{dither_band, dither_kept};
    // Its own fade, or the band it is dithered in: what both copies split.
    let fade = instance.fade(eye);
    let (lo, hi) = if fade < 0.0 {
        let n = (-fade - 1.0).round() as u32;
        (n / 17, n % 17)
    } else {
        (0, dither_kept(fade))
    };
    let cut = 16 - share.min(16);
    let copy = |lo: u32, hi: u32| {
        (lo < hi).then(|| {
            let mut c = *instance;
            c.motion[3] = dither_band(lo, hi);
            c
        })
    };
    (copy(lo, cut.min(hi)), copy(cut.max(lo), hi))
}

/// The most an affine's rows `rows` stretch any length by.
fn largest_scale(rows: &[[f32; 4]; 3]) -> f32 {
    let col =
        |j: usize| rows[0][j] * rows[0][j] + rows[1][j] * rows[1][j] + rows[2][j] * rows[2][j];
    col(0).max(col(1)).max(col(2)).sqrt()
}

/// How a draw's placement turns the winding of its mesh's triangles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Winding {
    /// Every triangle keeps its winding.
    Kept,
    /// Every triangle's winding is reversed: the placement mirrors.
    Mirrored,
    /// Some triangles' joints mirror them and others' do not.
    Mixed,
}

impl Winding {
    /// An unskinned mesh's, placed by `instance`.
    fn of(instance: &SceneInstance) -> Winding {
        if instance.mirrors() {
            Winding::Mirrored
        } else {
            Winding::Kept
        }
    }

    /// A skinned mesh's whose vertices follow the joints `used` marks,
    /// posed by palette `rows` (three a joint; a joint past them stays in
    /// place) and placed by `instance`. A joint scaled flat turns nothing.
    fn of_skin(instance: &SceneInstance, rows: &[[f32; 4]], used: &[u64]) -> Winding {
        let (mut kept, mut mirrored) = (false, false);
        for (w, &word) in used.iter().enumerate() {
            let mut bits = word;
            while bits != 0 {
                let j = w * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let det = match rows.get(j * 3..j * 3 + 3) {
                    Some(r) => {
                        r[0][0] * (r[1][1] * r[2][2] - r[1][2] * r[2][1])
                            - r[0][1] * (r[1][0] * r[2][2] - r[1][2] * r[2][0])
                            + r[0][2] * (r[1][0] * r[2][1] - r[1][1] * r[2][0])
                    }
                    None => 1.0,
                };
                kept |= det > 0.0;
                mirrored |= det < 0.0;
            }
        }
        match (kept, mirrored, instance.mirrors()) {
            (true, true, _) => Winding::Mixed,
            (_, true, false) | (_, false, true) => Winding::Mirrored,
            _ => Winding::Kept,
        }
    }
}

/// A material on the device: its uniform block, maps and sampler.
#[derive(Debug, Clone, Copy)]
struct GpuMaterial {
    buffer: BufferId,
    /// Its uniforms as written.
    uniforms: MaterialUniforms,
    /// Base color, metallic-roughness, normal, occlusion and emission;
    /// `None` reads white.
    maps: [Option<TextureId>; 5],
    sampler: SamplerId,
    alpha: Alpha,
    double_sided: bool,
    /// Lit by the light, so shadowed by it.
    lit: bool,
    /// Glass: drawn by the glass program, over the picture under it.
    glass: bool,
    /// With a sheen or parallax: drawn by the detail mesh programs.
    detail: bool,
    /// Lit, opaque and without maps: drawn by the lean program where the
    /// frame and its instances allow.
    plain: bool,
    /// Its maps are its own, destroyed with it.
    owns_maps: bool,
    /// Particles: its buffer holds their block, drawn by the particle
    /// program where a frame's emitters place them.
    particles: Option<ParticleLook>,
    /// A decal: drawn by the decal program over a box a frame pushes it in.
    decal: bool,
    /// The lane's own of a frame's lines: drawn by the line program, over
    /// everything where `Some(true)`.
    lines: Option<bool>,
    /// A splat cloud: its buffer holds the cloud's block, drawn by the splat
    /// program from the cloud's instances, [`SceneLane::splat_clouds`].
    splats: bool,
    /// Its hooks, by their index in [`SceneLane::hooked`].
    hooks: Option<u16>,
    /// Its hooks cut fragments away: it casts as itself
    /// ([`GpuMaterial::casts_as_itself`]).
    cuts: bool,
    /// Its hooks' parameters as last set.
    params: [[f32; 4]; HOOK_PARAMS],
    /// Distinguishes it from a material that held its id before.
    generation: u32,
}

/// A copy of material `from` (as it was at `generation`) drawn in `dither`'s
/// part of the pixels, or `after_whole`: the second of a pair of draws,
/// leaving out the instances the program that drops no fragment drew
/// first. `id` in the lane's materials; `used` the fill that last drew by
/// it.
#[derive(Debug, Clone, Copy)]
struct DitheredMaterial {
    from: MaterialId,
    generation: u32,
    dither: Dither,
    after_whole: bool,
    id: MaterialId,
    used: u64,
}

/// How many fills a dithered material's copy is kept undrawn.
const IDLE_DITHERED_FILLS: u64 = 8;

impl GpuMaterial {
    /// It is drawn by a program of its own over a template or a box, not a
    /// mesh program: particles, a decal, lines or splats.
    fn own_program(&self) -> bool {
        self.particles.is_some() || self.decal || self.lines.is_some() || self.splats
    }

    /// It casts as itself, not as the lit material every opaque one casts
    /// as: masked, cut by its hooks, or swayed by the wind.
    fn casts_as_itself(&self) -> bool {
        self.alpha == Alpha::Mask || self.cuts || self.uniforms.flags() & MATERIAL_SWAY != 0
    }

    /// It hides what is behind it wherever its triangles are: opaque, no
    /// fragment cut or dithered away, its vertices where its mesh puts
    /// them.
    fn occludes(&self) -> bool {
        self.alpha == Alpha::Opaque
            && !self.glass
            && !self.cuts
            && !self.own_program()
            && self.uniforms.flags() & (MATERIAL_SWAY | MATERIAL_REVEAL) == 0
            && self.uniforms.fade[0] >= 0.0
    }

    /// No fragment of its whole, opaquely tinted instances is dropped:
    /// opaque, no sprite, cut by no hook, dithered by no band or reveal.
    fn whole(&self) -> bool {
        self.alpha == Alpha::Opaque
            && !self.glass
            && !self.cuts
            && !self.own_program()
            && self.uniforms.shading() != Shading::Sprite
            && self.uniforms.flags() & MATERIAL_REVEAL == 0
            && self.uniforms.fade[0] >= 0.0
    }

    /// What to add to [`pipeline`](Self::pipeline)'s index over unskinned
    /// `mesh` for the program that drops no fragment, where it has one.
    fn whole_shift(&self, mesh: &GpuMesh) -> Option<usize> {
        (self.whole() && !mesh.skinned).then(|| {
            WHOLE_FIRST + usize::from(self.detail) * 6 + usize::from(mesh.extra) * 3
                - usize::from(self.detail) * DETAIL_FIRST
                - usize::from(mesh.extra) * 12
        })
    }

    /// Its lean draws of a faceted mesh are one color a triangle: drawn from
    /// one side, without the specular the lean fragment reads the view for.
    fn flat(&self) -> bool {
        let specular = 1.0 - self.uniforms.emissive[3];
        let metallic = self.uniforms.params[0].clamp(0.0, 1.0);
        self.plain
            && self.hooks.is_none()
            && !self.double_sided
            && specular <= 0.0
            && metallic <= 0.0
    }

    /// The index in [`SceneLane::pipelines`] of its pipeline over `mesh`,
    /// placed with `winding`: a mirrored placement's faces wind the other
    /// way, so a one-sided material culls its front faces instead; where
    /// joints mirror some triangles and not others, no face is culled by
    /// its winding and the skinned program culls each fragment by its
    /// facing.
    fn pipeline(&self, mesh: &GpuMesh, winding: Winding) -> usize {
        let cull = match winding {
            _ if self.double_sided => 1,
            Winding::Kept => 0,
            Winding::Mixed => 1,
            Winding::Mirrored => 2,
        };
        self.hooks.map_or(0, |h| usize::from(h) + 1) * HOOKED_SET
            + usize::from(self.detail) * DETAIL_FIRST
            + usize::from(mesh.extra) * 12
            + usize::from(mesh.skinned) * 6
            + usize::from(self.alpha == Alpha::Blend) * 3
            + cull
    }

    /// [`pipeline`](Self::pipeline) for one `instance`: where it is whole
    /// (it never fades) and its tint opaque, the lean program's on a mesh
    /// without joints or extras, else the one that drops no fragment where
    /// the material allows. A frame that takes a path the lean program
    /// leaves out moves it to the latter (`only_sun_and_sky`).
    fn pipeline_of(&self, mesh: &GpuMesh, winding: Winding, instance: &SceneInstance) -> usize {
        if drawn_whole(instance) {
            self.whole_pipeline(mesh, winding)
        } else {
            self.pipeline(mesh, winding)
        }
    }

    /// [`pipeline_of`](Self::pipeline_of) for instances all whole and
    /// opaquely tinted.
    fn whole_pipeline(&self, mesh: &GpuMesh, winding: Winding) -> usize {
        let index = self.pipeline(mesh, winding);
        if self.plain && !mesh.extra && !mesh.skinned {
            if mesh.faceted && self.flat() {
                FLAT_FIRST + index
            } else {
                LIT_FIRST + index
            }
        } else {
            index + self.whole_shift(mesh).unwrap_or(0)
        }
    }

    /// Whether it casts, as itself or as the built-in lit material
    /// ([`casts_as_itself`](Self::casts_as_itself)), without dropping a
    /// fragment of a whole instance.
    fn casts_whole(&self) -> bool {
        !self.casts_as_itself() || self.whole()
    }

    /// What [`pipeline_of`](Self::pipeline_of) picks for the instances of
    /// unskinned `mesh`, worked out once for them all.
    fn programs(&self, mesh: &GpuMesh) -> Programs {
        let lean = self.plain && !mesh.extra && !mesh.skinned;
        Programs {
            kept: self.pipeline(mesh, Winding::Kept),
            mirrored: self.pipeline(mesh, Winding::Mirrored),
            whole: self.whole_shift(mesh),
            lean,
            lean_first: if lean && mesh.faceted && self.flat() {
                FLAT_FIRST
            } else {
                LIT_FIRST
            },
        }
    }
}

/// The pipelines of one unskinned mesh in one material, each instance's
/// picked as [`GpuMaterial::pipeline_of`] picks it.
#[derive(Debug, Clone, Copy)]
struct Programs {
    kept: usize,
    mirrored: usize,
    /// What a whole instance adds to its index where it is not lean.
    whole: Option<usize>,
    lean: bool,
    /// Where its lean pipelines start: [`FLAT_FIRST`] or [`LIT_FIRST`].
    lean_first: usize,
}

impl Programs {
    /// The one pipeline picked for every instance of a batch whose first
    /// is `first` and whose instances are of `kinds`, and whether any of
    /// them moved; `None` when they are not all drawn alike.
    fn uniform(&self, first: &SceneInstance, kinds: u8) -> Option<(usize, bool)> {
        let both = |a: u8, b: u8| kinds & (a | b) == a | b;
        let winding_alike = self.kept == self.mirrored || !both(Kinds::MIRRORS, Kinds::KEEPS);
        let lean_alike = (!self.lean && self.whole.is_none()) || !both(Kinds::FULL, Kinds::LEAN);
        (winding_alike && lean_alike).then(|| (self.of(first), kinds & Kinds::MOVES != 0))
    }

    #[inline]
    fn of(&self, instance: &SceneInstance) -> usize {
        // A material that culls no face draws either winding alike.
        let index = if self.kept == self.mirrored || !instance.mirrors() {
            self.kept
        } else {
            self.mirrored
        };
        if !drawn_whole(instance) {
            index
        } else if self.lean {
            self.lean_first + index
        } else {
            index + self.whole.unwrap_or(0)
        }
    }
}

/// `instance` is drawn whole: it never fades, and its tint is opaque.
#[inline]
fn drawn_whole(instance: &SceneInstance) -> bool {
    instance.motion[3] == 0.0 && instance.color[3] > 0.0
}

/// Whether each triangle of `indices` over `vertices` has one normal at its
/// three corners, to the bit.
fn faceted(vertices: &[SceneVertex], indices: &[u32]) -> bool {
    let normal = |i: u32| vertices.get(i as usize).map(|v| v.normal.map(f32::to_bits));
    let (triangles, _) = indices.as_chunks::<3>();
    triangles.iter().all(|&[a, b, c]| {
        let n = normal(a);
        n.is_some() && normal(b) == n && normal(c) == n
    })
}

/// Whether a frame of `uniforms` lights its meshes by the sun and the sky
/// alone: no shadow, no listed light, no occlusion or bounce light, no
/// reflection, no fog. Only then does the lean program draw what the full
/// one would.
fn only_sun_and_sky(uniforms: &FrameUniforms) -> bool {
    uniforms.shadow_params[0] == 0.0
        && uniforms.light_params[0] == 0.0
        && uniforms.occlusion[0] == 0.0
        && uniforms.occlusion[3] == 0.0
        && uniforms.ambient[1] == 0.0
        && uniforms.fog[3] == 0.0
        && uniforms.light_color[3] == 0.0
        && uniforms.reflect[0] == 0.0
        && uniforms.water[1][1] == 0.0
}

/// The index in [`SceneLane::depth_pipelines`] of the depth program's
/// pipeline over `mesh`.
fn depth_index(mesh: &GpuMesh) -> usize {
    usize::from(mesh.extra) * 2 + usize::from(mesh.skinned)
}

/// How many depth pipelines a set of programs has: four by
/// [`depth_index`], then the built-ins' [`SceneProgram::WholeDepth`] and
/// [`SceneProgram::WholeExtraDepth`].
const DEPTH_SET: usize = 6;
/// Where the built-ins' whole depth pipelines start.
const WHOLE_DEPTH: usize = 4;

/// A skinned glass draw's group: its material, palette, textures and group.
type GlassSkinGroup = (MaterialId, u32, [TextureId; 5], BindGroupId);

/// The lane's own resources every scene binds.
#[derive(Debug, Clone, Copy)]
struct Shared {
    /// A white texel: a map a material lacks.
    white: TextureId,
    /// The uniform block of a slot a program does not read.
    spare: BufferId,
    linear: SamplerId,
    point: SamplerId,
    /// One triangle over the whole target, in clip space: what a screen
    /// program draws.
    screen: GpuMesh,
}

/// A slot's color and depth targets.
#[derive(Debug, Clone, Copy)]
struct Targets {
    color: TextureId,
    depth: TextureId,
    size: [u32; 2],
}

/// How many instance buffers a slot's fills take turns writing: one more
/// than the frames a device keeps in flight.
const INSTANCE_RING: usize = 3;

/// One instanced draw of a rendered scene: `count` instances of `mesh` in
/// `material` from instance `first`, through pipeline `pipeline`, posed by
/// the slot's palette `skin` for a skinned mesh.
#[derive(Debug, Clone, Copy)]
struct Draw {
    material: MaterialId,
    mesh: MeshId,
    first: u32,
    count: u32,
    pipeline: usize,
    skin: Option<u32>,
    /// A retained group's buffer the instances are in; the slot's without.
    buffer: Option<BufferId>,
    /// Some of its instances moved in the latest step: a view with TAA
    /// draws it into its motion target.
    moves: bool,
    /// The slot's cull job it is drawn through.
    indirect: Option<Indirect>,
}

/// How a draw is drawn through a slot's cull job, by the job's index.
#[derive(Debug, Clone, Copy)]
enum Indirect {
    /// Its instances are the job's kept rows, counted in its arguments.
    Rows(u32),
    /// Its one instance draws the indices the job kept of its mesh.
    Clusters(u32),
}

/// Whether `instance` moved in the latest step.
/// `count` unskinned instances of `mesh` in `material` drawn by `pipeline`,
/// just written to the frame's buffer from instance `total` on: the last
/// draw extended when it ends there alike, else a new one.
fn extend_draws(
    draws: &mut Vec<Draw>,
    total: &mut u32,
    (material, mesh, pipeline, moves): (MaterialId, MeshId, usize, bool),
    count: u32,
) {
    match draws.last_mut() {
        Some(d)
            if d.skin.is_none()
                && d.buffer.is_none()
                && d.indirect.is_none()
                && d.pipeline == pipeline
                && d.material == material
                && d.mesh == mesh
                && d.first + d.count == *total =>
        {
            d.count += count;
            d.moves |= moves;
        }
        _ => draws.push(Draw {
            material,
            mesh,
            first: *total,
            count,
            pipeline,
            skin: None,
            buffer: None,
            moves,
            indirect: None,
        }),
    }
    *total += count;
}

/// The bytes of `instances` as the programs read them.
#[cfg(target_endian = "little")]
fn instance_bytes(instances: &[SceneInstance]) -> &[u8] {
    SceneInstance::as_bytes(instances)
}

#[cfg(not(target_endian = "little"))]
fn instance_bytes(_: &[SceneInstance]) -> &[u8] {
    unreachable!("batches are written whole on little-endian targets only")
}

fn moved(instance: &SceneInstance) -> bool {
    instance.motion[..3] != [0.0; 3]
}

/// A retained group on the device: its instances' buffer, its runs of one
/// mesh in one material placed alike, and its world box.
#[derive(Debug, Default)]
struct GpuGroup {
    buffer: Option<BufferId>,
    /// The meshes it owns, uploaded with it.
    meshes: Vec<MeshId>,
    /// The materials over its meshes' lightmaps, the lightmaps and their
    /// baked lamps.
    lightmaps: Vec<(MaterialId, TextureId, Option<TextureId>)>,
    /// The material each of its meshes draws in.
    materials: Vec<MaterialId>,
    runs: Vec<GroupRun>,
    /// Its runs' parts, each run's in order ([`GroupRun::parts`]).
    parts: Vec<GroupPart>,
    /// The world box of each instance of its blended runs, each run's in
    /// order ([`GroupRun::sorted`]): what sorts them along the view.
    sorted: Vec<Aabb>,
    centre: [f32; 3],
    half: [f32; 3],
}

/// Up to [`GROUP_PART`] instances of a run, the next after the part before
/// it: drawn whole or not, or not at all, by themselves, so only a part on
/// its fade band is drawn twice and one past it not at all.
#[derive(Debug, Clone, Copy)]
struct GroupPart {
    count: u32,
    centre: [f32; 3],
    /// As [`GroupRun::whole`], for its own instances.
    whole: Reach,
}

/// Instances `first..first + count` of a group's buffer: of `mesh` in
/// `material`, every one turning its triangles alike, within a world box.
#[derive(Debug, Clone, Copy)]
struct GroupRun {
    material: MaterialId,
    mesh: MeshId,
    winding: Winding,
    first: u32,
    count: u32,
    centre: [f32; 3],
    half: [f32; 3],
    /// The most any of its instances stretches its mesh by.
    scale: f32,
    /// Some of its instances moved in the latest step.
    moves: bool,
    /// How far from `centre` the eye draws its instances how ([`Reach`]).
    whole: Reach,
    /// Its parts in its group's, none where it holds no more than one.
    parts: (u32, u32),
    /// Where its instances' boxes start in its group's, for a run in a
    /// blended material: each instance drawn sorted with the frame's.
    sorted: Option<u32>,
}

/// How far from a centre the eye is for instances about it to be drawn
/// how: every one whole within `within`, none whole past `beyond`, none at
/// all past `gone`. Each bound has a margin to the safe side for another
/// eye's place and rounding.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Reach {
    within: f32,
    beyond: f32,
    gone: f32,
}

impl Reach {
    /// No instance's: what [`and`](Self::and) folds from.
    const NONE: Reach = Reach {
        within: f32::INFINITY,
        beyond: f32::NEG_INFINITY,
        gone: f32::NEG_INFINITY,
    };

    /// `instance`'s from `centre`: whole where its tint is opaque and its
    /// origin nearer than its fade band, drawn up to its fade distance; one
    /// in a band of thresholds never whole and always drawn, one tinted
    /// clear never drawn.
    fn of(instance: &SceneInstance, centre: [f32; 3]) -> Reach {
        let at = instance.motion[3];
        if instance.color[3] <= 0.0 {
            return Reach::NONE;
        }
        if at < 0.0 {
            return Reach {
                within: f32::NEG_INFINITY,
                beyond: f32::NEG_INFINITY,
                gone: f32::INFINITY,
            };
        }
        if at == 0.0 {
            return Reach {
                within: f32::INFINITY,
                beyond: f32::INFINITY,
                gone: f32::INFINITY,
            };
        }
        let r = &instance.rows;
        let off: [f32; 3] = core::array::from_fn(|k| r[k][3] - centre[k]);
        let off = (off[0] * off[0] + off[1] * off[1] + off[2] * off[2]).sqrt();
        let whole = (1.0 - FADE_BAND) * at;
        let margin = 0.01 * at + 0.25 + off;
        Reach {
            within: whole - margin,
            beyond: whole + margin,
            gone: at + margin,
        }
    }

    /// Both's, as one.
    fn and(self, other: Reach) -> Reach {
        Reach {
            within: self.within.min(other.within),
            beyond: self.beyond.max(other.beyond),
            gone: self.gone.max(other.gone),
        }
    }

    /// Whether the eye `d` from the centre draws any of them whole, and
    /// any of them not whole.
    fn seen(self, d: f32) -> (bool, bool) {
        if d > self.gone {
            (false, false)
        } else {
            (d <= self.beyond, d > self.within)
        }
    }
}

/// What the eye at `e` draws of each stretch of `run`, its parts' or its
/// own where it has none: its instances, whether any is drawn whole, and
/// whether any is drawn not whole.
fn stretches<'a>(
    run: &'a GroupRun,
    parts: &'a [GroupPart],
    e: [f32; 3],
) -> impl Iterator<Item = (u32, bool, bool)> + 'a {
    let own = parts
        .is_empty()
        .then_some((run.count, run.centre, run.whole));
    own.into_iter()
        .chain(parts.iter().map(|p| (p.count, p.centre, p.whole)))
        .map(move |(count, centre, reach)| {
            let d: [f32; 3] = core::array::from_fn(|k| centre[k] - e[k]);
            let (whole, not) = reach.seen((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt());
            (count, whole, not)
        })
}

/// The instances from `first` on of the stretches `kept` keeps, a range of
/// neighbours each.
fn kept_ranges(
    first: u32,
    kept: impl Iterator<Item = (u32, bool)>,
    mut range: impl FnMut((u32, u32)),
) {
    let (mut from, mut to) = (first, first);
    for (count, keep) in kept {
        if !keep {
            if from < to {
                range((from, to));
            }
            from = to + count;
        }
        to += count;
    }
    if from < to {
        range((from, to));
    }
}

/// A retained group the lane holds: the frames' `Arc`, its device side,
/// and the slots whose latest fill drew it.
#[derive(Debug)]
struct Held {
    group: Arc<SceneGroup>,
    gpu: GpuGroup,
    slots: Vec<u32>,
    /// How far its instances were moved as they were laid out.
    moved: [f32; 3],
}

/// A bucket of a body set on the device: its rows' buffer and its
/// capacity in bytes, the write it was uploaded at, and each page's
/// upload and world box.
#[derive(Debug, Default)]
struct GpuBucket {
    buffer: Option<(BufferId, usize)>,
    version: u64,
    pages: Vec<GpuPage>,
}

/// A page of a bucket on the device: the write its box was taken at, the
/// write it was uploaded at, and the box around its rows, where the step
/// left them and where it found them. A page is boxed when it changes and
/// uploaded only when a fill draws it or casts from it.
#[derive(Debug, Clone, Copy, Default)]
struct GpuPage {
    boxed: u64,
    uploaded: u64,
    centre: [f32; 3],
    half: [f32; 3],
    /// The most any of its rows stretches its mesh by, as of `boxed`.
    scale: f32,
    /// Some of its rows moved in the latest step, as of `boxed`.
    moves: bool,
    /// Every one of its rows is whole and opaquely tinted, as of `boxed`
    /// ([`drawn_whole`]).
    whole: bool,
}

/// How many pages a bucket casts as one run at most.
const CAST_PAGES: usize = 8;

/// Pages `pages` of bucket `bucket` of the `set`th body set a fill draws,
/// to write if stale.
#[derive(Debug, Clone, Copy)]
struct BodyPages {
    set: u32,
    bucket: u32,
    pages: (u32, u32),
}

/// A body set the lane holds: its buckets on the device, the write they
/// were uploaded at, and the slots whose latest fill drew it.
#[derive(Debug)]
struct HeldBodies {
    key: u64,
    version: u64,
    buckets: Vec<GpuBucket>,
    slots: Vec<u32>,
}

/// A run of a group that casts, for a fill's cascades.
#[derive(Debug, Clone, Copy)]
struct GroupCaster {
    buffer: BufferId,
    material: MaterialId,
    mesh: MeshId,
    first: u32,
    count: u32,
    centre: [f32; 3],
    half: [f32; 3],
    /// A body set's pages, written when the run casts.
    pages: Option<BodyPages>,
    /// For a body set's run, the writes that last changed its pages,
    /// folded, and whether any of their rows moved in the latest step: a
    /// light's view of still pages is kept.
    written: u64,
    moves: bool,
    /// Its instances all whole, in a material that drops none of their
    /// fragments.
    whole: bool,
}

/// A splat cloud that casts, for a fill's shadow tiles: its material, its
/// placement's rows and how far they stretch it at most, and its world
/// box.
#[derive(Debug, Clone, Copy)]
struct SplatCaster {
    cloud: MaterialId,
    rows: [[f32; 4]; 3],
    scale: f32,
    centre: [f32; 3],
    half: [f32; 3],
}

/// How many texels of a shadow tile a splat cloud's caster level's cells
/// may span: the coarsest level within it casts there.
const SPLAT_CELL_TEXELS: f32 = 1.0;

/// The box around two boxes, each its centre and half extents.
/// `held`, or buffers made anew where it holds fewer than `rows` kept rows,
/// `indices` kept indices or `jobs` jobs.
fn cull_buffers<B: GpuBackend>(
    backend: &mut B,
    held: Option<CullBuffers>,
    rows: u32,
    indices: u32,
    jobs: u32,
) -> CullBuffers {
    let made = |backend: &mut B, size: usize, usage: BufferUsage, label| {
        backend.create_buffer(&BufferDesc { size, usage, label })
    };
    let mut cull = held.unwrap_or_else(|| CullBuffers {
        kept: made(backend, 0, BufferUsage::STORAGE, "scene-cull-kept"),
        kept_rows: 0,
        args: made(backend, 0, BufferUsage::STORAGE, "scene-cull-args"),
        jobs: made(backend, 0, BufferUsage::STORAGE, "scene-cull-jobs"),
        jobs_cap: 0,
        indices_cap: 0,
    });
    if cull.kept_rows < rows {
        backend.destroy_buffer(cull.kept);
        let rows = rows.next_power_of_two();
        cull.kept = made(
            backend,
            rows as usize * SceneInstance::SIZE,
            BufferUsage::STORAGE | BufferUsage::INSTANCE,
            "scene-cull-kept",
        );
        cull.kept_rows = rows;
    }
    if cull.jobs_cap < jobs || cull.indices_cap < indices {
        backend.destroy_buffer(cull.args);
        backend.destroy_buffer(cull.jobs);
        let jobs = jobs.max(cull.jobs_cap).next_power_of_two();
        let indices = match indices.max(cull.indices_cap) {
            0 => 0,
            n => n.next_power_of_two(),
        };
        cull.args = made(
            backend,
            jobs as usize * Geometry::INDIRECT_ARGS + indices as usize * 4,
            BufferUsage::STORAGE | BufferUsage::INDIRECT | BufferUsage::INDEX,
            "scene-cull-args",
        );
        cull.jobs = made(
            backend,
            jobs as usize * JOB_BYTES,
            BufferUsage::STORAGE | BufferUsage::CPU_WRITE,
            "scene-cull-jobs",
        );
        cull.jobs_cap = jobs;
        cull.indices_cap = indices;
    }
    cull
}

fn union(a: ([f32; 3], [f32; 3]), b: ([f32; 3], [f32; 3])) -> ([f32; 3], [f32; 3]) {
    let lo: [f32; 3] = core::array::from_fn(|k| (a.0[k] - a.1[k]).min(b.0[k] - b.1[k]));
    let hi: [f32; 3] = core::array::from_fn(|k| (a.0[k] + a.1[k]).max(b.0[k] + b.1[k]));
    (
        core::array::from_fn(|k| (lo[k] + hi[k]) * 0.5),
        core::array::from_fn(|k| (hi[k] - lo[k]) * 0.5),
    )
}

/// A slot's shadow atlas, its cascades' tiles in a 2 × 2 block and below
/// them, with lights that cast, the room of two more for their views, and
/// the depth its casters are drawn against.
#[derive(Debug, Clone, Copy)]
struct ShadowTargets {
    color: TextureId,
    depth: TextureId,
    /// A cascade tile's edge in texels.
    tile: u32,
    /// How many half tiles down: four, or six with lights' views.
    rows: u32,
}

/// The shadow frames: one per shadow tile, then the one clearing a tile.
const SHADOW_FRAMES: usize = SHADOW_TILES + 1;
const CLEAR_FRAME: usize = SHADOW_TILES;

/// The clearing frame's world-to-clip transform, column-major: the plane
/// shape, two across in `x` and `z`, over the whole target at the least
/// depth, which the depth program packs as nothing nearer than the light's
/// range.
const CLEARING_VIEW: [f32; 16] = [
    2.0, 0.0, 0.0, 0.0, //
    0.0, 0.0, 0.0, 0.0, //
    0.0, 2.0, 0.0, 0.0, //
    0.0, 0.0, 1e-6, 1.0,
];

/// The clearing quad's instance: the plane as it is, opaque.
const CLEARING: SceneInstance = SceneInstance {
    rows: [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
    ],
    color: [1.0; 4],
    motion: [0.0; 4],
};

/// Cascade `index`'s rectangle in an atlas of cascade tiles `tile` texels
/// across, of the 2 × 2 block: its least corner and its size, in texels.
fn cascade_rect(index: usize, tile: u32) -> [u32; 4] {
    let (c, r) = ((index % 2) as u32, (index / 2) as u32);
    [c * tile, r * tile, tile, tile]
}

/// A point light's cube faces' axes: `+x`, `-x`, `+y`, `-y`, `+z`, `-z`,
/// as the programs pick them ([`viso_gpu::scene::cube_face`]).
const CUBE_FACES: [viso_math::Vec3; 6] = [
    viso_math::Vec3::X,
    viso_math::Vec3::new(-1.0, 0.0, 0.0),
    viso_math::Vec3::Y,
    viso_math::Vec3::new(0.0, -1.0, 0.0),
    viso_math::Vec3::Z,
    viso_math::Vec3::new(0.0, 0.0, -1.0),
];

/// A shadow view of a point or spot light: a spot's, or a point light's
/// cube face.
#[derive(Debug, Clone, Copy)]
struct LocalView {
    /// The light, by its index among the lights the fill lights with.
    light: usize,
    shadow: SpotShadow,
    /// Its tile, in the atlas's texels.
    rect: [u32; 4],
    /// What it sees: the light, its tile, and its casters.
    seen: u64,
    /// Whether the atlas holds it as drawn before, so it is not drawn.
    kept: bool,
}

/// What a fill's shadow casters were drawn into: the sun's cascades if it
/// casts, the casting lights' views, and a tile's edge.
#[derive(Debug, Clone, Copy)]
struct ShadowFit {
    cascades: Option<[Cascade; SHADOW_CASCADES]>,
    local: [Option<LocalView>; LOCAL_SHADOWS],
    tile: u32,
}

impl ShadowFit {
    /// How many half tiles down its atlas is.
    fn rows(&self) -> u32 {
        if self.local[0].is_some() { 6 } else { 4 }
    }

    /// Shadow tile `tile`'s rectangle in the atlas's texels: a cascade's of
    /// the 2 × 2 block, a light's view's in the room below.
    fn texels(&self, tile: usize) -> [u32; 4] {
        match tile.checked_sub(SHADOW_CASCADES) {
            None => cascade_rect(tile, self.tile),
            Some(s) => self.local[s].map_or([0; 4], |v| v.rect),
        }
    }

    /// The world size of a texel of shadow tile `tile`, a cascade's; `None`
    /// for a light's view, whose texels widen away from it.
    fn texel(&self, tile: usize) -> Option<f32> {
        match tile.checked_sub(SHADOW_CASCADES) {
            None => self.cascades.map(|c| c[tile].texel),
            Some(_) => None,
        }
    }

    /// Shadow tile `tile`'s rectangle in its atlas's coordinates.
    fn rect(&self, tile: usize) -> [f32; 4] {
        let r = self.texels(tile);
        let (w, h) = ((2 * self.tile) as f32, (self.tile * self.rows() / 2) as f32);
        [
            r[0] as f32 / w,
            r[1] as f32 / h,
            r[2] as f32 / w,
            r[3] as f32 / h,
        ]
    }

    /// Whether a box centred at `centre` with half extents `half` casts
    /// into shadow tile `tile`.
    fn reaches(&self, tile: usize, centre: [f32; 3], half: [f32; 3]) -> bool {
        match tile.checked_sub(SHADOW_CASCADES) {
            None => self.cascades.is_some_and(|c| c[tile].reaches(centre, half)),
            Some(s) => self.local[s].is_some_and(|v| v.shadow.reaches(centre, half)),
        }
    }

    /// The world-to-clip transform shadow tile `tile`'s casters are drawn
    /// by; `None` for a tile nothing is drawn into.
    fn clip(&self, tile: usize) -> Option<super::Mat4> {
        match tile.checked_sub(SHADOW_CASCADES) {
            None => self.cascades.map(|c| c[tile].clip(self.rect(tile))),
            Some(s) => self.local[s].map(|v| v.shadow.clip(self.rect(tile))),
        }
    }
}

/// One instanced draw of shadow casters into shadow tile `cascade` (the
/// cascades', then the lights' views; or the clearing frame's quad), within
/// `scissor`: `count`
/// instances of `mesh` from instance `first`, as material `material`
/// casts (the built-in lit one for every material that masks nothing).
#[derive(Debug, Clone, Copy)]
struct ShadowDraw {
    cascade: usize,
    scissor: [u32; 4],
    material: MaterialId,
    mesh: MeshId,
    first: u32,
    count: u32,
    skin: Option<u32>,
    /// A retained group's buffer the instances are in; the slot's without.
    buffer: Option<BufferId>,
    /// A splat cloud's, drawn by the splat depth program.
    splats: bool,
    /// The grass's tiles, drawn by the grass depth program.
    grass: bool,
    /// Its instances all whole in a material that drops none of their
    /// fragments: drawn by [`SceneProgram::WholeDepth`].
    whole: bool,
}

/// A slot's ambient occlusion targets, half its targets' size: the view's
/// packed depth and the depth it is drawn against, the occlusion and the
/// blur's intermediate, and the three passes' bind groups over them.
#[derive(Debug, Clone, Copy)]
struct OcclusionTargets {
    view_depth: TextureId,
    depth: TextureId,
    /// The occlusion, blurred into it last: what the meshes sample.
    occlusion: TextureId,
    across: TextureId,
    /// The light bounced onto each texel, which the last blur keeps.
    light: TextureId,
    /// With the screen's reflections, what each texel's ray met.
    reflect: Option<TextureId>,
    /// With water, what each of its texels' rays met.
    water: Option<TextureId>,
    size: [u32; 2],
    /// The occlusion pass's group, then the two blur passes'.
    groups: [BindGroupId; 3],
    /// The view's depth's coarser levels the occlusion's far taps read,
    /// finest first: each one's texture, the depth it is drawn against,
    /// its size and its pass's group.
    levels: [AoLevel; AO_LEVELS],
    /// With the screen's reflections, the coarser levels of the nearest
    /// depth their rays march through, finest first.
    nearest: Option<[AoLevel; SSR_LEVELS]>,
}

/// A coarser level of the view's depth: half the one before.
#[derive(Debug, Clone, Copy)]
struct AoLevel {
    texture: TextureId,
    depth: TextureId,
    size: [u32; 2],
    group: BindGroupId,
}

/// A slot's post chain at its targets' size: the picture the scene is drawn
/// into, the bloom's levels, a depth to draw each level against, and each
/// step's block and group.
#[derive(Debug)]
struct PostTargets {
    size: [u32; 2],
    /// How many levels the bloom goes down, `0` none.
    blooms: usize,
    /// Whether the picture and the levels are past white.
    hdr: bool,
    /// The picture, then the chain's levels.
    textures: Vec<TextureId>,
    /// The depth of each level past the picture, by level less one.
    depths: Vec<TextureId>,
    steps: Vec<Step>,
    blocks: Vec<BufferId>,
    groups: Vec<BindGroupId>,
    /// With TAA or a depth of field, the view's packed depth, which the
    /// resolve reprojects by and the depth of field blurs by.
    view_depth: Option<TextureId>,
    /// With a depth of field, the picture through it, then its downsample
    /// and the blur of that, half the picture's size.
    focus: Option<[TextureId; 3]>,
    /// With outlines, the picture with them.
    outlined: Option<TextureId>,
    /// With light shafts, the picture with them, their march, and the
    /// shadow atlas they read.
    shafted: Option<[TextureId; 2]>,
    shaft_atlas: Option<[TextureId; 2]>,
    /// Through froxels, their sum, the depth their passes draw against,
    /// and their atlas's size (the march's too).
    froxels: Option<(TextureId, TextureId, [u32; 2])>,
    /// The frame's light and display passes it runs, by index, and the
    /// pictures through them, in turn.
    passes: (Vec<u8>, Vec<u8>),
    passed: Option<[TextureId; 2]>,
    shown: Option<[TextureId; 2]>,
    /// With a highlight, the depth of what the frame highlights, and
    /// whether it holds what a fill drew: the next clears it even when
    /// nothing is highlighted.
    highlighted: Option<TextureId>,
    highlight_stale: bool,
    /// With a motion blur, the picture through it, its streaks, their
    /// tiles, the tiles' neighbourhoods and the tiles' depth.
    streak: Option<[TextureId; 5]>,
    /// The picture's texels across a motion blur tile this fill.
    tile: u32,
    /// The look's table the last pass reads.
    lut: Option<TextureId>,
    /// With TAA or a motion blur, the motion vectors.
    motion: Option<MotionTargets>,
    /// With TAA, its histories, and the steps' groups of an odd fill, which
    /// writes the other history.
    history: Option<[TextureId; 2]>,
    odd: Vec<BindGroupId>,
    /// With a meter, its targets.
    meter: Option<MeterTargets>,
    /// With TAA, the motion pass's group of each skinned draw, by its
    /// palette.
    motion_skins: Vec<Option<BindGroupId>>,
    /// With TAA, the motion pass's block and group of each swaying
    /// material's draws, the block holding its sway row.
    motion_sways: Vec<MotionSway>,
    /// The motion target holds what a fill wrote, or nothing yet: the next
    /// fill clears it even when nothing moves.
    motion_stale: bool,
    /// With glass, the picture under it, which the opaque and the blended
    /// are drawn into, and the group its copy into the picture reads it
    /// through.
    behind: Option<(TextureId, BindGroupId)>,
    /// With glass, the blurred levels of the picture under it, which a
    /// rough pane blurs through.
    behind_blur: Option<BehindBlur>,
}

/// The blurred levels of the picture under the glass: the half-size one
/// brought down from it, and the atlas all of them are packed into from
/// it, which the glass reads; the depths the two passes draw against; and
/// the groups reading the picture, then the half-size level.
#[derive(Debug, Clone, Copy)]
struct BehindBlur {
    half: TextureId,
    atlas: TextureId,
    depths: [TextureId; 2],
    groups: [BindGroupId; 2],
}

/// A pass's draw this fill: its program's pipeline, its instance, its group
/// for each of the chain's histories and each of its own, its own pair,
/// and its uniforms.
#[derive(Debug, Clone, Copy)]
struct PassReady {
    pipeline: PipelineId,
    buffer: BufferId,
    groups: [[Option<BindGroupId>; 2]; 2],
    own: Option<OwnReady>,
    uniforms: [u8; InlineUniforms::MAX],
    uniform_size: usize,
}

/// The pair a pass reading its own history draws into, the groups copying
/// each into the chain, and the copy's pipeline.
#[derive(Debug, Clone, Copy)]
struct OwnReady {
    textures: [TextureId; 2],
    copies: [BindGroupId; 2],
    pipeline: PipelineId,
}

impl PostTargets {
    /// The picture a pass reading `t` reads, for history `h`.
    fn picture(&self, t: usize, h: usize) -> Option<TextureId> {
        match t {
            RESOLVED => self.history.map(|x| x[h]),
            OUTLINED => self.outlined,
            SHAFTED => self.shafted.map(|s| s[0]),
            FOCUSED => self.focus.map(|f| f[0]),
            STREAKED => self.streak.map(|s| s[0]),
            PASSED => self.passed.map(|p| p[0]),
            PASSED_AGAIN => self.passed.map(|p| p[1]),
            SHOWN => self.shown.map(|p| p[0]),
            SHOWN_AGAIN => self.shown.map(|p| p[1]),
            t => self.textures.get(t).copied(),
        }
    }
}

/// The meter's two texels, written in turn, and the depth it draws against.
#[derive(Debug, Clone, Copy)]
struct MeterTargets {
    texels: [TextureId; 2],
    depth: TextureId,
}

/// The temporal resolve's targets, the picture's size: the motion target
/// of how far what moved did, and the two histories it writes in turn; the
/// motion pass's block and its group for draws that are not skinned.
#[derive(Debug, Clone, Copy)]
struct MotionTargets {
    motion: TextureId,
    motion_block: BufferId,
    motion_group: BindGroupId,
}

/// The motion pass's block and group of a swaying material's draws, and
/// whether this fill's draws in it sway.
#[derive(Debug, Clone, Copy)]
struct MotionSway {
    material: MaterialId,
    block: BufferId,
    group: BindGroupId,
    live: bool,
}

/// The sway row of material `id` among `materials` when it sways.
fn sway_row(materials: &[Option<GpuMaterial>], id: MaterialId) -> Option<[f32; 4]> {
    let gpu = materials.get(id.index()).copied().flatten()?;
    (gpu.uniforms.flags() & MATERIAL_SWAY != 0).then_some(gpu.uniforms.sway)
}

/// A caster of a fill.
#[derive(Debug, Clone, Copy)]
struct Caster {
    /// The material it casts as: its own where
    /// [`GpuMaterial::casts_as_itself`], else the built-in lit one.
    material: MaterialId,
    mesh: MeshId,
    /// The slot's palette posing it, for a skinned mesh.
    skin: Option<u32>,
    instance: SceneInstance,
    /// Its world box.
    centre: [f32; 3],
    half: [f32; 3],
    /// Whole, in a material that drops none of its fragments.
    whole: bool,
}

/// A visible blended instance of a fill, by its distance along the view.
#[derive(Debug, Clone, Copy)]
struct Blended {
    depth: f32,
    material: MaterialId,
    mesh: MeshId,
    skin: Option<u32>,
    instance: SceneInstance,
    /// Into [`SceneLane::pipelines`].
    pipeline: usize,
    /// Instances drawn from a buffer of their own in place of `instance`:
    /// the buffer, the first and how many, and whether they moved in the
    /// latest step. A splat cloud's splats, or a retained group's blended
    /// instance.
    from: Option<(BufferId, u32, u32, bool)>,
}

/// A look frames name, on the device: a strip of its blue slices, its
/// size, and the last fill that named it.
#[derive(Debug)]
struct LutEntry {
    table: Arc<ColorLut>,
    texture: TextureId,
    size: u32,
    used: u64,
}

/// How many fills a look no frame names is kept.
const IDLE_LUT_FILLS: u64 = 120;

/// What the renderer holds for one scene slot.
#[derive(Debug, Default)]
struct Slot {
    frame: SceneFrame,
    /// The device pixels a point of its draw covers, as last placed.
    scale: f32,
    /// The buffers the device read `frame`'s batches through, where they
    /// lie: the frame is handed back by a swap only once none is busy.
    through: Vec<BufferId>,
    /// The frames swapped out that the device read where they lie, oldest
    /// first.
    retired: VecDeque<Retired>,
    /// Bumped by every swap.
    revision: u64,
    targets: Option<Targets>,
    /// The frame revision and pixel size the targets were last filled for.
    filled: Option<(u64, [u32; 2])>,
    /// The fill is not yet rendered.
    pending: bool,
    /// The fill drew a group's stand-in, or nothing, for a group the upload
    /// budget held back: the next placing fills it again.
    waiting: bool,
    /// The fills made again for what the budget held back: part of what
    /// its image is keyed by, so the picture they change is drawn again.
    refills: u64,
    /// The buffer the latest fill wrote its instances into, and its size.
    instances: Option<(BufferId, usize)>,
    /// The instance buffers fills take turns writing, so a fill writes one
    /// no frame in flight reads, straight into it rather than staged.
    ring: [Option<(BufferId, usize)>; INSTANCE_RING],
    ring_at: usize,
    /// The frame's uniform block.
    uniforms: Option<BufferId>,
    /// The environment atlas and the environment it holds.
    env: Option<(TextureId, Arc<Environment>)>,
    /// Each material's bind group, by [`MaterialId::index`], with the
    /// material's generation.
    groups: Vec<Option<(u32, BindGroupId)>>,
    /// The environment atlas, the shadow atlas, the ambient occlusion and
    /// the light map the groups bind.
    bound: Option<[TextureId; 5]>,
    /// The light map its lights and their clusters are written into, made
    /// by the first fill with lights or probes.
    light_map: Option<TextureId>,
    /// The probe grid whose rows the light map holds.
    probes_written: Option<u64>,
    draws: Vec<Draw>,
    /// What the frame highlights, drawn into the highlight's mask.
    highlights: Vec<Draw>,
    /// What each of the frame's passes draws from, and what its draw is
    /// this fill, where it draws.
    pass_draws: Vec<PassDraw>,
    pass_ready: Vec<Option<PassReady>>,
    shadow: Option<ShadowTargets>,
    /// Each shadow tile's frame uniform block, for its casters' draws, and
    /// the clearing quad's.
    /// [`SHADOW_FRAMES`] of them once a fill casts.
    shadow_frames: Vec<Option<BufferId>>,
    /// Each casting material's bind groups, one per shadow frame, by
    /// [`MaterialId::index`], with the material's generation.
    shadow_groups: Vec<Option<(u32, [BindGroupId; SHADOW_FRAMES])>>,
    shadow_draws: Vec<ShadowDraw>,
    /// Whether the shadow pass keeps what the atlas holds, drawing over
    /// only the tiles it draws anew, each cleared by a quad first.
    shadow_keeps: bool,
    /// Where the lights' views lie in the atlas, and which it holds.
    local: LocalAtlas,
    /// Each skinned draw's joint palette, by its place among the frame's
    /// skinned draws, then its morphed ones that are skinned.
    palettes: Vec<BufferId>,
    /// Each morphed draw's mesh, by its place among the frame's morphed
    /// draws: an entry of the lane's meshes whose vertices are a buffer of
    /// the slot's own (its bytes long, the device's to write where it
    /// morphs them) and whose indices are the morphed mesh's.
    morphs: Vec<(MeshId, BufferId, usize, bool)>,
    /// The morphs the device does ahead of the fill's passes: the buffer
    /// each writes, the one it reads and its vertices; and their jobs, a
    /// record each, with how many the buffer holds.
    morph_jobs: Vec<(BufferId, BufferId, u32)>,
    morph_records: Option<(BufferId, usize)>,
    /// The splat clouds the device sorts ahead of the fill's passes.
    splat_sorts: Vec<SortJob>,
    /// Each palette's bind group, with the material and its generation it
    /// was made for.
    skin_groups: Vec<Option<(MaterialId, u32, BindGroupId)>>,
    /// Each palette's caster groups, one per shadow tile, likewise.
    skin_shadow_groups: Vec<Option<(MaterialId, u32, [BindGroupId; SHADOW_FRAMES])>>,
    used: [u32; 2],
    clear: [f32; 4],
    /// How many of `draws` are opaque: the sky is drawn after them, before
    /// the blended ones.
    opaque: usize,
    /// Where in `draws` the glass's begin, after the blended: drawn in a
    /// pass of their own over the picture under them.
    glass_first: usize,
    /// Whether a pane in view blurs what lies under it, so the blurred
    /// levels of it are drawn.
    glass_blurs: bool,
    /// Each glass material's group, by its id: its generation and the
    /// textures it binds past its maps.
    glass_groups: Vec<Option<(u32, [TextureId; 5], BindGroupId)>>,
    /// The group of each skinned glass draw, by its palette: its material,
    /// that material's generation and the textures it binds past its maps.
    glass_skin_groups: Vec<Option<GlassSkinGroup>>,
    /// The sky's uniform block and bind group, while the frame has a sky
    /// or a dome; and the textures it binds in slots 0 and 5.
    sky: Option<(BufferId, BindGroupId)>,
    sky_bound: [Option<TextureId>; 2],
    /// The dome's map on the device, and the environment's map it holds.
    dome: Option<(TextureId, Arc<DomeMap>)>,
    /// The ambient occlusion's targets, while the frame has it.
    occlusion: Option<OcclusionTargets>,
    /// The occlusion passes' uniform blocks: the occlusion and the blur
    /// across, the blur down, then each coarser level's of the view's
    /// depth.
    occlusion_blocks: Option<[BufferId; 2 + AO_LEVELS + SSR_LEVELS]>,
    /// The post chain, while the frame has one.
    post: Option<PostTargets>,
    /// The chain the latest fill made anew in place of, kept until the next
    /// fill: the fill that replaced it read its picture (the light it
    /// bounced, the reflections, the water's march) before replacing it,
    /// and a fill can run before the frame it is drawn in opens, so a
    /// release then would let the device reclaim the picture before that
    /// frame reads it.
    post_replaced: Option<PostTargets>,
    /// The frame has a sky.
    sky_drawn: bool,
    /// The fills resolved since the histories were made: it picks the
    /// jitter and the history written.
    taa_fills: u32,
    /// The view of the last fill without its jitter, and of the fill the
    /// histories hold, if they hold one.
    taa_view: [f32; 16],
    taa_prev: Option<[f32; 16]>,
    /// The frame's wind rows of the fill the histories hold.
    taa_prev_wind: Option<[[f32; 4]; 2]>,
    /// The lag of the last fill, and of the fill the histories hold.
    taa_lag: f32,
    taa_prev_lag: f32,
    /// The meter's texels hold a fill's brightness, so the next eases from
    /// it rather than starting there.
    meter_prev: bool,
    /// The buckets the fill culls on the GPU, and the buffers they cull
    /// into.
    cull_jobs: Vec<CullJob>,
    cull: Option<CullBuffers>,
    /// The bounced light's group, over the picture it reads light from.
    gi_group: Option<(TextureId, BindGroupId)>,
    /// The view the last fill drew its picture through, the picture and
    /// its size: where the next fill finds its light.
    gi_prev: Option<([f32; 16], TextureId, [u32; 2])>,
    /// The fill gathers bounced light.
    gi_on: bool,
    /// The screen's reflections' group over the picture they read, and
    /// their block.
    ssr_group: Option<(TextureId, BindGroupId)>,
    ssr_block: Option<BufferId>,
    /// The fill marches the screen's reflections.
    ssr_on: bool,
    /// The water's block; its march's group over the fill before's picture
    /// and the view's depth, and its group over the march's reflections,
    /// the environment, the view's depth and the shadow atlas, each with
    /// what it binds.
    water_block: Option<BufferId>,
    water_trace_group: Option<([TextureId; 2], BindGroupId)>,
    water_group: Option<([TextureId; 4], BindGroupId)>,
    /// The fill draws the water, and marches its reflections first.
    water_on: bool,
    water_traced: bool,
    /// The grass's block, and its group over it and the shadow atlas and
    /// light map it was made for.
    grass_block: Option<BufferId>,
    grass_group: Option<([TextureId; 2], BindGroupId)>,
    /// The grass's group under the nearest cascade's frame, casting into
    /// the shadow atlas, and that frame.
    grass_shadow_group: Option<(BufferId, BindGroupId)>,
    /// The fill's grass tiles: the first's instance and how many.
    grass_tiles: (u32, u32),
    /// How many of them, first, are nearer the eye than the grass's `near`:
    /// those the shadow and the view's depth draw.
    grass_near: u32,
    /// The fill draws the ambient occlusion's passes: for the occlusion
    /// or the bounced light.
    ao_on: bool,
    /// The last render went straight into the surface: the picture does not
    /// hold it.
    direct: bool,
    /// The traced view, while its frames trace one.
    traced: Option<traced::TracedSlot>,
    /// The eyes of a frame both see, as last filled to be drawn at once
    /// ([`SceneLane::stereo`]): its block is each one's in turn, and what it
    /// draws is culled, lit and shadowed through the camera seeing both.
    views: Option<[Camera; 2]>,
    /// The depth of such a frame's two-view pass, a layer an eye, and its
    /// size.
    view_depth: Option<(TextureId, [u32; 2])>,
    /// The revision whose frame was found to need what a two-view pass
    /// cannot draw: it is filled an eye at a time.
    mono: Option<u64>,
}

/// A frame the device read where its batches lie, through `through`:
/// `done` once none of them was busy at a fill.
#[derive(Debug)]
struct Retired {
    frame: SceneFrame,
    through: Vec<BufferId>,
    done: bool,
}

impl Retired {
    /// Notes whether the device is done reading the frame.
    fn check<B: GpuBackend>(&mut self, backend: &B) {
        self.done = self.done || !self.through.iter().any(|&b| backend.buffer_busy(b));
    }
}

/// The most frames of a slot swapped out and not yet done with: past it a
/// fill copies its batches instead of reading them where they lie.
const RETIRED: usize = 3;

/// The fills an imported batch's buffer is kept unread before it goes.
const IMPORT_FILLS: u64 = 8;

/// A buffer over the pages of a batch's allocation, read in place
/// ([`GpuBackend::import_host_buffer`]): the allocation's number, and the
/// fill that last read it.
#[derive(Debug, Clone, Copy)]
struct Import {
    allocation: u64,
    buffer: BufferId,
    used: u64,
}

/// A slot's buffers for what it culls on the GPU: the rows kept, the
/// draws' arguments then the indices kept, both the device's alone, and the
/// jobs, a record each.
#[derive(Debug, Clone, Copy)]
struct CullBuffers {
    kept: BufferId,
    kept_rows: u32,
    args: BufferId,
    jobs: BufferId,
    jobs_cap: u32,
    indices_cap: u32,
}

impl CullBuffers {
    /// The word of `args` the kept indices start at, past every job's
    /// arguments.
    fn index_base(&self) -> u32 {
        self.jobs_cap * (Geometry::INDIRECT_ARGS / 4) as u32
    }
}

#[derive(Debug, Default)]
pub(crate) struct SceneLane {
    /// The mesh program's pipelines, over meshes then skinned meshes, each
    /// without and then with vertex extras: opaque or blended, each culling
    /// back faces, drawing both or culling front faces.
    /// Into the target's format, then into a picture past white.
    pipelines: MeshPipelines,
    /// The depth program's pipelines, drawing shadow casters: over meshes
    /// and over skinned meshes, without and then with vertex extras; then
    /// the whole depth programs', without and with extras.
    depth_pipelines: [Option<PipelineId>; DEPTH_SET],
    /// The hooked materials' hooks and programs, by [`GpuMaterial::hooks`];
    /// kept while the lane is, as its built-in pipelines are.
    hooked: Vec<HookedPrograms>,
    /// The sky program's pipeline.
    sky_pipeline: [Option<PipelineId>; 2],
    /// The occlusion program's, the occlusion blur's, the bounced
    /// light's, the screen's reflections' and the view's depth's coarser
    /// levels' pipelines.
    ao_pipelines: [Option<PipelineId>; 6],
    /// The post passes' pipelines by [`post_index`], into the target's
    /// format and then into a picture past white.
    post_pipelines: [[Option<PipelineId>; 17]; 2],
    /// The water's pipelines: its march; then what it lets through and its
    /// light, into the target's format and then into a picture past white;
    /// then both in one draw, into each, where the device blends two
    /// sources.
    water_pipelines: [Option<PipelineId>; 7],
    /// The water depth program's pipeline: its surface into the view's
    /// depth.
    water_depth_pipeline: Option<PipelineId>,
    /// The water's ring mesh, once a frame draws water.
    water_mesh: Option<GpuMesh>,
    /// The grass's pipelines, into the target's format and into a picture
    /// past white.
    grass_pipelines: [Option<PipelineId>; 2],
    /// A grass tile's template, once a frame draws grass.
    grass_mesh: Option<GpuMesh>,
    /// The grass depth program's pipeline: the grass into the shadow
    /// atlas and the view's depth.
    grass_depth_pipeline: Option<PipelineId>,
    /// A fill's grass tiles, and those beyond the nearest it gathers.
    grass_scratch: Vec<SceneInstance>,
    grass_rest: Vec<SceneInstance>,
    /// The particle program's pipelines, into the target's format and into
    /// a picture past white.
    particle_pipelines: [Option<PipelineId>; 2],
    /// A particle chunk's template, once a frame draws particles.
    particle_mesh: Option<GpuMesh>,
    /// The decal program's pipelines, into the target's format and into a
    /// picture past white.
    decal_pipelines: [Option<PipelineId>; 2],
    /// The line program's pipelines, hidden behind the opaque surfaces and
    /// over everything, each into the target's format and into a picture
    /// past white; their template; and the lane's materials of them.
    line_pipelines: [[Option<PipelineId>; 2]; 2],
    /// The splat program's pipelines, into the target's format and into a
    /// picture past white.
    splat_pipelines: [Option<PipelineId>; 2],
    /// The splat depth program's pipeline, casting splats into the
    /// shadow atlas.
    splat_depth_pipeline: Option<PipelineId>,
    /// The splat clouds, by their materials' index.
    splat_clouds: Vec<Option<Box<SplatCloud>>>,
    line_mesh: Option<GpuMesh>,
    line_materials: Option<[MaterialId; 2]>,
    /// The frames' passes' pipelines.
    pass_pipelines: PassPipelines,
    /// The motion program's pipelines by [`depth_index`], into a packed
    /// motion target and then into one of half floats.
    motion_pipelines: [[Option<PipelineId>; 4]; 2],
    meshes: Vec<Option<GpuMesh>>,
    /// Each mesh's occluder, by its index: its own triangles where it has
    /// few, or those given for it.
    occluders: Vec<Option<Box<Occluder>>>,
    /// The meshes' simpler levels, by [`GpuMesh::lods`].
    lods: Vec<Lods>,
    /// The coarse depth of a frame's occluders, which the encoding culls
    /// by.
    occlusion: OcclusionMap,
    /// Uploaded mesh ids free for reuse.
    free: Vec<u32>,
    materials: Vec<Option<GpuMaterial>>,
    /// Material ids free for reuse.
    free_materials: Vec<u32>,
    /// The looks frames have named, uploaded.
    luts: Vec<LutEntry>,
    /// The fill count the looks are stamped with.
    lut_fill: u64,
    generation: u32,
    shared: Option<Shared>,
    /// Every sampler a material samples through, made once each.
    samplers: Vec<(SamplerDesc, SamplerId)>,
    /// The environments of the latest skies and lightings of frames that
    /// named none, each with its sky.
    skies: Vec<([u32; 7], Option<Sky>, Arc<Environment>)>,
    /// A turned sky's environment, being made off the frame.
    #[cfg(not(target_arch = "wasm32"))]
    sky_making: Option<(Sky, std::thread::JoinHandle<Environment>)>,
    slots: Vec<Option<Slot>>,
    /// The bytes of a fill's surviving instances.
    scratch: Vec<u8>,
    /// The buffers over batches read where they lie, and the fills so far,
    /// which age them.
    imports: Vec<Import>,
    fills: u64,
    /// The frames of released slots the device may still read where they
    /// lie, kept until it is done.
    graveyard: Vec<Retired>,
    /// The batches a fill writes whole: where each goes in the scratch,
    /// and its index in the frame's batches.
    whole: Vec<(usize, usize)>,
    /// A batch's coarser copies of the instances crossfading between two
    /// levels, placed one by one: each with its level.
    crossfading: Vec<(MeshId, SceneInstance)>,
    /// A batch's copies crossfading, and its instances drawn by an
    /// impostor, drawn after its runs: their material, program and level.
    fading: Vec<(MaterialId, usize, MeshId, SceneInstance)>,
    /// A fill's visible blended instances, by their distance along the view.
    blended: Vec<Blended>,
    /// A fill's visible glass instances, likewise.
    glassy: Vec<Blended>,
    /// A fill's visible glass runs of retained groups.
    group_glass: Vec<Draw>,
    /// The glass program's pipelines, by culling, then into a picture past
    /// white; and the copy of the picture under the glass's.
    glass_pipelines: [[Option<PipelineId>; GLASS_PIPELINES]; 2],
    behind_pipelines: [Option<PipelineId>; 2],
    /// The pipelines of the blurred levels of the picture under the glass,
    /// likewise.
    behind_blur_pipelines: [Option<PipelineId>; 2],
    /// The traced view's pipelines: a path into a history, one shown, a
    /// guide and a filter pass.
    trace_pipelines: Option<[PipelineId; 4]>,
    /// The lightmaps the device bakes, the worlds it bakes them against,
    /// and the bake's and a ring's pipelines.
    bakes: Vec<baking::Bake>,
    bake_worlds: Vec<baking::BakeWorld>,
    bake_pipelines: Option<[PipelineId; 7]>,
    /// The probes traced on the device, and their pipelines.
    device_probes: Vec<probing::DeviceProbeState>,
    probe_pipelines: Option<probing::ProbePipelines>,
    /// A fill's shadow casters.
    casters: Vec<Caster>,
    /// The bytes of a palette being written.
    palette_bytes: Vec<u8>,
    /// The records of a fill's morph jobs being written.
    morph_bytes: Vec<u8>,
    /// The meshes frames draw deformed, uploaded while they are drawn, and
    /// the fill that last drew each.
    deformed: Vec<(Arc<SceneMesh>, MeshId, u64)>,
    /// The retained groups the slots' frames hold, and each one's place
    /// there by its key.
    retained: Vec<Held>,
    retained_at: HashMap<u64, u32>,
    /// A fill's casting group runs, and the places of the groups it holds.
    group_casters: Vec<GroupCaster>,
    /// A fill's casting splat clouds.
    splat_casters: Vec<SplatCaster>,
    held: Vec<(u32, Dither)>,
    /// Materials' copies drawn in a part of the pixels, for groups a frame
    /// draws dithered, and the fill each was last drawn by.
    dithered: Vec<DitheredMaterial>,
    /// The body sets the slots' frames hold, each one's place there by its
    /// key, and the places of those a fill draws.
    bodies: Vec<HeldBodies>,
    bodies_at: HashMap<u64, u32>,
    held_bodies: Vec<u32>,
    /// The bytes of the pages of a bucket being written, and the pages a
    /// fill draws or casts from.
    body_bytes: Vec<u8>,
    body_pages: Vec<BodyPages>,
    /// A fill's lights by how much they light, and those that cast by how
    /// large their views would be.
    lit: Vec<(f32, u32)>,
    /// A fill's lights: its frame's, then those its static sets offer.
    frame_lights: Vec<super::Light>,
    /// The static sets' cells a fill visits, nearest first.
    static_order: Vec<(f32, u32)>,
    wants: Vec<Want>,
    /// A fill's quads clearing the shadow tiles it draws anew.
    clears: Vec<ShadowDraw>,
    /// A fill's light map, built here and uploaded into its slot's.
    light_map: LightMap,
    pub(crate) stats: SceneStats,
    /// The bytes of new groups a frame uploads, past the first, and those
    /// it has uploaded.
    upload_budget: Budget,
    spent: usize,
    /// Each frame drawn whole: no group held back past the upload budget,
    /// no sky's light made off the frame.
    settled: bool,
    /// The cull and reset kernels, once made (`Some(None)`: they could not
    /// be).
    cull_kernels: Option<Option<[PipelineId; 3]>>,
    /// The morph kernel, likewise.
    morph_kernel: Option<Option<PipelineId>>,
    /// The splat sort's kernels, once asked for; `None` inside where the
    /// device has none.
    sort_kernels: Option<Option<SortKernels>>,
    /// The main pass's pipelines as made, with their two-view twins.
    twins: Twins,
}

/// The pipelines a scene's main pass draws with, as made, and the twin of
/// each drawn in a two-view pass ([`MULTIVIEW_VARIANT`]), made once a frame
/// both eyes see is filled where the device draws two views at once.
#[derive(Debug, Default)]
struct Twins {
    made: Vec<(PipelineId, PipelineDesc, Option<Arc<SurfaceHooks>>)>,
    of: HashMap<PipelineId, PipelineId>,
    /// The format of the arrays two-view passes draw into, the surface's
    /// ([`COLOR_FORMAT`] unless set), and the one the twins were made for.
    into: Option<TextureFormat>,
    made_for: Option<TextureFormat>,
}

impl Twins {
    /// The pipeline `desc` describes, over its program's vertex layout,
    /// calling `hooks` where they are; noted for its twin.
    fn pipeline<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        desc: &PipelineDesc,
        hooks: Option<&Arc<SurfaceHooks>>,
    ) -> PipelineId {
        let id = scene_pipeline(backend, desc);
        self.made.push((id, *desc, hooks.cloned()));
        id
    }

    /// Makes the twin of every pipeline that has none; whether each has
    /// one.
    fn make<B: GpuBackend>(&mut self, backend: &mut B) -> bool {
        let lang = backend.shader_lang();
        let format = self.into.unwrap_or(COLOR_FORMAT);
        if self.made_for.replace(format).is_some_and(|f| f != format) {
            for (_, twin) in self.of.drain() {
                backend.destroy_pipeline(twin);
            }
        }
        let mut all = true;
        for (id, desc, hooks) in &self.made {
            if self.of.contains_key(id) {
                continue;
            }
            let Some(program) = SceneProgram::of_variant(desc.variant) else {
                all = false;
                continue;
            };
            let code = match hooks {
                Some(h) => hooked_multiview_scene_program_code(program, h, lang),
                None => multiview_scene_program_code(program, lang),
            };
            let Some(code) = code else {
                all = false;
                continue;
            };
            let twin = scene_pipeline(
                backend,
                &PipelineDesc {
                    variant: desc.variant | MULTIVIEW_VARIANT,
                    code,
                    color_format: format,
                    ..*desc
                },
            );
            self.of.insert(*id, twin);
        }
        all
    }
}

/// [`SceneLane`]'s upload budget, [`UPLOAD_BUDGET`] unless set.
#[derive(Debug, Clone, Copy)]
struct Budget(usize);

impl Default for Budget {
    fn default() -> Budget {
        Budget(UPLOAD_BUDGET)
    }
}

/// The bytes of new groups a frame uploads by default: a device made anew,
/// or a second view onto a world, takes its groups over frames.
pub const UPLOAD_BUDGET: usize = 4 << 20;

impl SceneLane {
    /// The format of the arrays both eyes are drawn into at once.
    pub(crate) fn set_views_format(&mut self, format: TextureFormat) {
        self.twins.into = Some(format);
    }

    /// Bounds the bytes of new groups a frame uploads, the first always.
    pub(crate) fn set_upload_budget(&mut self, bytes: usize) {
        self.upload_budget = Budget(bytes);
    }

    /// Draws each frame whole when `settled`: every group it names
    /// uploaded, every sky lit by its own light.
    pub(crate) fn set_settled(&mut self, settled: bool) {
        self.settled = settled;
    }

    /// Hand `frame` to `slot`, taking back the slot's previous frame in its
    /// place.
    pub(crate) fn swap(&mut self, slot: SceneSlot, frame: &mut SceneFrame) {
        let i = slot.0 as usize;
        if self.slots.len() <= i {
            self.slots.resize_with(i + 1, || None);
        }
        let state = self.slots[i].get_or_insert_with(Slot::default);
        if state.through.is_empty() && state.retired.is_empty() {
            core::mem::swap(&mut state.frame, frame);
        } else {
            // The device may still read the frame where it lies: it waits
            // with those swapped out before, and the oldest the device is
            // done with goes back, or an empty one. Those done past the
            // most that wait are let go.
            let through = core::mem::take(&mut state.through);
            let done = through.is_empty();
            let shown = core::mem::replace(&mut state.frame, core::mem::take(frame));
            let retired = &mut state.retired;
            retired.push_back(Retired {
                frame: shown,
                through,
                done,
            });
            if let Some(k) = retired.iter().position(|r| r.done) {
                *frame = retired.remove(k).expect("a done frame").frame;
            }
            while retired.len() > RETIRED
                && let Some(k) = retired.iter().position(|r| r.done)
            {
                retired.remove(k);
            }
        }
        state.revision += 1;
    }

    /// Free `slot` and everything it holds on the device; the color target
    /// is returned for the renderer to release.
    pub(crate) fn release<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        slot: SceneSlot,
    ) -> Option<TextureId> {
        let mut state = self.slots.get_mut(slot.0 as usize)?.take()?;
        // What the device may still read where it lies stays until it is
        // done.
        let through = core::mem::take(&mut state.through);
        if !through.is_empty() {
            self.graveyard.push(Retired {
                frame: core::mem::take(&mut state.frame),
                through,
                done: false,
            });
        }
        self.graveyard.extend(state.retired.drain(..));
        for h in &mut self.retained {
            h.slots.retain(|&s| s != slot.0);
        }
        self.evict_groups(backend);
        for h in &mut self.bodies {
            h.slots.retain(|&s| s != slot.0);
        }
        self.evict_bodies(backend);
        traced::release(backend, &mut state);
        for (buffer, _) in state.ring.into_iter().flatten() {
            backend.destroy_buffer(buffer);
        }
        for (_, group) in state.groups.into_iter().flatten() {
            backend.destroy_bind_group(group);
        }
        for (_, _, group) in state.glass_groups.into_iter().flatten() {
            backend.destroy_bind_group(group);
        }
        for (_, _, _, group) in state.glass_skin_groups.into_iter().flatten() {
            backend.destroy_bind_group(group);
        }
        for (_, groups) in state.shadow_groups.into_iter().flatten() {
            for group in groups {
                backend.destroy_bind_group(group);
            }
        }
        for (_, _, group) in state.skin_groups.into_iter().flatten() {
            backend.destroy_bind_group(group);
        }
        for (_, _, groups) in state.skin_shadow_groups.into_iter().flatten() {
            for group in groups {
                backend.destroy_bind_group(group);
            }
        }
        for buffer in state.palettes {
            backend.destroy_buffer(buffer);
        }
        for draw in state.pass_draws {
            draw.release(backend);
        }
        if let Some((buffer, _)) = state.morph_records {
            backend.destroy_buffer(buffer);
        }
        for (mesh, buffer, _, _) in state.morphs {
            backend.destroy_buffer(buffer);
            // The indices are the morphed mesh's, kept with it.
            if let Some(entry) = self.meshes.get_mut(mesh.index()) {
                *entry = None;
                self.free.push(mesh.0);
            }
        }
        if let Some((buffer, group)) = state.sky {
            backend.destroy_bind_group(group);
            backend.destroy_buffer(buffer);
        }
        if let Some((texture, _)) = state.dome {
            backend.destroy_texture(texture);
        }
        if let Some(targets) = state.occlusion {
            release_occlusion(backend, targets);
        }
        for (_, group) in [state.gi_group, state.ssr_group].into_iter().flatten() {
            backend.destroy_bind_group(group);
        }
        for group in state
            .water_trace_group
            .map(|(_, g)| g)
            .into_iter()
            .chain(state.water_group.map(|(_, g)| g))
        {
            backend.destroy_bind_group(group);
        }
        if let Some((_, group)) = state.grass_group {
            backend.destroy_bind_group(group);
        }
        if let Some((_, group)) = state.grass_shadow_group {
            backend.destroy_bind_group(group);
        }
        for buffer in state
            .ssr_block
            .into_iter()
            .chain(state.water_block)
            .chain(state.grass_block)
        {
            backend.destroy_buffer(buffer);
        }
        for buffer in state.occlusion_blocks.into_iter().flatten() {
            backend.destroy_buffer(buffer);
        }
        if let Some(cull) = state.cull {
            for buffer in [cull.kept, cull.args, cull.jobs] {
                backend.destroy_buffer(buffer);
            }
        }
        for chain in state.post.into_iter().chain(state.post_replaced) {
            release_post(backend, chain);
        }
        for buffer in state
            .uniforms
            .into_iter()
            .chain(state.shadow_frames.into_iter().flatten())
        {
            backend.destroy_buffer(buffer);
        }
        if let Some(shadow) = state.shadow {
            backend.destroy_texture(shadow.color);
            backend.destroy_texture(shadow.depth);
        }
        if let Some(map) = state.light_map {
            backend.destroy_texture(map);
        }
        if let Some((texture, _)) = state.env {
            backend.destroy_texture(texture);
        }
        if let Some((depth, _)) = state.view_depth {
            backend.destroy_texture(depth);
        }
        let targets = state.targets?;
        backend.destroy_texture(targets.depth);
        Some(targets.color)
    }

    /// `material` over a mesh whose vertices' occlusion `map` the device
    /// bakes: a copy reading each vertex's texel of the map, baked into
    /// the occlusion map's slot, as the vertex's ambient occlusion, held in
    /// `held` with the map; `material` itself for one reading that slot
    /// its own way.
    fn occlusion_material<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        material: MaterialId,
        map: &super::Lightmap,
        held: &mut Vec<(MaterialId, TextureId, Option<TextureId>)>,
    ) -> MaterialId {
        let original = self.material(material).1;
        let mut uniforms = original.uniforms;
        let flags = uniforms.flags();
        let Some(device) = &map.device else {
            return material;
        };
        if flags & (MATERIAL_TERRAIN | MATERIAL_INTERIOR | MATERIAL_IMPOSTOR) != 0 {
            return material;
        }
        let (texture, _) = self.bake_lightmap(backend, [map.width, map.height], device);
        uniforms.mode[3] = (flags | MATERIAL_VERTEX_OCCLUSION) as f32;
        uniforms.parallax[1] = map.width as f32;
        let mut maps = original.maps;
        maps[3] = Some(texture);
        let sampler = self
            .samplers
            .iter()
            .find(|(_, id)| *id == original.sampler)
            .map_or(SamplerDesc::LINEAR_CLAMP, |(d, _)| *d);
        let id = self.create_material(backend, &uniforms, maps, sampler);
        held.push((id, texture, None));
        id
    }

    /// Upload `group`'s instances into a buffer of their own, by mesh,
    /// material and winding.
    fn upload_group<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        group: &SceneGroup,
        by: [f32; 3],
    ) -> GpuGroup {
        let meshes: Vec<MeshId> = group
            .owned
            .iter()
            .map(|o| {
                let m = &o.mesh;
                let id = self.create_mesh_extra(backend, &m.vertices, &m.extras, &m.indices);
                self.stats.uploaded += m.bytes() as u64;
                id
            })
            .collect();
        // A mesh lit by a lightmap draws in its material over the lightmap.
        let mut lightmaps = Vec::new();
        let materials: Vec<MaterialId> = group
            .owned
            .iter()
            .map(|o| {
                let Some(l) = &o.mesh.lightmap else {
                    return match &o.mesh.occlusion {
                        Some(map) => {
                            self.occlusion_material(backend, o.material, map, &mut lightmaps)
                        }
                        None => o.material,
                    };
                };
                let (texture, device_lamps) = match &l.device {
                    Some(d) => self.bake_lightmap(backend, [l.width, l.height], d),
                    None => {
                        let texture = backend.create_texture(&TextureDesc {
                            width: l.width,
                            height: l.height,
                            format: TextureFormat::Rgba8Unorm,
                            render_target: false,
                            label: "scene-lightmap",
                        });
                        // The sky in red, the sun in green, its field in blue
                        // and alpha where it holds one.
                        let texels: Vec<u8> = (0..l.sun.len())
                            .flat_map(|i| {
                                let sky = l.sky.as_ref().map_or(255, |k| k[i]);
                                let [f, w] = l.field.as_ref().map_or([0, 255], |f| f[i]);
                                [sky, l.sun[i], f, w]
                            })
                            .collect();
                        backend.write_texture(texture, 0, 0, l.width, l.height, &texels);
                        (texture, None)
                    }
                };
                let original = self.material(o.material).1;
                let mut uniforms = original.uniforms;
                let mut flags = uniforms.flags() | MATERIAL_BAKED_SUN | (MATERIAL_UV1 << 3);
                // The material's own maps stay; the lightmap takes the
                // occlusion map's slot, its lamps the emission's, where the
                // material does not read that slot its own way.
                let mut maps = original.maps;
                maps[3] = Some(texture);
                let own_fifth = flags & (MATERIAL_TERRAIN | MATERIAL_INTERIOR) != 0;
                let lamps = device_lamps.or_else(|| {
                    l.lamps.as_ref().map(|lamps| {
                        let t = backend.create_texture(&TextureDesc {
                            width: l.width,
                            height: l.height,
                            format: TextureFormat::Rgba8Data,
                            render_target: false,
                            label: "scene-lightmap-lamps",
                        });
                        backend.write_texture(t, 0, 0, l.width, l.height, lamps.as_flattened());
                        t
                    })
                });
                // A material reading its fifth map its own way takes no lamps.
                let lamps = match lamps {
                    Some(t) if own_fifth => {
                        backend.destroy_texture(t);
                        None
                    }
                    lamps => lamps,
                };
                if let Some(t) = lamps {
                    maps[4] = Some(t);
                    flags |= MATERIAL_BAKED_LAMPS | (MATERIAL_UV1 << 4);
                }
                uniforms.mode[3] = flags as f32;
                // The lightmap's size, its sun field's edge filtered by.
                uniforms.parallax[2] = l.width as f32;
                uniforms.parallax[3] = l.height as f32;
                // Tiled maps keep their sampler; a lightmap alone clamps.
                let sampler = match maps[..3].iter().any(Option::is_some) {
                    true => self
                        .samplers
                        .iter()
                        .find(|(_, id)| *id == original.sampler)
                        .map_or(SamplerDesc::LINEAR_CLAMP, |(d, _)| *d),
                    false => SamplerDesc::LINEAR_CLAMP,
                };
                let id = self.create_material(backend, &uniforms, maps, sampler);
                lightmaps.push((id, texture, lamps));
                id
            })
            .collect();
        let mut gpu = GpuGroup {
            buffer: None,
            meshes,
            lightmaps,
            materials,
            runs: Vec::new(),
            parts: Vec::new(),
            sorted: Vec::new(),
            centre: [0.0; 3],
            half: [0.0; 3],
        };
        self.lay_out(backend, group, &mut gpu, by);
        gpu
    }

    /// Lays out the instances of `group` into `gpu`'s buffer, each moved
    /// by `by`, in runs of neighbours and their parts, with their boxes:
    /// a buffer of its own, the one it had let go.
    fn lay_out<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        group: &SceneGroup,
        gpu: &mut GpuGroup,
        by: [f32; 3],
    ) {
        let mut runs = Vec::new();
        let mut parts = Vec::new();
        let mut sorted = Vec::new();
        let mut bytes = Vec::with_capacity(group.instance_count() * SceneInstance::SIZE);
        let mut boxed: Option<([f32; 3], [f32; 3])> = None;
        let mut first = 0u32;
        let owned = group
            .owned
            .iter()
            .zip(&gpu.meshes)
            .zip(&gpu.materials)
            .map(|((o, &id), &material)| (material, id, o.instances.as_slice()));
        for (material, mesh_id, batch) in group.batches.iter().chain(owned) {
            let Some(mesh) = self.mesh(backend, mesh_id).filter(|m| !m.skinned) else {
                continue;
            };
            let blends = self.material(material).1.alpha == Alpha::Blend;
            for winding in [Winding::Kept, Winding::Mirrored] {
                // Its instances in runs of neighbours, along a Morton curve
                // through their boxes: each run culled, hidden and drawn at
                // a level of its own.
                let mut placed: Vec<(u32, SceneInstance, Aabb)> = batch
                    .iter()
                    .filter(|i| Winding::of(i) == winding)
                    .map(|i| {
                        // A group with a reach fades out up to it, but for
                        // an instance that fades nearer of its own.
                        let mut instance = *i;
                        if group.reach.is_finite() && instance.motion[3] <= 0.0 {
                            instance.motion[3] = group.reach;
                        }
                        for (row, by) in instance.rows.iter_mut().zip(by) {
                            row[3] += by;
                        }
                        (0, instance, mesh.bounds.placed(&instance))
                    })
                    .collect();
                if placed.is_empty() {
                    continue;
                }
                let (lo, hi) = placed.iter().fold(
                    ([f32::MAX; 3], [f32::MIN; 3]),
                    |(lo, hi), (_, _, (c, _))| {
                        (
                            core::array::from_fn(|k| lo[k].min(c[k])),
                            core::array::from_fn(|k| hi[k].max(c[k])),
                        )
                    },
                );
                for (key, _, (c, _)) in &mut placed {
                    *key = morton(core::array::from_fn(|k| {
                        let span = hi[k] - lo[k];
                        if span > 0.0 {
                            ((c[k] - lo[k]) / span * 1023.0) as u32
                        } else {
                            0
                        }
                    }));
                }
                placed.sort_by_key(|p| p.0);
                let run_of = if mesh.lods == NO_LODS {
                    GROUP_RUN
                } else {
                    LEVELED_RUN
                };
                for chunk in placed.chunks(run_of) {
                    let mut run: Option<GroupRun> = None;
                    for (_, instance, placed) in chunk {
                        let at = bytes.len();
                        bytes.resize(at + SceneInstance::SIZE, 0);
                        instance.write_to(&mut bytes[at..]);
                        let r = run.get_or_insert(GroupRun {
                            material,
                            mesh: mesh_id,
                            winding,
                            first,
                            count: 0,
                            centre: placed.0,
                            half: placed.1,
                            scale: 0.0,
                            moves: false,
                            whole: Reach::NONE,
                            parts: (0, 0),
                            sorted: blends.then_some(sorted.len() as u32),
                        });
                        (r.centre, r.half) = union((r.centre, r.half), *placed);
                        if blends {
                            sorted.push(*placed);
                        }
                        r.count += 1;
                        r.scale = r.scale.max(largest_scale(&instance.rows));
                        r.moves |= moved(instance);
                        first += 1;
                    }
                    if let Some(mut r) = run {
                        let reach = |centre, of: &[(u32, SceneInstance, Aabb)]| {
                            of.iter().fold(Reach::NONE, |r, (_, instance, _)| {
                                r.and(Reach::of(instance, centre))
                            })
                        };
                        r.whole = reach(r.centre, chunk);
                        if chunk.len() > GROUP_PART {
                            let from = parts.len() as u32;
                            parts.extend(chunk.chunks(GROUP_PART).map(|part| {
                                let (centre, _) = part[1..]
                                    .iter()
                                    .fold(part[0].2, |b, (_, _, placed)| union(b, *placed));
                                GroupPart {
                                    count: part.len() as u32,
                                    centre,
                                    whole: reach(centre, part),
                                }
                            }));
                            r.parts = (from, parts.len() as u32);
                        }
                        boxed = Some(match boxed {
                            Some(b) => union(b, (r.centre, r.half)),
                            None => (r.centre, r.half),
                        });
                        runs.push(r);
                    }
                }
            }
        }
        let buffer = (!bytes.is_empty()).then(|| {
            let buffer = backend.create_buffer(&BufferDesc {
                size: bytes.len(),
                usage: BufferUsage::INSTANCE | BufferUsage::STORAGE | BufferUsage::CPU_WRITE,
                label: "scene-group",
            });
            backend.write_buffer(buffer, 0, &bytes);
            self.stats.uploaded += bytes.len() as u64;
            buffer
        });
        if let Some(old) = core::mem::replace(&mut gpu.buffer, buffer) {
            backend.destroy_buffer(old);
        }
        (gpu.centre, gpu.half) = boxed.unwrap_or(([0.0; 3], [0.0; 3]));
        gpu.runs = runs;
        gpu.parts = parts;
        gpu.sorted = sorted;
    }

    /// Holds the groups `frame` names for slot `i`, uploading the new ones
    /// within the upload budget, and lets go of the slot's hold on the
    /// others; their places in `retained`, in the frame's order, go to
    /// `held`. A new group past the budget is held back, its stand-in held
    /// in its place; whether one was.
    fn hold_groups<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        i: u32,
        frame: &SceneFrame,
        held: &mut Vec<(u32, Dither)>,
    ) -> bool {
        for h in &mut self.retained {
            h.slots.retain(|&s| s != i);
        }
        held.clear();
        let mut waiting = false;
        for (group, dither, by) in frame.moved_groups() {
            let by = by.to_array();
            let group = if self.retained_at.contains_key(&group.key)
                || self.settled
                || self.spent == 0
                || self.spent + group.bytes() <= self.upload_budget.0
            {
                group
            } else {
                waiting = true;
                self.stats.groups_waiting += 1;
                match &group.stand_in {
                    Some(stand_in) => stand_in,
                    None => continue,
                }
            };
            let at = match self.retained_at.get(&group.key) {
                Some(&at) => at,
                None => {
                    self.spent += group.bytes();
                    let gpu = self.upload_group(backend, group, by);
                    self.retained.push(Held {
                        group: group.clone(),
                        gpu,
                        slots: Vec::new(),
                        moved: by,
                    });
                    let at = self.retained.len() as u32 - 1;
                    self.retained_at.insert(group.key, at);
                    at
                }
            };
            // Moved otherwise than it was laid out: its instances alone
            // laid out again.
            if self.retained[at as usize].moved != by {
                let h = &mut self.retained[at as usize];
                let (group, mut gpu) = (h.group.clone(), core::mem::take(&mut h.gpu));
                self.lay_out(backend, &group, &mut gpu, by);
                let h = &mut self.retained[at as usize];
                (h.gpu, h.moved) = (gpu, by);
                self.stats.groups_moved += 1;
            }
            let h = &mut self.retained[at as usize];
            if !h.slots.contains(&i) {
                h.slots.push(i);
            }
            if !held.contains(&(at, dither)) {
                held.push((at, dither));
            }
        }
        waiting
    }

    /// Frees the groups no slot's latest fill drew.
    fn evict_groups<B: GpuBackend>(&mut self, backend: &mut B) {
        let mut k = 0;
        while k < self.retained.len() {
            if !self.retained[k].slots.is_empty() {
                k += 1;
                continue;
            }
            let gone = self.retained.swap_remove(k);
            self.retained_at.remove(&gone.group.key);
            if let Some(buffer) = gone.gpu.buffer {
                backend.destroy_buffer(buffer);
            }
            for mesh in gone.gpu.meshes {
                self.release_mesh(backend, mesh);
            }
            for (material, texture, lamps) in gone.gpu.lightmaps {
                self.release_material(backend, material);
                backend.destroy_texture(texture);
                if let Some(lamps) = lamps {
                    backend.destroy_texture(lamps);
                }
            }
            if let Some(moved) = self.retained.get(k) {
                self.retained_at.insert(moved.group.key, k as u32);
            }
        }
    }

    /// Holds the body sets `frame` names for slot `i`, writing the pages
    /// changed since they were last uploaded, and lets go of the slot's
    /// hold on the others; their places in `bodies`, in the frame's order,
    /// go to `held`.
    fn hold_bodies<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        i: u32,
        frame: &SceneFrame,
        held: &mut Vec<u32>,
    ) {
        for h in &mut self.bodies {
            h.slots.retain(|&s| s != i);
        }
        held.clear();
        for set in frame.bodies() {
            let at = match self.bodies_at.get(&set.key) {
                Some(&at) => at,
                None => {
                    self.bodies.push(HeldBodies {
                        key: set.key,
                        version: 0,
                        buckets: Vec::new(),
                        slots: Vec::new(),
                    });
                    let at = self.bodies.len() as u32 - 1;
                    self.bodies_at.insert(set.key, at);
                    at
                }
            };
            self.box_bodies(backend, at as usize, set);
            let h = &mut self.bodies[at as usize];
            if !h.slots.contains(&i) {
                h.slots.push(i);
            }
            held.push(at);
        }
    }

    /// Boxes the pages of `set` changed since the lane's copy at `at` was
    /// boxed, and grows each bucket's buffer to hold its rows.
    fn box_bodies<B: GpuBackend>(&mut self, backend: &mut B, at: usize, set: &BodySet) {
        if self.bodies[at].version == set.version {
            return;
        }
        let mut done = true;
        for (b, bucket) in set.buckets.iter().enumerate() {
            if self.bodies[at].buckets.len() <= b {
                self.bodies[at].buckets.push(GpuBucket::default());
            }
            if self.bodies[at].buckets[b].version == bucket.version {
                continue;
            }
            let Some(mesh) = self.mesh(backend, bucket.mesh).filter(|m| !m.skinned) else {
                // Drawn once its mesh is.
                done = false;
                continue;
            };
            let gpu = &mut self.bodies[at].buckets[b];
            let len = bucket.len as usize;
            let pages = len.div_ceil(BODY_PAGE);
            gpu.pages.resize(pages, GpuPage::default());
            gpu.version = bucket.version;
            let need = pages * BODY_PAGE * SceneInstance::SIZE;
            let capacity = gpu.buffer.map_or(0, |(_, capacity)| capacity);
            // Grown to hold its rows, and shrunk once they take a quarter
            // of it, so a bucket that held a crowd once does not keep it.
            if need > capacity || (need > 0 && need * 4 <= capacity) {
                if let Some((buffer, _)) = gpu.buffer {
                    backend.destroy_buffer(buffer);
                }
                let capacity = need.next_power_of_two();
                let buffer = backend.create_buffer(&BufferDesc {
                    size: capacity,
                    // A kernel may cull its rows.
                    usage: BufferUsage::INSTANCE | BufferUsage::STORAGE | BufferUsage::CPU_WRITE,
                    label: "scene-bodies",
                });
                gpu.buffer = Some((buffer, capacity));
                // A new buffer holds nothing yet.
                for page in &mut gpu.pages {
                    page.uploaded = 0;
                }
            }
            for (p, page) in gpu.pages.iter_mut().enumerate() {
                let version = bucket.pages[p].version;
                if page.boxed == version {
                    continue;
                }
                let rows = &bucket.pages[p].rows[..(len - p * BODY_PAGE).min(BODY_PAGE)];
                let mut boxed: Option<([f32; 3], [f32; 3])> = None;
                page.moves = false;
                page.scale = 0.0;
                page.whole = true;
                for instance in rows {
                    page.whole &= drawn_whole(instance);
                    page.scale = page.scale.max(largest_scale(&instance.rows));
                    let (centre, half) = mesh.bounds.placed(instance);
                    let back = core::array::from_fn(|k| centre[k] - instance.motion[k]);
                    let both = union((centre, half), (back, half));
                    boxed = Some(boxed.map_or(both, |b| union(b, both)));
                    page.moves |= moved(instance);
                }
                (page.centre, page.half) = boxed.unwrap_or(([0.0; 3], [0.0; 3]));
                page.boxed = version;
            }
        }
        // Buckets a cleared set no longer has.
        let held = &mut self.bodies[at];
        for gone in held
            .buckets
            .drain(set.buckets.len().min(held.buckets.len())..)
        {
            if let Some((buffer, _)) = gone.buffer {
                backend.destroy_buffer(buffer);
            }
        }
        if done {
            held.version = set.version;
        }
    }

    /// Writes the stale pages of the runs `runs` names, neighbouring pages
    /// in one write.
    fn write_bodies<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        frame: &SceneFrame,
        held: &[u32],
        runs: &[BodyPages],
    ) {
        let mut bytes = core::mem::take(&mut self.body_bytes);
        for r in runs {
            let Some(set) = frame.bodies().nth(r.set as usize) else {
                continue;
            };
            let bucket = &set.buckets[r.bucket as usize];
            let len = bucket.len as usize;
            let gpu = &mut self.bodies[held[r.set as usize] as usize].buckets[r.bucket as usize];
            let Some((buffer, _)) = gpu.buffer else {
                continue;
            };
            let (mut p, end) = (r.pages.0 as usize, r.pages.1 as usize);
            while p < end {
                if gpu.pages[p].uploaded == bucket.pages[p].version {
                    p += 1;
                    continue;
                }
                let start = p;
                bytes.clear();
                while p < end && gpu.pages[p].uploaded != bucket.pages[p].version {
                    let rows = &bucket.pages[p].rows[..(len - p * BODY_PAGE).min(BODY_PAGE)];
                    for instance in rows {
                        let at = bytes.len();
                        bytes.resize(at + SceneInstance::SIZE, 0);
                        instance.write_to(&mut bytes[at..]);
                    }
                    gpu.pages[p].uploaded = bucket.pages[p].version;
                    p += 1;
                }
                backend.write_buffer(buffer, start * BODY_PAGE * SceneInstance::SIZE, &bytes);
                self.stats.uploaded += bytes.len() as u64;
            }
        }
        self.body_bytes = bytes;
    }

    /// Frees the body sets no slot's latest fill drew.
    fn evict_bodies<B: GpuBackend>(&mut self, backend: &mut B) {
        let mut k = 0;
        while k < self.bodies.len() {
            if !self.bodies[k].slots.is_empty() {
                k += 1;
                continue;
            }
            let gone = self.bodies.swap_remove(k);
            self.bodies_at.remove(&gone.key);
            for bucket in gone.buckets {
                if let Some((buffer, _)) = bucket.buffer {
                    backend.destroy_buffer(buffer);
                }
            }
            if let Some(moved) = self.bodies.get(k) {
                self.bodies_at.insert(moved.key, k as u32);
            }
        }
    }

    /// Upload a mesh of `vertices` and triangle `indices`.
    pub(crate) fn create_mesh<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        vertices: &[SceneVertex],
        indices: &[u32],
    ) -> MeshId {
        let mut bytes = vec![0u8; vertices.len() * SceneVertex::SIZE];
        for (v, out) in vertices
            .iter()
            .zip(bytes.as_chunks_mut::<{ SceneVertex::SIZE }>().0)
        {
            v.write_to(out);
        }
        let bounds = Bounds::around(vertices.iter().map(|v| v.position));
        let id = self.add_mesh(backend, &bytes, vertices.len(), bounds, indices, None);
        if let Some(Some(mesh)) = self.meshes.get_mut(id.index()) {
            mesh.faceted = faceted(vertices, indices);
        }
        self.cluster(backend, id, vertices, indices);
        self.own_occluder(id, vertices, indices);
        id
    }

    /// Still mesh `id`'s occluder, its own triangles where it has few.
    fn own_occluder(&mut self, id: MeshId, vertices: &[SceneVertex], indices: &[u32]) {
        let occluder = (indices.len() / 3 <= OCCLUDER_TRIANGLES)
            .then(|| {
                let positions: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
                Occluder::new(&positions, indices, false)
            })
            .flatten();
        self.set_occluder(id, occluder);
    }

    /// Sets mesh `id`'s occluder.
    fn set_occluder(&mut self, id: MeshId, occluder: Option<Occluder>) {
        let i = id.index();
        if self.occluders.len() <= i {
            self.occluders.resize_with(i + 1, || None);
        }
        self.occluders[i] = occluder.map(Box::new);
    }

    /// Has still mesh `mesh` occlude by triangle `indices` over `positions`
    /// in its place, which must lie inside it: a few triangles standing in
    /// for a large mesh's many; `None` to occlude by nothing. `false`, and
    /// nothing changed, for a mesh not uploaded or skinned, or
    /// triangles without one or with an index past the positions.
    pub(crate) fn set_mesh_occluder(
        &mut self,
        mesh: MeshId,
        occluder: Option<(&[[f32; 3]], &[u32])>,
    ) -> bool {
        if !matches!(self.meshes.get(mesh.index()), Some(Some(m)) if !m.skinned) {
            return false;
        }
        match occluder {
            Some((positions, indices)) => match Occluder::new(positions, indices, true) {
                Some(o) => self.set_occluder(mesh, Some(o)),
                None => return false,
            },
            None => self.set_occluder(mesh, None),
        }
        true
    }

    /// Draws `frame`'s largest opaque instances that occlude into `map`,
    /// the view's through `view_proj` over `used` pixels; whether any.
    fn occlude<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        frame: &SceneFrame,
        frustum: &Frustum,
        view_proj: &super::Mat4,
        used: [u32; 2],
        map: &mut OcclusionMap,
    ) -> bool {
        map.begin(view_proj, used);
        let camera = &frame.camera;
        let (_, _, forward) = camera.basis();
        let least = used[1] as f32 * OCCLUDER_SHARE;
        for (material, mesh_id, batch) in frame.batches() {
            let Some(mesh) = self.mesh(backend, mesh_id).filter(|m| !m.skinned) else {
                continue;
            };
            let (_, gpu) = self.material(material);
            if !gpu.occludes() || !matches!(self.occluders.get(mesh_id.index()), Some(Some(_))) {
                continue;
            }
            for instance in batch {
                if instance.motion[3] > 0.0 || instance.color[3] < 1.0 {
                    continue;
                }
                let (centre, half) = mesh.bounds.placed(instance);
                if !frustum.sees(centre, half) {
                    continue;
                }
                let r = (half[0] * half[0] + half[1] * half[1] + half[2] * half[2]).sqrt();
                let c = super::vec3(centre[0], centre[1], centre[2]);
                let depth = ((c - camera.eye).dot(forward) - r).max(camera.near);
                let size = 2.0 * r / camera.pixel_at(depth, used[1]).max(1e-9);
                if size < least {
                    continue;
                }
                let faces = if gpu.double_sided {
                    Faces::Both
                } else if instance.mirrors() {
                    Faces::Back
                } else {
                    Faces::Front
                };
                // Where the frame draws it, back along its motion.
                let mut rows = instance.rows;
                for (k, row) in rows.iter_mut().enumerate() {
                    row[3] -= instance.motion[k] * frame.lag;
                }
                map.offer(Offer {
                    size,
                    centre,
                    half,
                    mesh: mesh_id.index() as u32,
                    rows,
                    faces,
                });
            }
        }
        let occluders = &self.occluders;
        map.draw_offers(|mesh| occluders.get(mesh as usize).and_then(Option::as_deref));
        map.finish();
        map.occluders() > 0
    }

    /// Gives still mesh `mesh` simpler `levels`, each triangle indices
    /// into its vertices and how far (in its units) its surface strays from
    /// the mesh's; replacing any it had, none for `&[]`. `false`, and
    /// nothing changed, for a built-in shape, a mesh not uploaded or
    /// skinned, or a level without a triangle or with an index past its
    /// vertices.
    pub(crate) fn set_mesh_lods<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        mesh: MeshId,
        levels: &[(&[u32], f32)],
    ) -> bool {
        let Some(Some(base)) = self.meshes.get(mesh.index()).copied() else {
            return false;
        };
        if mesh.index() < Shape::ALL.len()
            || base.skinned
            || base.shares
            || levels.iter().any(|(indices, error)| {
                indices.len() < 3
                    || indices.len() % 3 != 0
                    || !error.is_finite()
                    || indices.iter().any(|&i| i >= base.vertex_count)
            })
        {
            return false;
        }
        if base.lods != NO_LODS {
            for (level, _) in core::mem::take(&mut self.lods[base.lods as usize].levels) {
                self.release_mesh(backend, level);
            }
            self.relink(base.lods);
        }
        if levels.is_empty() {
            return true;
        }
        let mut made: Vec<(MeshId, f32)> = Vec::with_capacity(levels.len());
        for &(indices, error) in levels {
            let bytes: Vec<u8> = match base.format {
                IndexFormat::U16 => indices
                    .iter()
                    .flat_map(|&i| (i as u16).to_le_bytes())
                    .collect(),
                _ => indices.iter().flat_map(|&i| i.to_le_bytes()).collect(),
            };
            let buffer = backend.create_buffer(&BufferDesc {
                size: bytes.len().max(4),
                usage: BufferUsage::INDEX | BufferUsage::CPU_WRITE,
                label: "scene-mesh-lod",
            });
            backend.write_buffer(buffer, 0, &bytes);
            let level = GpuMesh {
                indices: buffer,
                count: indices.len() as u32,
                // A coarser level's triangles may join vertices of other faces.
                faceted: false,
                clusters: None,
                lods: NO_LODS,
                shares: true,
                paints: None,
                ..base
            };
            let id = match self.free.pop() {
                Some(id) => id,
                None => {
                    let id = self.meshes.len().max(Shape::ALL.len()) as u32;
                    self.meshes.resize(id as usize + 1, None);
                    id
                }
            };
            self.meshes[id as usize] = Some(level);
            if let Some(o) = self.occluders.get_mut(id as usize) {
                *o = None;
            }
            made.push((MeshId::new(id), error.max(0.0)));
        }
        made.sort_by(|a, b| a.1.total_cmp(&b.1));
        let at = if base.lods != NO_LODS {
            base.lods
        } else {
            self.lods.push(Lods::default());
            self.lods.len() as u32 - 1
        };
        self.lods[at as usize].levels = made;
        self.relink(at);
        if let Some(Some(m)) = self.meshes.get_mut(mesh.index()) {
            m.lods = at;
        }
        true
    }

    /// Mesh `mesh`'s levels' chain made again: its levels, then its
    /// impostor where it still is one.
    fn relink(&mut self, at: u32) {
        let lods = &self.lods[at as usize];
        let mut chain = lods.levels.clone();
        let impostor = lods.impostor.and_then(|id| {
            let m = self.meshes.get(id.index()).copied().flatten()?;
            Some((id, m.paints?.1))
        });
        chain.extend(impostor);
        self.lods[at as usize].chain = chain;
    }

    /// Mark mesh `mesh` an impostor's quad, drawn in `material`, its
    /// pictures straying by `error` from the mesh they were baked from.
    pub(crate) fn paint_mesh(&mut self, mesh: MeshId, material: MaterialId, error: f32) {
        if let Some(Some(m)) = self.meshes.get_mut(mesh.index()) {
            m.paints = Some((material, error));
        }
    }

    /// Draw `mesh` by `impostor` (an impostor's quad) past its levels,
    /// where its pictures' error is within the frame's pixels; `None` to
    /// stop. Whether it took it.
    pub(crate) fn set_mesh_impostor(&mut self, mesh: MeshId, impostor: Option<MeshId>) -> bool {
        let Some(Some(base)) = self.meshes.get(mesh.index()).copied() else {
            return false;
        };
        if mesh.index() < Shape::ALL.len() || base.skinned || base.shares || base.paints.is_some() {
            return false;
        }
        if let Some(id) = impostor
            && self
                .meshes
                .get(id.index())
                .copied()
                .flatten()
                .is_none_or(|m| m.paints.is_none())
        {
            return false;
        }
        let at = if base.lods != NO_LODS {
            base.lods
        } else {
            self.lods.push(Lods::default());
            let at = self.lods.len() as u32 - 1;
            if let Some(Some(m)) = self.meshes.get_mut(mesh.index()) {
                m.lods = at;
            }
            at
        };
        self.lods[at as usize].impostor = impostor;
        self.relink(at);
        true
    }

    /// What level `level` of a mesh is drawn in where it is an impostor's
    /// quad: its own material, and the quad.
    fn painted(&self, level: MeshId) -> Option<(MaterialId, GpuMaterial, GpuMesh)> {
        let m = self.meshes.get(level.index()).copied().flatten()?;
        let (paint, _) = m.paints?;
        let (id, gpu) = self.material(paint);
        Some((id, gpu, m))
    }

    /// The level of `mesh` (`mesh_id`) to draw instances of it scaled by
    /// `scale` at most within the world box `(centre, half)` by: the
    /// coarsest whose error is within the view's pixels at the box's
    /// nearest, the mesh itself where it has none or the view takes none.
    fn level_at(
        &self,
        mesh_id: MeshId,
        mesh: &GpuMesh,
        scale: f32,
        placed: ([f32; 3], [f32; 3]),
        view: &LodView,
    ) -> MeshId {
        self.level_blend(mesh_id, mesh, scale, placed, view).0
    }

    /// As [`SceneLane::level_at`], and where the next coarser level is within
    /// [`LEVEL_BAND`] of the view's pixels, it and how many of the 16
    /// dither thresholds it takes (`1..16`), more the nearer it is to
    /// them: the two drawn crossfading, each with the thresholds the other
    /// drops.
    fn level_blend(
        &self,
        mesh_id: MeshId,
        mesh: &GpuMesh,
        scale: f32,
        (centre, half): ([f32; 3], [f32; 3]),
        view: &LodView,
    ) -> (MeshId, Option<(MeshId, u32)>) {
        if mesh.lods == NO_LODS || view.pixels <= 0.0 {
            return (mesh_id, None);
        }
        let levels = &self.lods[mesh.lods as usize].chain;
        let reach = (half[0] * half[0] + half[1] * half[1] + half[2] * half[2]).sqrt();
        let along = (0..3)
            .map(|k| (centre[k] - view.eye[k]) * view.forward[k])
            .sum::<f32>();
        let pixel = view.flat + view.per_depth * (along - reach).max(view.near);
        // The most error in its own units its picture allows.
        let allowed = view.pixels * pixel / scale.max(1e-12);
        let at = levels.iter().rposition(|&(_, error)| error <= allowed);
        let level = at.map_or(mesh_id, |k| levels[k].0);
        let Some(&(next, error)) = levels.get(at.map_or(0, |k| k + 1)) else {
            return (level, None);
        };
        if allowed.is_nan() || allowed <= 0.0 || error >= allowed * (1.0 + LEVEL_BAND) {
            return (level, None);
        }
        let share = 1.0 - (error / allowed - 1.0) / LEVEL_BAND;
        match (share * 16.0).round() as u32 {
            0 => (level, None),
            16.. => (next, None),
            q => (level, Some((next, q))),
        }
    }

    /// Cut still mesh `id` into clusters on the device, when it is large
    /// enough to be culled by them and the backend culls on the GPU; one
    /// that cannot never pays for them.
    fn cluster<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        id: MeshId,
        vertices: &[SceneVertex],
        indices: &[u32],
    ) {
        if indices.len() / 3 < CLUSTER_MESH_TRIANGLES || self.cull_kernels(backend).is_none() {
            return;
        }
        let positions: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
        let clusters = super::cull::clusters(&positions, indices);
        let bytes: Vec<u8> = clusters
            .words
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        let buffer = backend.create_buffer(&BufferDesc {
            size: bytes.len(),
            usage: BufferUsage::STORAGE | BufferUsage::CPU_WRITE,
            label: "scene-mesh-clusters",
        });
        backend.write_buffer(buffer, 0, &bytes);
        if let Some(Some(mesh)) = self.meshes.get_mut(id.index()) {
            mesh.clusters = Some((buffer, clusters.count));
        }
    }

    /// Upload a mesh of `vertices`, each with its extra in `extras` (the
    /// default past them), and triangle `indices`.
    pub(crate) fn create_mesh_extra<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        vertices: &[SceneVertex],
        extras: &[VertexExtra],
        indices: &[u32],
    ) -> MeshId {
        const SIZE: usize = SceneVertex::SIZE + VertexExtra::SIZE;
        let mut bytes = vec![0u8; vertices.len() * SIZE];
        for (i, (v, out)) in vertices
            .iter()
            .zip(bytes.as_chunks_mut::<SIZE>().0)
            .enumerate()
        {
            v.write_to(out);
            let extra = extras.get(i).copied().unwrap_or_default();
            extra.write_to(&mut out[SceneVertex::SIZE..]);
        }
        let bounds = Bounds::around(vertices.iter().map(|v| v.position));
        let id = self.add_mesh(backend, &bytes, vertices.len(), bounds, indices, None);
        self.mark_extra(id);
        self.cluster(backend, id, vertices, indices);
        self.own_occluder(id, vertices, indices);
        id
    }

    /// Upload a skinned mesh of `vertices` in their bind pose and triangle
    /// `indices`.
    pub(crate) fn create_skinned_mesh<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        vertices: &[SkinnedVertex],
        indices: &[u32],
    ) -> MeshId {
        let mut bytes = vec![0u8; vertices.len() * SkinnedVertex::SIZE];
        for (v, out) in vertices
            .iter()
            .zip(bytes.as_chunks_mut::<{ SkinnedVertex::SIZE }>().0)
        {
            v.write_to(out);
        }
        let bounds = Bounds::around(vertices.iter().map(|v| v.position));
        let joints = used_joints(vertices);
        self.add_mesh(
            backend,
            &bytes,
            vertices.len(),
            bounds,
            indices,
            Some(joints),
        )
    }

    /// Upload a skinned mesh of `vertices` in their bind pose, each with its
    /// extra in `extras` (the default past them), and triangle `indices`.
    pub(crate) fn create_skinned_mesh_extra<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        vertices: &[SkinnedVertex],
        extras: &[VertexExtra],
        indices: &[u32],
    ) -> MeshId {
        const SIZE: usize = SkinnedVertex::SIZE + VertexExtra::SIZE;
        let mut bytes = vec![0u8; vertices.len() * SIZE];
        for (i, (v, out)) in vertices
            .iter()
            .zip(bytes.as_chunks_mut::<SIZE>().0)
            .enumerate()
        {
            v.write_to(out);
            let extra = extras.get(i).copied().unwrap_or_default();
            extra.write_to(&mut out[SkinnedVertex::SIZE..]);
        }
        let bounds = Bounds::around(vertices.iter().map(|v| v.position));
        let joints = used_joints(vertices);
        let id = self.add_mesh(
            backend,
            &bytes,
            vertices.len(),
            bounds,
            indices,
            Some(joints),
        );
        self.mark_extra(id);
        id
    }

    /// Mark uploaded mesh `id` as carrying vertex extras.
    fn mark_extra(&mut self, id: MeshId) {
        if let Some(Some(mesh)) = self.meshes.get_mut(id.index()) {
            mesh.extra = true;
        }
    }

    /// Upload a mesh of `count` vertices `vertex_bytes` inside `bounds`,
    /// skinned when the joints its vertices follow are given.
    fn add_mesh<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        vertex_bytes: &[u8],
        count: usize,
        bounds: Bounds,
        indices: &[u32],
        joints: Option<[u64; MAX_JOINTS / 64]>,
    ) -> MeshId {
        let narrow = count <= usize::from(u16::MAX) + 1;
        let index_bytes: Vec<u8> = if narrow {
            indices
                .iter()
                .flat_map(|&i| (i as u16).to_le_bytes())
                .collect()
        } else {
            indices.iter().flat_map(|&i| i.to_le_bytes()).collect()
        };
        let format = if narrow {
            IndexFormat::U16
        } else {
            IndexFormat::U32
        };
        let mut mesh = upload(backend, vertex_bytes, &index_bytes, format, indices.len());
        mesh.bounds = bounds;
        mesh.vertex_count = count as u32;
        mesh.skinned = joints.is_some();
        mesh.joints = joints.unwrap_or_default();
        let id = match self.free.pop() {
            Some(id) => id,
            None => {
                let id = self.meshes.len().max(Shape::ALL.len()) as u32;
                self.meshes.resize(id as usize + 1, None);
                id
            }
        };
        self.meshes[id as usize] = Some(mesh);
        MeshId::new(id)
    }

    /// Destroy an uploaded mesh; a built-in shape stays.
    pub(crate) fn release_mesh<B: GpuBackend>(&mut self, backend: &mut B, mesh: MeshId) {
        if mesh.index() < Shape::ALL.len() {
            return;
        }
        if let Some(m) = self.meshes.get_mut(mesh.index()).and_then(Option::take) {
            if !m.shares {
                backend.destroy_buffer(m.vertices);
            }
            backend.destroy_buffer(m.indices);
            if m.lods != NO_LODS {
                for (level, _) in core::mem::take(&mut self.lods[m.lods as usize].levels) {
                    self.release_mesh(backend, level);
                }
                // Its impostor is the caller's.
                self.lods[m.lods as usize].impostor = None;
                self.lods[m.lods as usize].chain.clear();
            }
            // An impostor no mesh is drawn by any more.
            if m.paints.is_some() {
                for at in 0..self.lods.len() {
                    if self.lods[at].impostor == Some(mesh) {
                        self.lods[at].impostor = None;
                        self.relink(at as u32);
                    }
                }
            }
            if let Some((clusters, _)) = m.clusters {
                backend.destroy_buffer(clusters);
            }
            if let Some(o) = self.occluders.get_mut(mesh.index()) {
                *o = None;
            }
            self.free.push(mesh.0);
        }
    }

    /// The lane's shared resources, made on first use.
    fn shared<B: GpuBackend>(&mut self, backend: &mut B) -> Shared {
        if let Some(shared) = self.shared {
            return shared;
        }
        let white = backend.create_texture(&TextureDesc {
            width: 1,
            height: 1,
            format: TextureFormat::Rgba8Unorm,
            render_target: false,
            label: "scene-white",
        });
        backend.write_texture(white, 0, 0, 1, 1, &[255; 4]);
        let spare = backend.create_buffer(&BufferDesc {
            size: 16,
            usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
            label: "scene-spare-uniforms",
        });
        backend.write_buffer(spare, 0, &[0; 16]);
        let linear = backend.create_sampler(&SamplerDesc::LINEAR_CLAMP);
        let point = backend.create_sampler(&SamplerDesc {
            filter: FilterMode::Nearest,
            address: AddressMode::ClampToEdge,
        });
        let corner = |x: f32, y: f32| SceneVertex {
            position: [x, y, 0.0],
            ..SceneVertex::default()
        };
        let mut vertex_bytes = [0u8; SceneVertex::SIZE * 3];
        for (v, out) in [corner(-1.0, -1.0), corner(3.0, -1.0), corner(-1.0, 3.0)]
            .iter()
            .zip(vertex_bytes.as_chunks_mut::<{ SceneVertex::SIZE }>().0)
        {
            v.write_to(out);
        }
        // Padded to whole words, as every device writes buffers.
        let index_bytes: Vec<u8> = [0u16, 1, 2, 0]
            .iter()
            .flat_map(|i| i.to_le_bytes())
            .collect();
        let screen = upload(backend, &vertex_bytes, &index_bytes, IndexFormat::U16, 3);
        let shared = Shared {
            white,
            spare,
            linear,
            point,
            screen,
        };
        self.shared = Some(shared);
        shared
    }

    /// The sampler `desc` describes, made once.
    pub(crate) fn sampler<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        desc: SamplerDesc,
    ) -> SamplerId {
        if let Some(&(_, id)) = self.samplers.iter().find(|(d, _)| *d == desc) {
            return id;
        }
        let id = backend.create_sampler(&desc);
        self.samplers.push((desc, id));
        id
    }

    /// Make a material of `uniforms` sampling `maps` (base color,
    /// metallic-roughness, normal, occlusion, emission; `None` reads white)
    /// through `sampler`.
    pub(crate) fn create_material<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        uniforms: &MaterialUniforms,
        maps: [Option<TextureId>; 5],
        sampler: SamplerDesc,
    ) -> MaterialId {
        self.built_in(backend);
        let id = match self.free_materials.pop() {
            Some(id) => id,
            None => {
                let id = self.materials.len().max(MaterialId::BUILT_IN as usize) as u32;
                self.materials.resize(id as usize + 1, None);
                id
            }
        };
        let material = self.material_on_device(backend, uniforms, maps, sampler);
        self.materials[id as usize] = Some(material);
        MaterialId(id)
    }

    /// Make a material as [`create_material`](Self::create_material) does
    /// that owns `maps`: they are destroyed with it.
    pub(crate) fn create_material_owning<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        uniforms: &MaterialUniforms,
        maps: [Option<TextureId>; 5],
        sampler: SamplerDesc,
    ) -> MaterialId {
        let id = self.create_material(backend, uniforms, maps, sampler);
        if let Some(Some(m)) = self.materials.get_mut(id.index()) {
            m.owns_maps = true;
        }
        id
    }

    /// Have material `id` drawn as a decal.
    pub(crate) fn mark_decal(&mut self, id: MaterialId) {
        if let Some(Some(m)) = self.materials.get_mut(id.index()) {
            m.decal = true;
        }
    }

    /// Make a material of particles `uniforms`, placed by `look`, its
    /// flipbook `flipbook` its own, sampled by `sampler`.
    pub(crate) fn create_particles<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        uniforms: &ParticleUniforms,
        look: ParticleLook,
        flipbook: Option<TextureId>,
        sampler: SamplerDesc,
    ) -> MaterialId {
        self.built_in(backend);
        let id = match self.free_materials.pop() {
            Some(id) => id,
            None => {
                let id = self.materials.len().max(MaterialId::BUILT_IN as usize) as u32;
                self.materials.resize(id as usize + 1, None);
                id
            }
        };
        let buffer = backend.create_buffer(&BufferDesc {
            size: ParticleUniforms::SIZE,
            usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
            label: "scene-particles",
        });
        let mut bytes = [0u8; ParticleUniforms::SIZE];
        uniforms.write_to(&mut bytes);
        backend.write_buffer(buffer, 0, &bytes);
        self.generation = self.generation.wrapping_add(1);
        let sampler = self.sampler(backend, sampler);
        let held = MaterialUniforms {
            mode: [
                Shading::Sprite as u8 as f32,
                Alpha::Blend as u8 as f32,
                0.5,
                0.0,
            ],
            ..MaterialUniforms::default()
        };
        self.materials[id as usize] = Some(GpuMaterial {
            buffer,
            uniforms: held,
            maps: [flipbook, None, None, None, None],
            sampler,
            alpha: Alpha::Blend,
            glass: false,
            detail: false,
            double_sided: true,
            lit: false,
            plain: false,
            owns_maps: true,
            particles: Some(look),
            decal: false,
            lines: None,
            splats: false,
            hooks: None,
            cuts: false,
            params: [[0.0; 4]; HOOK_PARAMS],
            generation: self.generation,
        });
        MaterialId(id)
    }

    /// Make a material of a cloud of `splats`, drawn by the splat program
    /// where a frame pushes it; `None` for none.
    pub(crate) fn create_splats<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        splats: &[Splat],
        harmonics: Option<&SplatHarmonics>,
    ) -> Option<MaterialId> {
        let cloud = SplatCloud::new(backend, splats, harmonics)?;
        self.built_in(backend);
        let id = match self.free_materials.pop() {
            Some(id) => id,
            None => {
                let id = self.materials.len().max(MaterialId::BUILT_IN as usize) as u32;
                self.materials.resize(id as usize + 1, None);
                id
            }
        };
        let buffer = backend.create_buffer(&BufferDesc {
            size: SplatUniforms::SIZE,
            usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
            label: "scene-splat-cloud",
        });
        self.generation = self.generation.wrapping_add(1);
        let sampler = self.sampler(backend, SamplerDesc::default());
        self.materials[id as usize] = Some(GpuMaterial {
            buffer,
            uniforms: MaterialUniforms {
                mode: [
                    Shading::Sprite as u8 as f32,
                    Alpha::Blend as u8 as f32,
                    0.5,
                    0.0,
                ],
                ..MaterialUniforms::default()
            },
            maps: [None; 5],
            sampler,
            alpha: Alpha::Blend,
            glass: false,
            detail: false,
            double_sided: true,
            lit: false,
            plain: false,
            owns_maps: false,
            particles: None,
            decal: false,
            lines: None,
            splats: true,
            hooks: None,
            cuts: false,
            params: [[0.0; 4]; HOOK_PARAMS],
            generation: self.generation,
        });
        if self.splat_clouds.len() <= id as usize {
            self.splat_clouds.resize_with(id as usize + 1, || None);
        }
        self.splat_clouds[id as usize] = Some(Box::new(cloud));
        Some(MaterialId(id))
    }

    /// `material`'s uniform block, as the programs read it.
    pub(crate) fn uniforms_of(material: &Material) -> MaterialUniforms {
        let c = material.base_color;
        let (alpha, cutoff) = match material.alpha {
            AlphaMode::Opaque => (Alpha::Opaque, 0.5),
            AlphaMode::Mask(cutoff) => (Alpha::Mask, cutoff),
            AlphaMode::Blend => (Alpha::Blend, 0.5),
        };
        let shading = if material.unlit {
            Shading::Unlit
        } else if material.transmission > 0.0 {
            Shading::Glass
        } else {
            Shading::Lit
        };
        let flags = if material.double_sided {
            MATERIAL_DOUBLE_SIDED
        } else {
            0
        } | if material.reveal { MATERIAL_REVEAL } else { 0 }
            | if material.clearcoat > 0.0 && !material.unlit {
                MATERIAL_COAT
            } else {
                0
            }
            | if material.sway.is_some() {
                MATERIAL_SWAY
            } else {
                0
            }
            | if material.sheen.iter().any(|&c| c > 0.0) && !material.unlit {
                MATERIAL_SHEEN
            } else {
                0
            }
            | if material.parallax > 0.0 {
                MATERIAL_PARALLAX
            } else {
                0
            };
        MaterialUniforms {
            base_color: [c.r, c.g, c.b, c.a],
            emissive: [
                material.emissive[0],
                material.emissive[1],
                material.emissive[2],
                1.0 - material.specular.clamp(0.0, 1.0),
            ],
            params: [material.metallic, material.roughness, 1.0, 1.0],
            mode: [
                shading as u8 as f32,
                alpha as u8 as f32,
                cutoff,
                flags as f32,
            ],
            coat: [
                material.clearcoat.clamp(0.0, 1.0),
                material.clearcoat_roughness.clamp(0.0, 1.0),
                material.flakes.clamp(0.0, 1.0),
                material.flake_density.max(0.0),
            ],
            glass: [
                material.transmission.clamp(0.0, 1.0),
                material.ior.max(1.0),
                material.thickness.max(0.0),
                0.0,
            ],
            layers: [1.0; 4],
            terrain: [0.0; 4],
            interior: [[0.0; 4]; 2],
            flow: [[0.0; 4]; 2],
            sway: material.sway.map_or([0.0; 4], |s| s.uniforms()),
            sheen: [
                material.sheen[0].max(0.0),
                material.sheen[1].max(0.0),
                material.sheen[2].max(0.0),
                material.sheen_roughness.clamp(0.0, 1.0),
            ],
            parallax: [material.parallax.max(0.0), 0.0, 0.0, 0.0],
            fade: [0.0; 4],
        }
    }

    fn material_on_device<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        uniforms: &MaterialUniforms,
        maps: [Option<TextureId>; 5],
        sampler: SamplerDesc,
    ) -> GpuMaterial {
        let buffer = backend.create_buffer(&BufferDesc {
            size: MaterialUniforms::SIZE,
            usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
            label: "scene-material",
        });
        let mut uniforms = *uniforms;
        let mut flags = uniforms.flags() & !(0x1f * MATERIAL_UNMAPPED);
        if maps[2].is_none() {
            flags &= !MATERIAL_NORMAL_MAP;
        }
        for (k, map) in maps.iter().enumerate() {
            if map.is_none() {
                flags |= MATERIAL_UNMAPPED << k;
            }
        }
        // A terrain's slots hold its layers and splat map, which it reads
        // its own way: none is read as the map it stands in for.
        if flags & MATERIAL_TERRAIN != 0 {
            flags = (flags | (0x1f * MATERIAL_UNMAPPED)) & !MATERIAL_NORMAL_MAP;
        }
        // A facade's second, third and fifth slots hold its rooms'
        // furniture, curtain and pictures, read their own way.
        if flags & MATERIAL_INTERIOR != 0 {
            flags = (flags | (0b10110 * MATERIAL_UNMAPPED)) & !MATERIAL_NORMAL_MAP;
        }
        // A vertex occlusion map in the occlusion map's slot is read by the
        // vertices.
        if uniforms.parallax[1] > 0.0 {
            flags |= MATERIAL_UNMAPPED << 3;
        }
        uniforms.mode[3] = flags as f32;
        let mut bytes = [0u8; MaterialUniforms::SIZE];
        uniforms.write_to(&mut bytes);
        backend.write_buffer(buffer, 0, &bytes);
        self.generation = self.generation.wrapping_add(1);
        let sprite = uniforms.shading() == Shading::Sprite;
        let glass = uniforms.shading() == Shading::Glass;
        // Glass reads the blurred levels under it through its own sampler,
        // so filters it; its maps keep their mips.
        let sampler = if glass && sampler.filter == FilterMode::Nearest {
            SamplerDesc {
                filter: FilterMode::Linear,
                ..sampler
            }
        } else {
            sampler
        };
        let sampler = self.sampler(backend, sampler);
        GpuMaterial {
            buffer,
            uniforms,
            maps,
            sampler,
            // Glass takes the blended ones' ways: no shadow, drawn apart.
            alpha: if glass {
                Alpha::Blend
            } else {
                uniforms.alpha()
            },
            glass,
            detail: uniforms.flags() & (MATERIAL_SHEEN | MATERIAL_PARALLAX) != 0,
            double_sided: sprite || uniforms.flags() & MATERIAL_DOUBLE_SIDED != 0,
            lit: uniforms.shading() == Shading::Lit || glass,
            plain: uniforms.shading() == Shading::Lit
                && uniforms.alpha() == Alpha::Opaque
                // The lean program reads no vertex colors, so no baked
                // occlusion either, and reveals nothing.
                && uniforms.flags()
                    & (MATERIAL_COAT
                        | MATERIAL_SWAY
                        | MATERIAL_SHEEN
                        | MATERIAL_VERTEX_OCCLUSION
                        | MATERIAL_REVEAL)
                    == 0
                && maps.iter().all(Option::is_none),
            owns_maps: false,
            particles: None,
            decal: false,
            lines: None,
            splats: false,
            hooks: None,
            cuts: false,
            params: [[0.0; 4]; HOOK_PARAMS],
            generation: self.generation,
        }
    }

    /// The built-in materials, made on first use.
    fn built_in<B: GpuBackend>(&mut self, backend: &mut B) {
        if self.materials.first().is_some_and(Option::is_some) {
            return;
        }
        if self.materials.len() < MaterialId::BUILT_IN as usize {
            self.materials.resize(MaterialId::BUILT_IN as usize, None);
        }
        let lit = Self::uniforms_of(&Material::default());
        let mut unlit = lit;
        unlit.mode[0] = Shading::Unlit as u8 as f32;
        let mut sprite = lit;
        sprite.mode[0] = Shading::Sprite as u8 as f32;
        sprite.mode[1] = Alpha::Blend as u8 as f32;
        let mut baked = lit;
        baked.mode[3] = MATERIAL_VERTEX_OCCLUSION as f32;
        let matte = Self::uniforms_of(&Material::MATTE);
        let mut shade = unlit;
        shade.mode[1] = Alpha::Blend as u8 as f32;
        let sampler = SamplerDesc::LINEAR_CLAMP;
        for (id, uniforms) in [
            (MaterialId::LIT, lit),
            (MaterialId::UNLIT, unlit),
            (MaterialId::SPRITE, sprite),
            (MaterialId::BAKED, baked),
            (MaterialId::MATTE, matte),
            (MaterialId::SHADE, shade),
        ] {
            let m = self.material_on_device(backend, &uniforms, [None; 5], sampler);
            self.materials[id.index()] = Some(m);
        }
    }

    /// Destroy a material; a built-in one stays.
    pub(crate) fn release_material<B: GpuBackend>(&mut self, backend: &mut B, id: MaterialId) {
        if id.0 < MaterialId::BUILT_IN {
            return;
        }
        let Some(material) = self.materials.get_mut(id.index()).and_then(Option::take) else {
            return;
        };
        backend.destroy_buffer(material.buffer);
        if let Some(cloud) = self.splat_clouds.get_mut(id.index()).and_then(Option::take) {
            cloud.destroy(backend);
        }
        if material.owns_maps {
            for t in material.maps.into_iter().flatten() {
                backend.destroy_texture(t);
            }
        }
        self.forget_groups(backend, id);
        self.free_materials.push(id.0);
    }

    /// Destroy every bind group of material `id`.
    fn forget_groups<B: GpuBackend>(&mut self, backend: &mut B, id: MaterialId) {
        for slot in self.slots.iter_mut().flatten() {
            if let Some(entry) = slot.groups.get_mut(id.index())
                && let Some((_, group)) = entry.take()
            {
                backend.destroy_bind_group(group);
            }
            if let Some(entry) = slot.glass_groups.get_mut(id.index())
                && let Some((_, _, group)) = entry.take()
            {
                backend.destroy_bind_group(group);
            }
            for entry in &mut slot.glass_skin_groups {
                if let Some((m, _, _, group)) = *entry
                    && m == id
                {
                    backend.destroy_bind_group(group);
                    *entry = None;
                }
            }
            if let Some(entry) = slot.shadow_groups.get_mut(id.index())
                && let Some((_, groups)) = entry.take()
            {
                for group in groups {
                    backend.destroy_bind_group(group);
                }
            }
            for entry in &mut slot.skin_groups {
                if let Some((m, _, group)) = *entry
                    && m == id
                {
                    backend.destroy_bind_group(group);
                    *entry = None;
                }
            }
            for entry in &mut slot.skin_shadow_groups {
                if let Some((m, _, groups)) = *entry
                    && m == id
                {
                    for group in groups {
                        backend.destroy_bind_group(group);
                    }
                    *entry = None;
                }
            }
        }
    }

    /// Have material `id` call `hooks` where its fragments are shaded,
    /// over its parameters `params`; `false` for one drawn by a program of
    /// its own (particles, a decal, lines or glass), which runs none, or
    /// none at all.
    pub(crate) fn hook_material<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        id: MaterialId,
        hooks: &Arc<SurfaceHooks>,
        params: &[[f32; 4]; HOOK_PARAMS],
    ) -> bool {
        let Some(Some(m)) = self.materials.get(id.index()).copied() else {
            return false;
        };
        if m.own_program() || m.glass {
            return false;
        }
        let set = match self
            .hooked
            .iter()
            .position(|h| h.hooks.key() == hooks.key())
        {
            Some(k) => k,
            None => {
                self.hooked.push(HookedPrograms {
                    hooks: Arc::clone(hooks),
                    pipelines: MeshPipelines::default(),
                    depth: [None; 4],
                });
                self.hooked.len() - 1
            }
        };
        let buffer = backend.create_buffer(&BufferDesc {
            size: HOOKED_MATERIAL_SIZE,
            usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
            label: "scene-material-hooked",
        });
        backend.write_buffer(buffer, 0, &hooked_block(&m.uniforms, params));
        backend.destroy_buffer(m.buffer);
        self.forget_groups(backend, id);
        self.generation = self.generation.wrapping_add(1);
        self.materials[id.index()] = Some(GpuMaterial {
            buffer,
            plain: false,
            hooks: Some(set as u16),
            cuts: hooks.has(viso_shader::program::Hook::Clip),
            params: *params,
            generation: self.generation,
            ..m
        });
        true
    }

    /// Set hooked material `id`'s parameters; `false` for one without hooks.
    pub(crate) fn set_hook_params<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        id: MaterialId,
        params: &[[f32; 4]; HOOK_PARAMS],
    ) -> bool {
        match self.materials.get_mut(id.index()) {
            Some(Some(m)) if m.hooks.is_some() => {
                m.params = *params;
                let at = MaterialUniforms::SIZE;
                backend.write_buffer(m.buffer, at, &hooked_block(&m.uniforms, params)[at..]);
                // Its dithered copies' too.
                for d in self.dithered.iter().filter(|d| d.from == id) {
                    if let Some(Some(c)) = self.materials.get(d.id.index()) {
                        backend.write_buffer(
                            c.buffer,
                            at,
                            &hooked_block(&c.uniforms, params)[at..],
                        );
                    }
                }
                true
            }
            _ => false,
        }
    }

    /// The texture of `lut`, a strip of its blue slices side by side, and
    /// its size: uploaded the first fill that names it.
    fn lut<B: GpuBackend>(&mut self, backend: &mut B, lut: &Arc<ColorLut>) -> (TextureId, u32) {
        let fill = self.lut_fill;
        if let Some(e) = self.luts.iter_mut().find(|e| Arc::ptr_eq(&e.table, lut)) {
            e.used = fill;
            return (e.texture, e.size);
        }
        let n = lut.size();
        let texture = backend.create_texture(&TextureDesc {
            width: n * n,
            height: n,
            format: TextureFormat::Rgba8Data,
            render_target: false,
            label: "scene-lut",
        });
        backend.write_texture(texture, 0, 0, n * n, n, &lut.strip());
        self.luts.push(LutEntry {
            table: Arc::clone(lut),
            texture,
            size: n,
            used: fill,
        });
        (texture, n)
    }

    /// `material`'s copy drawn in `dither`'s part of the pixels, or
    /// `after_whole` ([`DitheredMaterial`]), made the first fill that draws
    /// by it (again where the material changed since): `material` itself
    /// for every pixel of every instance.
    fn dithered<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        material: MaterialId,
        (dither, after_whole): (Dither, bool),
        fill: u64,
    ) -> MaterialId {
        if dither == Dither::ALL && !after_whole {
            return material;
        }
        let Some(Some(from)) = self.materials.get(material.index()).copied() else {
            return material;
        };
        if let Some(k) = self
            .dithered
            .iter()
            .position(|d| d.from == material && d.dither == dither && d.after_whole == after_whole)
        {
            if self.dithered[k].generation == from.generation {
                self.dithered[k].used = fill;
                return self.dithered[k].id;
            }
            let stale = self.dithered.swap_remove(k);
            self.release_material(backend, stale.id);
        }
        let mut uniforms = from.uniforms;
        uniforms.fade[0] = dither.band();
        uniforms.fade[1] = if after_whole { 1.0 } else { 0.0 };
        let buffer = match from.hooks {
            Some(_) => {
                let buffer = backend.create_buffer(&BufferDesc {
                    size: HOOKED_MATERIAL_SIZE,
                    usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
                    label: "scene-material-dithered",
                });
                backend.write_buffer(buffer, 0, &hooked_block(&uniforms, &from.params));
                buffer
            }
            None => {
                let buffer = backend.create_buffer(&BufferDesc {
                    size: MaterialUniforms::SIZE,
                    usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
                    label: "scene-material-dithered",
                });
                let mut bytes = [0u8; MaterialUniforms::SIZE];
                uniforms.write_to(&mut bytes);
                backend.write_buffer(buffer, 0, &bytes);
                buffer
            }
        };
        let id = match self.free_materials.pop() {
            Some(id) => id,
            None => {
                let id = self.materials.len().max(MaterialId::BUILT_IN as usize) as u32;
                self.materials.resize(id as usize + 1, None);
                id
            }
        };
        self.generation = self.generation.wrapping_add(1);
        // Never the lean program (it fades nothing), never an occluder.
        self.materials[id as usize] = Some(GpuMaterial {
            buffer,
            uniforms,
            plain: false,
            owns_maps: false,
            generation: self.generation,
            ..from
        });
        let id = MaterialId(id);
        self.dithered.push(DitheredMaterial {
            from: material,
            generation: from.generation,
            dither,
            after_whole,
            id,
            used: fill,
        });
        id
    }

    /// Lets go of the dithered copies no fill has drawn by for a while, and
    /// those of materials gone.
    fn retire_dithered<B: GpuBackend>(&mut self, backend: &mut B, fill: u64) {
        let mut k = 0;
        while k < self.dithered.len() {
            let d = self.dithered[k];
            let alive = matches!(
                self.materials.get(d.from.index()),
                Some(Some(m)) if m.generation == d.generation
            );
            if alive && fill - d.used <= IDLE_DITHERED_FILLS {
                k += 1;
                continue;
            }
            self.dithered.swap_remove(k);
            self.release_material(backend, d.id);
        }
    }

    /// Lets go of the tables no fill has named for a while, and the post
    /// chains that read them.
    fn retire_luts<B: GpuBackend>(&mut self, backend: &mut B) {
        self.lut_fill += 1;
        let fill = self.lut_fill;
        let mut k = 0;
        while k < self.luts.len() {
            if fill - self.luts[k].used <= IDLE_LUT_FILLS {
                k += 1;
                continue;
            }
            let gone = self.luts.swap_remove(k);
            for slot in self.slots.iter_mut().flatten() {
                if slot
                    .post
                    .as_ref()
                    .is_some_and(|c| c.lut == Some(gone.texture))
                {
                    release_post(backend, slot.post.take().expect("checked"));
                }
            }
            backend.destroy_texture(gone.texture);
        }
    }

    /// The mesh `id` on the device: a built-in shape is generated and
    /// uploaded the first time it is drawn.
    fn mesh<B: GpuBackend>(&mut self, backend: &mut B, id: MeshId) -> Option<GpuMesh> {
        if let Some(Some(mesh)) = self.meshes.get(id.index()) {
            return Some(*mesh);
        }
        let shape = *Shape::ALL.get(id.index())?;
        let (vertices, indices) = shape.geometry();
        let bytes: Vec<u8> = indices.iter().flat_map(|i| i.to_le_bytes()).collect();
        let mut vertex_bytes = vec![0u8; vertices.len() * SceneVertex::SIZE];
        for (v, out) in vertices
            .iter()
            .zip(vertex_bytes.as_chunks_mut::<{ SceneVertex::SIZE }>().0)
        {
            v.write_to(out);
        }
        let mut mesh = upload(
            backend,
            &vertex_bytes,
            &bytes,
            IndexFormat::U16,
            indices.len(),
        );
        mesh.bounds = Bounds::UNIT;
        let positions: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
        let indices: Vec<u32> = indices.iter().map(|&i| u32::from(i)).collect();
        mesh.faceted = faceted(&vertices, &indices);
        self.set_occluder(id, Occluder::new(&positions, &indices, false));
        if self.meshes.len() <= id.index() {
            self.meshes.resize(id.index() + 1, None);
        }
        self.meshes[id.index()] = Some(mesh);
        Some(mesh)
    }

    /// The material `id` names, or [`MaterialId::LIT`] in its place when it
    /// names none.
    fn material(&self, id: MaterialId) -> (MaterialId, GpuMaterial) {
        match self.materials.get(id.index()).copied().flatten() {
            Some(m) => (id, m),
            None => (
                MaterialId::LIT,
                self.materials[MaterialId::LIT.index()].expect("the built-ins are made first"),
            ),
        }
    }

    /// Mesh pipeline `index`: past [`MESH_PIPELINES`], into a picture
    /// past white.
    fn pipeline<B: GpuBackend>(&mut self, backend: &mut B, index: usize) -> PipelineId {
        let (set, within) = (index / HOOKED_SET, index % HOOKED_SET);
        let hdr = within >= MESH_PIPELINES;
        let index = within % MESH_PIPELINES;
        let (pipelines, hooks) = match set.checked_sub(1).and_then(|k| self.hooked.get_mut(k)) {
            Some(h) => (&mut h.pipelines, Some(&h.hooks)),
            None => (&mut self.pipelines, None),
        };
        *pipelines[usize::from(hdr)][index].get_or_insert_with(|| {
            let cull = [CullMode::Back, CullMode::None, CullMode::Front][index % 3];
            if index >= WHOLE_FIRST {
                let k = index - WHOLE_FIRST;
                let mut program = SceneProgram::Mesh;
                if k % 6 >= 3 {
                    program = program.with_extra();
                }
                if k >= 6 {
                    program = program.with_detail();
                }
                return mesh_pipeline(
                    backend,
                    &mut self.twins,
                    program.with_whole(),
                    false,
                    cull,
                    hdr,
                    hooks,
                );
            }
            if index >= FLAT_FIRST {
                return mesh_pipeline(
                    backend,
                    &mut self.twins,
                    SceneProgram::FlatMesh,
                    false,
                    cull,
                    hdr,
                    hooks,
                );
            }
            let (detail, base) = if index >= DETAIL_FIRST {
                (true, index - DETAIL_FIRST)
            } else {
                (false, index)
            };
            let mut program = if base >= LIT_FIRST {
                SceneProgram::LitMesh
            } else if base % 12 >= 6 {
                SceneProgram::SkinnedMesh
            } else {
                SceneProgram::Mesh
            };
            if (12..LIT_FIRST).contains(&base) {
                program = program.with_extra();
            }
            if detail {
                program = program.with_detail();
            }
            mesh_pipeline(
                backend,
                &mut self.twins,
                program,
                base % 6 >= 3,
                cull,
                hdr,
                hooks,
            )
        })
    }

    /// Which depth pipeline draws `mesh` in `material`, its instances all
    /// whole where `whole`: past the built-ins', a set for each hooked
    /// material's programs whose hooks cut it.
    fn depth_key(&self, mesh: &GpuMesh, (material, whole): (MaterialId, bool)) -> usize {
        let set = match self.materials.get(material.index()).copied().flatten() {
            Some(GpuMaterial { hooks: Some(h), .. })
                if self.hooked[usize::from(h)]
                    .hooks
                    .has(viso_shader::program::Hook::Clip) =>
            {
                usize::from(h) + 1
            }
            _ if whole && !mesh.skinned => {
                return WHOLE_DEPTH + usize::from(mesh.extra);
            }
            _ => 0,
        };
        set * DEPTH_SET + depth_index(mesh)
    }

    /// The depth pipeline `key` names ([`depth_key`](Self::depth_key)),
    /// made on first use.
    fn depth_made<B: GpuBackend>(&mut self, backend: &mut B, key: usize) -> PipelineId {
        let (set, k) = (key / DEPTH_SET, key % DEPTH_SET);
        match set.checked_sub(1).and_then(|h| self.hooked.get_mut(h)) {
            Some(h) => {
                *h.depth[k].get_or_insert_with(|| depth_pipeline(backend, k, Some(&h.hooks)))
            }
            None => {
                *self.depth_pipelines[k].get_or_insert_with(|| depth_pipeline(backend, k, None))
            }
        }
    }

    /// The environment `frame` lights by: its own, or its sky's, or its
    /// lighting's, built once for the latest few. A sky turned less than
    /// [`SKY_HOLD`] from one lit by before lights by that one's; any other
    /// sky lights by the nearest kept while its own is made off the frame,
    /// so neither a sun crossing the sky nor a jump to another costs the
    /// frame anything. The first sky, and any on a target with no threads,
    /// is made at once.
    fn environment(&mut self, frame: &SceneFrame) -> Arc<Environment> {
        if let Some(env) = &frame.environment {
            return Arc::clone(env);
        }
        #[cfg(not(target_arch = "wasm32"))]
        if self
            .sky_making
            .as_ref()
            .is_some_and(|(_, h)| h.is_finished())
        {
            let (sky, making) = self.sky_making.take().expect("checked");
            if let Ok(env) = making.join() {
                self.keep_sky(sky_key(&sky), Some(sky), Arc::new(env));
            }
        }
        let l = &frame.lighting;
        let key = match &frame.sky {
            Some(sky) => sky_key(sky),
            None => [
                0,
                l.sky[0].to_bits(),
                l.sky[1].to_bits(),
                l.sky[2].to_bits(),
                l.ground[0].to_bits(),
                l.ground[1].to_bits(),
                l.ground[2].to_bits(),
            ],
        };
        let near = |skies: &[([u32; 7], Option<Sky>, Arc<Environment>)], cos: f32| {
            skies.iter().rposition(|(k, kept, _)| {
                *k == key
                    || frame
                        .sky
                        .is_some_and(|s| kept.is_some_and(|k| k.lights_near(&s, cos)))
            })
        };
        if let Some(i) = near(&self.skies, SKY_HOLD) {
            let entry = self.skies.remove(i);
            let env = Arc::clone(&entry.2);
            self.skies.push(entry);
            return env;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if let (false, Some(sky), Some(i)) = (
            self.settled,
            frame.sky,
            nearest_sky(&self.skies, &frame.sky),
        ) {
            if self.sky_making.is_none() {
                self.sky_making = std::thread::Builder::new()
                    .name("viso-sky".into())
                    .spawn(move || Environment::from_sky(&sky))
                    .ok()
                    .map(|making| (sky, making));
            }
            if self.sky_making.is_some() {
                return Arc::clone(&self.skies[i].2);
            }
        }
        let env = Arc::new(match &frame.sky {
            Some(sky) => Environment::from_sky(sky),
            None => l.sky_environment(),
        });
        self.keep_sky(key, frame.sky, Arc::clone(&env));
        env
    }

    /// Keeps `env`, the environment of `sky` (or the lighting `key` names),
    /// the oldest kept going past [`KEPT_SKIES`].
    fn keep_sky(&mut self, key: [u32; 7], sky: Option<Sky>, env: Arc<Environment>) {
        self.skies.retain(|(k, _, _)| *k != key);
        if self.skies.len() >= KEPT_SKIES {
            self.skies.remove(0);
        }
        self.skies.push((key, sky, env));
    }

    /// The slot whose picture is `texture`, when rendering it straight into
    /// a surface of `size` pixels shows what compositing its picture over
    /// the whole surface would: due to render (filled, or its picture not
    /// holding its last render), as large as the surface, opaque, and with
    /// no pass after its own nor any later fill reading its picture.
    /// The surface's format must be the picture's.
    pub(crate) fn direct_slot(
        &self,
        texture: TextureId,
        size: [u32; 2],
        format: TextureFormat,
        views: bool,
    ) -> Option<usize> {
        // Both eyes at once draw only the twins, made for the surface's
        // format.
        if format != COLOR_FORMAT && !(views && self.twins.into == Some(format)) {
            return None;
        }
        self.slots.iter().position(|slot| {
            slot.as_ref().is_some_and(|s| {
                (s.pending || s.direct)
                    && s.targets
                        .is_some_and(|t| t.color == texture && t.size == size)
                    && s.used == size
                    && s.clear[3] >= 1.0
                    && s.post.is_none()
                    && s.gi_prev.is_none()
            })
        })
    }

    /// Sizing `draw`'s slot to its device pixels at `scale`, and fill it when
    /// its frame or size changed. Returns a color target the slot let go of,
    /// for the renderer to release with every binding it cached for it.
    ///
    /// A scene as large as the `surface` (in pixels) and without a post
    /// chain gets targets of just its size, so it may render straight into
    /// the surface ([`direct_slot`](Self::direct_slot)).
    pub(crate) fn place<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        draw: &SceneDraw,
        scale: f32,
        max_size: u32,
        surface: [u32; 2],
    ) -> Option<TextureId> {
        let i = draw.slot.0 as usize;
        let frame = &self.slots.get(i)?.as_ref()?.frame;
        // Its pixels at the frame's rendering scale, drawn up over its
        // rect.
        let scale = scale
            * match frame.render_scale {
                s if s > 0.0 => s.clamp(0.25, 1.0),
                _ => 1.0,
            };
        let px = |points: f32| ((points * scale).ceil().max(0.0) as u32).min(max_size);
        let used = [px(draw.rect.w), px(draw.rect.h)];
        if used[0] == 0 || used[1] == 0 {
            return None;
        }
        // A scene without a post chain as large as the surface may render
        // straight into it.
        let post = frame.post.on() || !frame.passes.is_empty() || frame.lut.is_some();
        let size = if used == surface && !post {
            used
        } else {
            used.map(|n| (n.div_ceil(TARGET_STEP) * TARGET_STEP).min(max_size))
        };
        self.built_in(backend);
        self.shared(backend);
        let mut retired = None;
        let slot = self.slots[i].as_mut().expect("checked above");
        if slot.targets.is_none_or(|t| t.size != size) {
            if let Some(old) = slot.targets.take() {
                backend.destroy_texture(old.depth);
                retired = Some(old.color);
            }
            let texture = |backend: &mut B, format, label| {
                backend.create_texture(&TextureDesc {
                    width: size[0],
                    height: size[1],
                    format,
                    render_target: true,
                    label,
                })
            };
            slot.targets = Some(Targets {
                color: texture(backend, COLOR_FORMAT, "scene"),
                depth: texture(backend, TextureFormat::Depth32Float, "scene-depth"),
                size,
            });
            slot.filled = None;
            self.stats.allocations += 1;
        }
        slot.used = used;
        slot.scale = scale;
        if slot.filled != Some((slot.revision, used)) || slot.waiting {
            if slot.filled == Some((slot.revision, used)) {
                slot.refills += 1;
            }
            slot.filled = Some((slot.revision, used));
            slot.pending = true;
            self.fill(backend, i, size, max_size);
        }
        retired
    }

    /// The image that composites `draw`'s slot as last placed, and the key
    /// of what it shows, or `None` when it was not.
    pub(crate) fn image(&self, draw: &SceneDraw) -> Option<(ImageDraw, u64)> {
        let slot = self.slots.get(draw.slot.0 as usize)?.as_ref()?;
        let targets = slot.targets?;
        let (used, size) = (slot.used, targets.size);
        let mut image = ImageDraw::new(draw.rect, targets.color);
        image.uv = Rect::new(
            0.0,
            0.0,
            used[0] as f32 / size[0] as f32,
            used[1] as f32 / size[1] as f32,
        );
        image.mask = draw.mask;
        // A refill shows what the draw's revision alone does not.
        let key = draw.revision ^ slot.refills.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        Some((image, key))
    }

    /// Cull slot `i`'s frame into its instance buffer, write its uniforms,
    /// palettes and environment, fit its shadow, and record its draws, for a
    /// target `size` pixels large on a device whose textures are at most
    /// `max_size` texels wide.
    /// The row cull, cluster cull and reset kernels, made at their first
    /// use where the backend dispatches, draws indirectly and has them in
    /// its language.
    fn cull_kernels<B: GpuBackend>(&mut self, backend: &mut B) -> Option<[PipelineId; 3]> {
        *self.cull_kernels.get_or_insert_with(|| {
            let caps = backend.caps();
            if !(caps.compute_dispatch && caps.indirect_draw) {
                return None;
            }
            make_kernels(
                backend,
                [Kernel::CullRows, Kernel::CullClusters, Kernel::ResetArgs],
            )
        })
    }

    /// The lane's materials of a frame's lines, hidden behind the opaque
    /// surfaces and over everything, made at their first use.
    fn line_materials<B: GpuBackend>(&mut self, backend: &mut B) -> [MaterialId; 2] {
        if let Some(held) = self.line_materials {
            return held;
        }
        let made = [false, true].map(|over| {
            let id = self.create_material(
                backend,
                &MaterialUniforms::default(),
                [None; 5],
                SamplerDesc::default(),
            );
            if let Some(Some(m)) = self.materials.get_mut(id.index()) {
                m.lines = Some(over);
            }
            id
        });
        self.line_materials = Some(made);
        made
    }

    /// The splat sort's kernels, made at their first use where the backend
    /// dispatches and has them in its language.
    fn sort_kernels<B: GpuBackend>(&mut self, backend: &mut B) -> Option<SortKernels> {
        *self.sort_kernels.get_or_insert_with(|| {
            if !backend.caps().compute_dispatch {
                return None;
            }
            make_kernels(
                backend,
                [
                    Kernel::SplatKeys,
                    Kernel::RadixCount,
                    Kernel::RadixScan,
                    Kernel::RadixOffsets,
                    Kernel::RadixScatter,
                ],
            )
        })
    }

    /// The morph kernel, made at its first use where the backend
    /// dispatches and has it in its language.
    fn morph_kernel<B: GpuBackend>(&mut self, backend: &mut B) -> Option<PipelineId> {
        *self.morph_kernel.get_or_insert_with(|| {
            if !backend.caps().compute_dispatch {
                return None;
            }
            let k = Kernel::Morph;
            backend.create_compute_pipeline(&ComputePipelineDesc {
                label: k.entry(),
                code: k.code(backend.shader_lang())?,
                entry: k.entry(),
                threads: k.threads(),
                writes: k.writes(),
            })
        })
    }

    /// A buffer over the pages of a batch's allocation `(number, start,
    /// bytes)`, made the first time it is read; `None` where the device
    /// reads no host memory.
    fn import<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        (allocation, bytes, len): (u64, NonNull<u8>, usize),
    ) -> Option<BufferId> {
        if let Some(i) = self.imports.iter_mut().find(|i| i.allocation == allocation) {
            i.used = self.fills;
            return Some(i.buffer);
        }
        // SAFETY: the pages are a batch's of the slot's frame. A swap hands a
        // frame the device read through this buffer back, to be written or
        // dropped, only once no work reading it is busy (`Slot::retired`),
        // and a released slot's such frames wait in `graveyard` likewise; an
        // allocation's number is never another's.
        let buffer = unsafe { backend.import_host_buffer(bytes, len, BufferUsage::STORAGE) }?;
        self.imports.push(Import {
            allocation,
            buffer,
            used: self.fills,
        });
        Some(buffer)
    }

    /// Lets go of the imported buffers no fill read lately and none still
    /// reads, and of the released slots' frames the device is done with.
    fn forget_imports<B: GpuBackend>(&mut self, backend: &mut B) {
        let fills = self.fills;
        let mut k = 0;
        while k < self.imports.len() {
            let i = self.imports[k];
            if fills - i.used > IMPORT_FILLS && !backend.buffer_busy(i.buffer) {
                backend.destroy_buffer(i.buffer);
                self.imports.swap_remove(k);
            } else {
                k += 1;
            }
        }
        for r in &mut self.graveyard {
            r.check(backend);
        }
        self.graveyard.retain(|r| !r.done);
        let mut k = 0;
        while k < self.deformed.len() {
            let (_, mesh, used) = self.deformed[k];
            let held = self.meshes.get(mesh.index()).copied().flatten();
            if fills - used > IMPORT_FILLS
                && held.is_none_or(|m| {
                    !backend.buffer_busy(m.vertices) && !backend.buffer_busy(m.indices)
                })
            {
                self.release_mesh(backend, mesh);
                self.deformed.swap_remove(k);
            } else {
                k += 1;
            }
        }
    }

    /// The mesh a frame draws `mesh` deformed over, uploaded the first time.
    fn deformed_mesh<B: GpuBackend>(&mut self, backend: &mut B, mesh: &Arc<SceneMesh>) -> MeshId {
        let fills = self.fills;
        if let Some(d) = self.deformed.iter_mut().find(|d| Arc::ptr_eq(&d.0, mesh)) {
            d.2 = fills;
            return d.1;
        }
        let id = self.create_mesh_extra(backend, &mesh.vertices, &mesh.extras, &mesh.indices);
        self.stats.uploaded += mesh.bytes() as u64;
        self.deformed.push((Arc::clone(mesh), id, fills));
        id
    }

    fn fill<B: GpuBackend>(&mut self, backend: &mut B, i: usize, size: [u32; 2], max_size: u32) {
        self.fills += 1;
        self.retire_bakes(backend);
        self.retire_probes(backend);
        self.forget_imports(backend);
        if let Some(slot) = self.slots[i].as_mut() {
            for r in &mut slot.retired {
                r.check(backend);
            }
            if let Some(chain) = slot.post_replaced.take() {
                release_post(backend, chain);
            }
        }
        // A traced view in place of the frame's draws.
        if let Some(mut slot) = self.slots[i].take() {
            let traces = slot
                .frame
                .traced
                .as_ref()
                .is_some_and(|v| traced::can_trace(backend, v));
            if traces {
                self.fill_traced(backend, &mut slot, size);
                self.slots[i] = Some(slot);
                return;
            }
            traced::release(backend, &mut slot);
            self.slots[i] = Some(slot);
        }
        let mut scratch = core::mem::take(&mut self.scratch);
        scratch.clear();
        let mut blended = core::mem::take(&mut self.blended);
        blended.clear();
        let mut glassy = core::mem::take(&mut self.glassy);
        glassy.clear();
        let mut group_glass = core::mem::take(&mut self.group_glass);
        group_glass.clear();
        // Whether the frame holds glass, seen or not: its chain stays.
        let mut has_glass = false;
        // Particles fading by the view's depth.
        let mut has_soft_particles = false;
        // Decals, which find what they cover by the view's depth.
        let mut has_decals = false;
        let mut casters = core::mem::take(&mut self.casters);
        casters.clear();
        let mut slot = self.slots[i].take().expect("the caller checked the slot");
        let used = slot.used;
        let aspect = used[0] as f32 / used[1] as f32;
        // A frame both eyes see, drawn at once where it can be: culled, lit
        // and shadowed through the camera that sees what both do.
        let eyes = stereo_eyes(backend.caps(), &slot, size);
        if let Some([_, _, joint]) = eyes {
            slot.frame.camera = joint;
        }
        let view_proj = slot.frame.camera.view_proj(aspect);
        let frustum = Frustum::of(&view_proj);
        let (right, up, forward) = slot.frame.camera.basis();
        let eye = slot.frame.camera.eye;
        let lighting = slot.frame.lighting;
        let shadows = lighting.shadows;
        let tile = shadows.tile(used, max_size);
        // A blooming or resolved picture is drawn past white where the
        // device renders half floats, so the bloom is of the light and not
        // of its curve, and the history blends finer than a byte.
        let post = slot.frame.post;
        // The frame's passes, by stage, as the chain runs them: those whose
        // pipeline builds, so one without code for the device, or which
        // does not build, is left out of the chain rather than leaving its
        // picture unwritten. A light pass draws past white where the device
        // renders half floats, a display pass into the shown picture.
        self.pass_pipelines.begin(backend);
        let light_format = if backend.caps().renders_half_float {
            HDR_FORMAT
        } else {
            COLOR_FORMAT
        };
        let (mut light, mut display) = (Vec::new(), Vec::new());
        for (i, pass) in slot
            .frame
            .passes
            .iter()
            .enumerate()
            .take(usize::from(u8::MAX))
        {
            let (stage, format) = match pass.stage {
                PassStage::Light => (&mut light, light_format),
                PassStage::Display => (&mut display, COLOR_FORMAT),
            };
            if self
                .pass_pipelines
                .get(backend, &pass.program, format)
                .is_some()
            {
                stage.push(i as u8);
            }
        }
        let chained =
            post.on() || !light.is_empty() || !display.is_empty() || slot.frame.lut.is_some();
        let hdr = (post.past_white() || !light.is_empty()) && backend.caps().renders_half_float;
        // The lights the fill lights with, the brightest first, and the
        // views of those that cast: a spot's one, a point light's six cube
        // faces, a touch wider than a quarter turn so their seams filter.
        // Their tiles are sized by how bright and how large on screen the
        // light is, and placed in the atlas's room below the cascades, the
        // largest wanted first.
        // The frame's lights, and those of its static sets that may light it.
        let mut lights = core::mem::take(&mut self.frame_lights);
        lights.clear();
        lights.extend_from_slice(slot.frame.lights());
        for set in slot.frame.static_lights() {
            set.pick(&frustum, eye, &mut lights, &mut self.static_order);
        }
        let mut lit = core::mem::take(&mut self.lit);
        SceneFrame::pick_lights(&lights, &frustum, eye, &mut lit);
        let mut local = [None; LOCAL_SHADOWS];
        let mut wants = core::mem::take(&mut self.wants);
        wants.clear();
        if shadows.strength > 0.0 {
            let brightest = lit
                .iter()
                .find(|&&(_, i)| lights[i as usize].shadow && lights[i as usize].area.is_none())
                .map_or(1.0, |&(w, _)| w.max(1e-12));
            for &(weight, i) in &lit {
                let l = &lights[i as usize];
                if !l.shadow || l.area.is_some() {
                    continue;
                }
                // About as many texels across a tile as the light's reach
                // is pixels across on screen (half as many for a cube
                // face, which sees a quarter turn of it), fewer as it is
                // dimmer than the brightest.
                let (c, r) = l.bounds();
                let depth = (c - eye).dot(forward).max(r);
                let pixels = 2.0 * r / slot.frame.camera.pixel_at(depth, used[1]);
                let faces = if l.spot.is_some() { 1 } else { 6 };
                let share = if faces == 1 { 1.0 } else { 0.5 };
                let texels = pixels * share * (weight / brightest).min(1.0).sqrt();
                wants.push(Want {
                    light: i,
                    faces,
                    level: (tile as f32 / texels.max(1.0)).log2(),
                });
            }
            wants.sort_unstable_by(|a, b| a.level.total_cmp(&b.level).then(a.light.cmp(&b.light)));
        }
        let placed = slot.local.place(&wants, LOCAL_SHADOWS);
        let mut views = 0;
        for p in placed {
            let l = &lights[p.light as usize];
            let Some(k) = lit.iter().position(|&(_, i)| i == p.light) else {
                continue;
            };
            for (face, &axis) in CUBE_FACES.iter().enumerate().take(usize::from(p.faces)) {
                let (dir, half) = match l.spot {
                    Some(spot) if spot.direction.length() > 1e-6 => {
                        (spot.direction.normalize(), spot.outer)
                    }
                    Some(spot) => (super::vec3(0.0, -1.0, 0.0), spot.outer),
                    None => (axis, core::f32::consts::FRAC_PI_4),
                };
                let rect = p.rect(face, tile);
                // The carrying body's far side along the view.
                let [cx, cy, cz] = l.clearance;
                let clear = cx * dir.x.abs() + cy * dir.y.abs() + cz * dir.z.abs();
                let shadow = SpotShadow::fit(l.position, dir, half, l.range, clear, rect[2]);
                let at = l.position;
                let seen = [at.x, at.y, at.z, dir.x, dir.y, dir.z, half, l.range, clear]
                    .map(f32::to_bits)
                    .into_iter()
                    .chain(rect)
                    .chain([tile])
                    .fold(local::SEEN, local::mix);
                local[views] = Some(LocalView {
                    light: k,
                    shadow,
                    rect,
                    seen,
                    kept: false,
                });
                views += 1;
            }
        }
        self.wants = wants;
        let sun_casts = shadows.strength > 0.0 && lighting.intensity > 0.0;
        let casting = sun_casts || local[0].is_some();
        // The frame's largest opaque instances drawn coarsely into the
        // view's depth, and what lies wholly behind them left undrawn.
        let mut occlusion = core::mem::take(&mut self.occlusion);
        let occluding = slot.frame.occlusion_culling
            && self.occlude(
                backend,
                &slot.frame,
                &frustum,
                &view_proj,
                used,
                &mut occlusion,
            );
        let lag = slot.frame.lag;
        // How far the wind may push a swaying material's vertices past its
        // meshes' boxes, which every culling box grows by.
        let gale = slot.frame.wind.uniforms()[0][2];
        let sway_margin = |gpu: &GpuMaterial| sway_reach(&gpu.uniforms, gale);
        let grown = |(c, h): ([f32; 3], [f32; 3]), m: f32| (c, h.map(|h| h + m));
        // How far a mesh's simpler levels may stray on screen.
        let lod_view = LodView::of(&slot.frame.camera, used[1], slot.frame.lod_pixels);
        // Whether an instance's box lies behind them, wherever between its
        // places at the step and before it the frame draws it.
        let hidden = |occlusion: &OcclusionMap, centre: [f32; 3], half: [f32; 3], m: &[f32; 4]| {
            occluding
                && occlusion.hides(
                    core::array::from_fn(|k| centre[k] - 0.5 * m[k] * lag),
                    core::array::from_fn(|k| half[k] + 0.5 * (m[k] * lag).abs()),
                )
        };
        // The casters' world box and the receivers' depths along the view.
        let mut caster_box = ([f32::MAX; 3], [f32::MIN; 3]);
        let mut receivers = (f32::MAX, f32::MIN);
        let mut total = 0u32;
        let mut draws = core::mem::take(&mut slot.draws);
        draws.clear();
        let push = |scratch: &mut Vec<u8>, instance: &SceneInstance| instance.append_to(scratch);
        // One instance of a mesh in a material, posed by palette `skin`:
        // kept as a caster, culled, then drawn now or with the blended.
        let mut place = |scratch: &mut Vec<u8>,
                         draws: &mut Vec<Draw>,
                         total: &mut u32,
                         stats: &mut SceneStats,
                         (material, gpu): (MaterialId, &GpuMaterial),
                         (mesh_id, mesh): (MeshId, &GpuMesh),
                         bounds: &Bounds,
                         skin: Option<u32>,
                         instance: &SceneInstance,
                         winding: Winding| {
            let (centre, half) = grown(bounds.placed(instance), sway_margin(gpu));
            has_glass |= gpu.glass;
            if casting && gpu.alpha != Alpha::Blend && instance.color[3] > 0.0 {
                let cast_as = if gpu.casts_as_itself() {
                    material
                } else {
                    MaterialId::LIT
                };
                casters.push(Caster {
                    material: cast_as,
                    mesh: mesh_id,
                    skin,
                    instance: *instance,
                    centre,
                    half,
                    whole: !mesh.skinned && drawn_whole(instance) && gpu.casts_whole(),
                });
                for k in 0..3 {
                    caster_box.0[k] = caster_box.0[k].min(centre[k] - half[k]);
                    caster_box.1[k] = caster_box.1[k].max(centre[k] + half[k]);
                }
            }
            if !frustum.sees(centre, half) {
                stats.culled += 1;
                return;
            }
            if hidden(&occlusion, centre, half, &instance.motion) {
                stats.occluded += 1;
                return;
            }
            let depth = (super::vec3(centre[0], centre[1], centre[2]) - eye).dot(forward);
            if gpu.lit {
                let reach = super::vec3(half[0], half[1], half[2]).length();
                receivers = (
                    receivers.0.min(depth - reach),
                    receivers.1.max(depth + reach),
                );
            }
            let pipeline = gpu.pipeline_of(mesh, winding, instance);
            if gpu.glass {
                glassy.push(Blended {
                    depth,
                    material,
                    mesh: mesh_id,
                    skin,
                    instance: *instance,
                    pipeline: glass_pipeline(mesh, pipeline),
                    from: None,
                });
                return;
            }
            if gpu.alpha == Alpha::Blend {
                blended.push(Blended {
                    depth,
                    material,
                    mesh: mesh_id,
                    skin,
                    instance: *instance,
                    pipeline,
                    from: None,
                });
                return;
            }
            push(scratch, instance);
            let moves = moved(instance);
            match draws.last_mut() {
                Some(d)
                    if skin.is_none()
                        && d.skin.is_none()
                        && d.buffer.is_none()
                        && d.indirect.is_none()
                        && d.pipeline == pipeline
                        && d.material == material
                        && d.mesh == mesh_id
                        && d.first + d.count == *total =>
                {
                    d.count += 1;
                    d.moves |= moves;
                }
                _ => draws.push(Draw {
                    material,
                    mesh: mesh_id,
                    first: *total,
                    count: 1,
                    pipeline,
                    skin,
                    buffer: None,
                    moves,
                    indirect: None,
                }),
            }
            *total += 1;
        };
        let batched: usize = slot.frame.batches().map(|(_, _, batch)| batch.len()).sum();
        scratch.reserve(batched * SceneInstance::SIZE);
        slot.cull_jobs.clear();
        let gpu_cull = slot.frame.gpu_cull && self.cull_kernels(backend).is_some();
        let mut kept_rows = 0u32;
        // The batches written whole, each where it goes in the scratch: its
        // instances are copied from the frame straight into the buffer.
        let mut whole = core::mem::take(&mut self.whole);
        whole.clear();
        let mut crossfading = core::mem::take(&mut self.crossfading);
        for (b, (material, mesh_id, batch)) in slot.frame.batches().enumerate() {
            let Some(mesh) = self.mesh(backend, mesh_id).filter(|m| !m.skinned) else {
                continue;
            };
            let (material, gpu) = self.material(material);
            let swaying = sway_margin(&gpu);
            // An opaque batch that casts nothing goes in runs: each run of
            // seen instances drawn by one program is copied at once and
            // extends one draw.
            let programs = gpu.programs(&mesh);
            let rest: &[SceneInstance] = if casting || gpu.alpha == Alpha::Blend {
                batch
            } else if gpu_cull
                && swaying == 0.0
                && cfg!(target_endian = "little")
                && batch.len() as u32 >= GPU_CULL_ROWS
                && let Some((pipeline, moves)) =
                    programs.uniform(&batch[0], slot.frame.batch_kinds(b))
            {
                // A large batch drawn by one program is written whole, from
                // the frame, and culled row by row on the GPU, drawn through
                // what the kernel counts.
                let (rows, first) = (batch.len() as u32, kept_rows);
                kept_rows += rows;
                // Read where it lies where the device can, while few frames
                // wait on it; else copied.
                let in_place = slot
                    .frame
                    .batch_region(b)
                    .filter(|_| slot.retired.iter().filter(|r| !r.done).count() < RETIRED)
                    .and_then(|region| self.import(backend, region));
                let (source, from) = match in_place {
                    Some(buffer) => {
                        if !slot.through.contains(&buffer) {
                            slot.through.push(buffer);
                        }
                        self.stats.batches_in_place += 1;
                        (Some(buffer), 0)
                    }
                    None => {
                        whole.push((scratch.len(), b));
                        total += rows;
                        (None, total - rows)
                    }
                };
                let (c, h) = (mesh.bounds.centre, mesh.bounds.half);
                let radius = (h[0] * h[0] + h[1] * h[1] + h[2] * h[2]).sqrt();
                draws.push(Draw {
                    material,
                    mesh: mesh_id,
                    first,
                    count: rows,
                    pipeline,
                    skin: None,
                    buffer: None,
                    moves,
                    indirect: Some(Indirect::Rows(slot.cull_jobs.len() as u32)),
                });
                slot.cull_jobs.push(CullJob {
                    source,
                    cull: Cull::Rows {
                        rows,
                        first,
                        from,
                        sphere: [c[0], c[1], c[2], radius],
                    },
                    indices: mesh.count,
                });
                self.stats.gpu_culled_batches += 1;
                &[]
            } else {
                // A run is drawn by one program from one level of the mesh;
                // the instances crossfading between two levels, after.
                const CULLED: (usize, MeshId) = (usize::MAX, MeshId(u32::MAX));
                let (mut start, mut run, mut moves) = (0, CULLED, false);
                let mut fading = core::mem::take(&mut self.fading);
                fading.clear();
                for (k, instance) in batch.iter().enumerate() {
                    let (centre, half) = grown(mesh.bounds.placed(instance), swaying);
                    let drawn = if !frustum.sees(centre, half) {
                        self.stats.culled += 1;
                        CULLED
                    } else if hidden(&occlusion, centre, half, &instance.motion) {
                        self.stats.occluded += 1;
                        CULLED
                    } else {
                        let pipeline = programs.of(instance);
                        debug_assert_eq!(
                            pipeline,
                            gpu.pipeline_of(&mesh, Winding::of(instance), instance)
                        );
                        let (level, blend) = self.level_blend(
                            mesh_id,
                            &mesh,
                            largest_scale(&instance.rows),
                            (centre, half),
                            &lod_view,
                        );
                        self.stats.simpler += u32::from(level != mesh_id);
                        // A copy drawn after the runs: an impostor's in its
                        // own material and program.
                        let aside = |lane: &SceneLane, level: MeshId, c: SceneInstance| match lane
                            .painted(level)
                        {
                            Some((m, g, quad)) => {
                                (m, g.pipeline_of(&quad, Winding::of(&c), &c), level, c)
                            }
                            None => (material, programs.of(&c), level, c),
                        };
                        match blend.filter(|_| instance.motion[3] >= 0.0) {
                            Some((next, share)) => {
                                let (finer, coarser) = crossfade(instance, lod_view.eye, share);
                                fading.extend(finer.map(|f| aside(self, level, f)));
                                fading.extend(coarser.map(|c| aside(self, next, c)));
                                self.stats.crossfading += 1;
                                CULLED
                            }
                            None if level != mesh_id && self.painted(level).is_some() => {
                                fading.push(aside(self, level, *instance));
                                CULLED
                            }
                            None => (pipeline, level),
                        }
                    };
                    if drawn != run {
                        if run != CULLED {
                            let instances = &batch[start..k];
                            SceneInstance::append_all(instances, &mut scratch);
                            let place = (material, run.1, run.0, moves);
                            extend_draws(&mut draws, &mut total, place, instances.len() as u32);
                        }
                        (start, run, moves) = (k, drawn, false);
                    }
                    moves |= drawn != CULLED && moved(instance);
                }
                if run != CULLED {
                    let instances = &batch[start..];
                    SceneInstance::append_all(instances, &mut scratch);
                    let place = (material, run.1, run.0, moves);
                    extend_draws(&mut draws, &mut total, place, instances.len() as u32);
                }
                fading
                    .sort_by_key(|&(material, pipeline, level, _)| (material.0, pipeline, level.0));
                for &(material, pipeline, level, ref instance) in &fading {
                    instance.append_to(&mut scratch);
                    let place = (material, level, pipeline, moved(instance));
                    extend_draws(&mut draws, &mut total, place, 1);
                }
                self.fading = fading;
                &[]
            };
            // The coarser copies of the instances crossfading, drawn after
            // the batch's others, by their level.
            crossfading.clear();
            for instance in rest {
                // Drawn, and cast, by its level, or two crossfading.
                let (level, blend) = if mesh.lods == NO_LODS {
                    (mesh_id, None)
                } else {
                    let placed = grown(mesh.bounds.placed(instance), swaying);
                    let (level, blend) = self.level_blend(
                        mesh_id,
                        &mesh,
                        largest_scale(&instance.rows),
                        placed,
                        &lod_view,
                    );
                    let seen = frustum.sees(placed.0, placed.1);
                    self.stats.simpler += u32::from(level != mesh_id && seen);
                    (level, blend.filter(|_| instance.motion[3] >= 0.0))
                };
                let instance = match blend {
                    Some((next, share)) => {
                        let (finer, coarser) = crossfade(instance, lod_view.eye, share);
                        if let Some(c) = coarser {
                            crossfading.push((next, c));
                        }
                        self.stats.crossfading += 1;
                        match finer {
                            Some(f) => f,
                            None => continue,
                        }
                    }
                    None => *instance,
                };
                let (paint, drawn) = match level == mesh_id {
                    true => ((material, gpu), mesh),
                    false => match self.painted(level) {
                        Some((m, g, quad)) => ((m, g), quad),
                        None => ((material, gpu), self.meshes[level.index()].unwrap_or(mesh)),
                    },
                };
                place(
                    &mut scratch,
                    &mut draws,
                    &mut total,
                    &mut self.stats,
                    (paint.0, &paint.1),
                    (level, &drawn),
                    &mesh.bounds,
                    None,
                    &instance,
                    Winding::of(&instance),
                );
            }
            crossfading.sort_by_key(|(level, _)| level.0);
            for (level, instance) in &crossfading {
                let (paint, drawn) = match self.painted(*level) {
                    Some((m, g, quad)) => ((m, g), quad),
                    None => ((material, gpu), self.meshes[level.index()].unwrap_or(mesh)),
                };
                place(
                    &mut scratch,
                    &mut draws,
                    &mut total,
                    &mut self.stats,
                    (paint.0, &paint.1),
                    (*level, &drawn),
                    &mesh.bounds,
                    None,
                    instance,
                    Winding::of(instance),
                );
            }
        }
        self.crossfading = crossfading;
        // Each skinned draw with its palette, written to the slot's buffer
        // of its place.
        let mut skins = 0u32;
        for (d, rows) in slot.frame.skinned() {
            let Some(mesh) = self.mesh(backend, d.mesh).filter(|m| m.skinned) else {
                continue;
            };
            let (material, gpu) = self.material(d.material);
            let k = skins as usize;
            if slot.palettes.len() <= k {
                slot.palettes.push(backend.create_buffer(&BufferDesc {
                    size: PALETTE_SIZE,
                    usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
                    label: "scene-palette",
                }));
            }
            let bytes = &mut self.palette_bytes;
            bytes.clear();
            for row in rows {
                for v in row {
                    bytes.extend_from_slice(&v.to_le_bytes());
                }
            }
            backend.write_buffer(slot.palettes[k], 0, bytes);
            place(
                &mut scratch,
                &mut draws,
                &mut total,
                &mut self.stats,
                (material, &gpu),
                (d.mesh, &mesh),
                &d.bounds,
                Some(skins),
                &d.instance,
                Winding::of_skin(&d.instance, rows, &mesh.joints),
            );
            skins += 1;
        }
        // Each morphed draw from its vertices, written to the slot's buffer
        // of its place, or morphed there by the device; the mesh's indices
        // drawn over them.
        let mut morphs = core::mem::take(&mut slot.morphs);
        let mut morph_jobs = core::mem::take(&mut slot.morph_jobs);
        morph_jobs.clear();
        let mut records = core::mem::take(&mut self.morph_bytes);
        records.clear();
        // The morph buffers are held by the morphs drawn, in order: one this
        // frame skips takes none.
        let mut drawn = 0;
        for (d, bytes, rows) in slot.frame.morphed() {
            let at = match &d.deforms {
                Some(mesh) => self.deformed_mesh(backend, mesh),
                None => d.mesh,
            };
            let Some(base) = self.mesh(backend, at) else {
                continue;
            };
            if base.skinned != rows.is_some() {
                continue;
            }
            // Vertices from the frame, laid out as the mesh's, one each.
            let stride = if base.skinned {
                SkinnedVertex::SIZE
            } else {
                SceneVertex::SIZE
            } + if base.extra { VertexExtra::SIZE } else { 0 };
            if d.job.is_none() && bytes.len() != base.vertex_count as usize * stride {
                continue;
            }
            let on_device = d.job.is_some();
            if on_device && self.morph_kernel(backend).is_none() {
                continue;
            }
            let len = match &d.job {
                Some(job) => (job.source.vertices * job.source.stride * 4) as usize,
                None => bytes.len(),
            }
            .max(4);
            let k = drawn;
            drawn += 1;
            if morphs
                .get(k)
                .is_none_or(|&(_, _, size, device)| size < len || device != on_device)
            {
                let buffer = backend.create_buffer(&BufferDesc {
                    size: len,
                    usage: if on_device {
                        BufferUsage::VERTEX | BufferUsage::STORAGE
                    } else {
                        BufferUsage::VERTEX | BufferUsage::CPU_WRITE
                    },
                    label: "scene-morph",
                });
                match morphs.get_mut(k) {
                    Some(held) => {
                        backend.destroy_buffer(held.1);
                        (held.1, held.2, held.3) = (buffer, len, on_device);
                    }
                    None => {
                        let id = match self.free.pop() {
                            Some(id) => id,
                            None => {
                                let id = self.meshes.len().max(Shape::ALL.len()) as u32;
                                self.meshes.resize(id as usize + 1, None);
                                id
                            }
                        };
                        morphs.push((MeshId::new(id), buffer, len, on_device));
                    }
                }
            }
            let (id, buffer, _, _) = morphs[k];
            match &d.job {
                Some(job) => {
                    morph_jobs.push((buffer, job.source.buffer, job.source.vertices));
                    let src = job.source;
                    for w in [src.vertices, src.stride, job.live, src.offsets] {
                        records.extend_from_slice(&w.to_le_bytes());
                    }
                    for &(t, w) in &job.targets {
                        records.extend_from_slice(&t.to_le_bytes());
                        records.extend_from_slice(&w.to_le_bytes());
                    }
                    records.resize(morph_jobs.len() * JOB_BYTES, 0);
                }
                None => backend.write_buffer(buffer, 0, bytes),
            }
            // A morph moves its vertices out of the base's clusters.
            let mesh = GpuMesh {
                vertices: buffer,
                bounds: d.bounds,
                // Its targets move its normals.
                faceted: false,
                clusters: None,
                lods: NO_LODS,
                ..base
            };
            self.meshes[id.index()] = Some(mesh);
            let (material, gpu) = self.material(d.material);
            let Some(rows) = rows else {
                place(
                    &mut scratch,
                    &mut draws,
                    &mut total,
                    &mut self.stats,
                    (material, &gpu),
                    (id, &mesh),
                    &d.bounds,
                    None,
                    &d.instance,
                    Winding::of(&d.instance),
                );
                continue;
            };
            let p = skins as usize;
            if slot.palettes.len() <= p {
                slot.palettes.push(backend.create_buffer(&BufferDesc {
                    size: PALETTE_SIZE,
                    usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
                    label: "scene-palette",
                }));
            }
            let palette = &mut self.palette_bytes;
            palette.clear();
            for row in rows {
                for v in row {
                    palette.extend_from_slice(&v.to_le_bytes());
                }
            }
            backend.write_buffer(slot.palettes[p], 0, palette);
            place(
                &mut scratch,
                &mut draws,
                &mut total,
                &mut self.stats,
                (material, &gpu),
                (id, &mesh),
                &d.bounds,
                Some(skins),
                &d.instance,
                Winding::of_skin(&d.instance, rows, &mesh.joints),
            );
            skins += 1;
        }
        slot.morphs = morphs;
        if !morph_jobs.is_empty() {
            let held = slot.morph_records.filter(|&(_, cap)| cap >= records.len());
            let buffer = match held {
                Some((buffer, _)) => buffer,
                None => {
                    if let Some((old, _)) = slot.morph_records {
                        backend.destroy_buffer(old);
                    }
                    let cap = records.len().next_power_of_two();
                    let buffer = backend.create_buffer(&BufferDesc {
                        size: cap,
                        usage: BufferUsage::STORAGE | BufferUsage::CPU_WRITE,
                        label: "scene-morph-jobs",
                    });
                    slot.morph_records = Some((buffer, cap));
                    buffer
                }
            };
            backend.write_buffer(buffer, 0, &records);
        }
        slot.morph_jobs = morph_jobs;
        self.morph_bytes = records;
        // The retained groups: each culled whole by its box, then a draw a
        // run from the group's own buffer; its runs cast into the cascades
        // they reach, seen or not.
        let mut group_casters = core::mem::take(&mut self.group_casters);
        group_casters.clear();
        let mut splat_casters = core::mem::take(&mut self.splat_casters);
        splat_casters.clear();
        let mut held = core::mem::take(&mut self.held);
        slot.waiting = self.hold_groups(backend, i as u32, &slot.frame, &mut held);
        // How far a box's nearest point is from the eye.
        let e = [eye.x, eye.y, eye.z];
        let away = |centre: [f32; 3], half: [f32; 3]| {
            let d: [f32; 3] =
                core::array::from_fn(|k| ((centre[k] - e[k]).abs() - half[k]).max(0.0));
            (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
        };
        let fill = self.lut_fill;
        for &(at, dither) in &held {
            let reach = self.retained[at as usize].group.reach;
            let group = &self.retained[at as usize].gpu;
            let Some(buffer) = group.buffer else {
                continue;
            };
            if away(group.centre, group.half) > reach {
                self.stats.groups_culled += 1;
                continue;
            }
            let reach_out = group
                .runs
                .iter()
                .map(|r| sway_margin(&self.material(r.material).1))
                .fold(0.0f32, f32::max);
            let (group_centre, group_half) = grown((group.centre, group.half), reach_out);
            let visible = frustum.sees(group_centre, group_half);
            if visible {
                self.stats.groups += 1;
            } else {
                self.stats.groups_culled += 1;
            }
            for k in 0..group.runs.len() {
                let mut run = self.retained[at as usize].gpu.runs[k];
                let Some(Some(mesh)) = self.meshes.get(run.mesh.index()).copied() else {
                    continue;
                };
                let (material, gpu) = self.material(run.material);
                (run.centre, run.half) = grown((run.centre, run.half), sway_margin(&gpu));
                // Glass is drawn with the rest of the glass, by the side of
                // a crossfade that casts; it casts nothing.
                if gpu.glass {
                    has_glass = true;
                    if visible
                        && dither.casts()
                        && away(run.centre, run.half) <= reach
                        && frustum.sees(run.centre, run.half)
                        && !((lag == 0.0 || !run.moves)
                            && hidden(&occlusion, run.centre, run.half, &[0.0; 4]))
                    {
                        group_glass.push(Draw {
                            material,
                            mesh: run.mesh,
                            first: run.first,
                            count: run.count,
                            pipeline: glass_pipeline(&mesh, gpu.pipeline(&mesh, run.winding)),
                            skin: None,
                            buffer: Some(buffer),
                            moves: run.moves,
                            indirect: None,
                        });
                    }
                    continue;
                }
                if away(run.centre, run.half) > reach {
                    continue;
                }
                // A blended run's instances are drawn with the frame's
                // blended ones, sorted along the view, each from the
                // group's buffer; they cast nothing.
                if let Some(from) = run.sorted {
                    if !visible || !frustum.sees(run.centre, run.half) {
                        continue;
                    }
                    let margin = sway_margin(&gpu);
                    let drawn = self.dithered(backend, material, (dither, false), fill);
                    let pipeline = gpu.pipeline(&mesh, run.winding);
                    for k in 0..run.count {
                        let b = self.retained[at as usize].gpu.sorted[(from + k) as usize];
                        let (centre, half) = grown(b, margin);
                        if away(centre, half) > reach || !frustum.sees(centre, half) {
                            self.stats.culled += 1;
                            continue;
                        }
                        if (lag == 0.0 || !run.moves) && hidden(&occlusion, centre, half, &[0.0; 4])
                        {
                            self.stats.occluded += 1;
                            continue;
                        }
                        let c = super::vec3(centre[0], centre[1], centre[2]);
                        let depth = (c - eye).dot(forward);
                        if gpu.lit {
                            let r = super::vec3(half[0], half[1], half[2]).length();
                            receivers = (receivers.0.min(depth - r), receivers.1.max(depth + r));
                        }
                        blended.push(Blended {
                            depth,
                            material: drawn,
                            mesh: run.mesh,
                            skin: None,
                            instance: SceneInstance::default(),
                            pipeline,
                            from: Some((buffer, run.first + k, 1, run.moves)),
                        });
                    }
                    continue;
                }
                if casting && dither.casts() {
                    let cast_as = if gpu.casts_as_itself() {
                        material
                    } else {
                        MaterialId::LIT
                    };
                    let level = self.level_at(
                        run.mesh,
                        &mesh,
                        run.scale,
                        (run.centre, run.half),
                        &lod_view,
                    );
                    let (material, whole) = match self.painted(level) {
                        Some((m, g, _)) => (m, g.whole()),
                        None => (cast_as, gpu.casts_whole()),
                    };
                    let caster = |(from, to): (u32, u32), whole| GroupCaster {
                        buffer,
                        material,
                        mesh: level,
                        first: from,
                        count: to - from,
                        centre: run.centre,
                        half: run.half,
                        pages: None,
                        written: 0,
                        moves: false,
                        whole,
                    };
                    // Its neighbouring stretches every instance of which is
                    // whole cast whole together, the rest drawn in full; a
                    // stretch past its fade not at all.
                    let parts = &self.retained[at as usize].gpu.parts
                        [run.parts.0 as usize..run.parts.1 as usize];
                    let whole = whole && dither == Dither::ALL;
                    let cast_whole = |(_, any, not): (u32, bool, bool)| whole && any && !not;
                    kept_ranges(
                        run.first,
                        stretches(&run, parts, e).map(|s| (s.0, cast_whole(s))),
                        |r| group_casters.push(caster(r, true)),
                    );
                    kept_ranges(
                        run.first,
                        stretches(&run, parts, e).map(|s| (s.0, (s.1 || s.2) && !cast_whole(s))),
                        |r| group_casters.push(caster(r, false)),
                    );
                    for k in 0..3 {
                        caster_box.0[k] = caster_box.0[k].min(run.centre[k] - run.half[k]);
                        caster_box.1[k] = caster_box.1[k].max(run.centre[k] + run.half[k]);
                    }
                }
                if !visible || !frustum.sees(run.centre, run.half) {
                    continue;
                }
                if (lag == 0.0 || !run.moves) && hidden(&occlusion, run.centre, run.half, &[0.0; 4])
                {
                    self.stats.occluded += 1;
                    continue;
                }
                if gpu.lit {
                    let c = super::vec3(run.centre[0], run.centre[1], run.centre[2]);
                    let depth = (c - eye).dot(forward);
                    let reach = super::vec3(run.half[0], run.half[1], run.half[2]).length();
                    receivers = (
                        receivers.0.min(depth - reach),
                        receivers.1.max(depth + reach),
                    );
                }
                let level = self.level_at(
                    run.mesh,
                    &mesh,
                    run.scale,
                    (run.centre, run.half),
                    &lod_view,
                );
                if level != run.mesh {
                    self.stats.simpler += run.count;
                }
                // The instances drawn whole by the program that drops no
                // fragment, where the material allows and any of them is
                // whole; the full program after it draws the rest.
                // A stretch past its fade is not drawn.
                let (material, pipeline, whole) = match self.painted(level) {
                    Some((m, g, quad)) => (m, g.pipeline(&quad, run.winding), None),
                    None => {
                        let index = gpu.pipeline(&mesh, run.winding);
                        let shift = gpu.whole_shift(&mesh).filter(|_| dither == Dither::ALL);
                        (material, index, shift.map(|s| index + s))
                    }
                };
                let drawn = move |(count, any, not): (u32, bool, bool)| match whole {
                    Some(_) => (count, any, not),
                    None => (count, false, any || not),
                };
                let parts = &self.retained[at as usize].gpu.parts
                    [run.parts.0 as usize..run.parts.1 as usize];
                let (any, not) = stretches(&run, parts, e)
                    .map(drawn)
                    .fold((false, false), |(a, n), (_, any, not)| (a || any, n || not));
                if !any && !not {
                    continue;
                }
                let first = self.dithered(backend, material, (dither, false), fill);
                let after = if any && not {
                    self.dithered(backend, material, (dither, true), fill)
                } else {
                    first
                };
                let draw = |material, pipeline, (from, to): (u32, u32)| Draw {
                    material,
                    mesh: level,
                    first: from,
                    count: to - from,
                    pipeline,
                    skin: None,
                    buffer: Some(buffer),
                    moves: run.moves,
                    indirect: None,
                };
                // Each stretch's neighbours drawn whole together where any
                // of them is, and in full where any is not.
                let parts = &self.retained[at as usize].gpu.parts
                    [run.parts.0 as usize..run.parts.1 as usize];
                if let Some(whole) = whole.filter(|_| any) {
                    kept_ranges(
                        run.first,
                        stretches(&run, parts, e).map(drawn).map(|s| (s.0, s.1)),
                        |r| draws.push(draw(first, whole, r)),
                    );
                }
                if not {
                    kept_ranges(
                        run.first,
                        stretches(&run, parts, e).map(drawn).map(|s| (s.0, s.2)),
                        |r| draws.push(draw(after, pipeline, r)),
                    );
                }
            }
        }
        self.held = held;
        self.evict_groups(backend);
        self.retire_dithered(backend, fill);
        // The body sets: each bucket's pages culled by their boxes, a run of
        // neighbouring pages seen a draw from the set's buffer, and runs of
        // up to `CAST_PAGES` pages cast into the cascades their boxes reach.
        // Only the pages drawn or cast from are written, after the fit.
        let mut held_bodies = core::mem::take(&mut self.held_bodies);
        let mut body_pages = core::mem::take(&mut self.body_pages);
        body_pages.clear();
        self.hold_bodies(backend, i as u32, &slot.frame, &mut held_bodies);
        for (k, (set, &at)) in slot.frame.bodies().zip(&held_bodies).enumerate() {
            for (b, bucket) in set.buckets.iter().enumerate() {
                let len = bucket.len as usize;
                let Some(gpu) = self.bodies[at as usize].buckets.get(b) else {
                    continue;
                };
                let (Some((buffer, _)), true) = (gpu.buffer, gpu.version == bucket.version) else {
                    continue;
                };
                if len == 0 {
                    continue;
                }
                let Some(Some(mesh)) = self.meshes.get(bucket.mesh.index()).copied() else {
                    continue;
                };
                let (material, gpu_material) = self.material(bucket.material);
                if gpu_material.alpha == Alpha::Blend {
                    continue;
                }
                let swaying = sway_margin(&gpu_material);
                let winding = if bucket.mirrored {
                    Winding::Mirrored
                } else {
                    Winding::Kept
                };
                let pipeline = gpu_material.pipeline(&mesh, winding);
                let cast_as = if gpu_material.casts_as_itself() {
                    material
                } else {
                    MaterialId::LIT
                };
                let pages = len.div_ceil(BODY_PAGE);
                let rows_of = |p: usize| (len - (p * BODY_PAGE).min(len)).min(BODY_PAGE) as u32;
                let of = |p0: usize, p1: usize| BodyPages {
                    set: k as u32,
                    bucket: b as u32,
                    pages: (p0 as u32, p1 as u32),
                };
                // A large bucket is culled row by row on the GPU, drawn
                // through what the kernel counts.
                // A swaying bucket is culled on the CPU, its boxes grown by
                // the wind's reach.
                let on_gpu = gpu_cull && len as u32 >= GPU_CULL_ROWS && swaying == 0.0;
                if on_gpu {
                    let gb = &self.bodies[at as usize].buckets[b];
                    let (centre, half) = gb.pages[1..pages]
                        .iter()
                        .fold((gb.pages[0].centre, gb.pages[0].half), |a, g| {
                            union(a, (g.centre, g.half))
                        });
                    if frustum.sees(centre, half) {
                        // The shadow is fitted to the pages in view, as the
                        // CPU's culling fits it.
                        if gpu_material.lit {
                            for g in gb.pages[..pages]
                                .iter()
                                .filter(|g| frustum.sees(g.centre, g.half))
                            {
                                let c = super::vec3(g.centre[0], g.centre[1], g.centre[2]);
                                let depth = (c - eye).dot(forward);
                                let reach = super::vec3(g.half[0], g.half[1], g.half[2]).length();
                                receivers = (
                                    receivers.0.min(depth - reach),
                                    receivers.1.max(depth + reach),
                                );
                            }
                        }
                        let moves = gb.pages.iter().any(|g| g.moves);
                        let pipeline = if gb.pages[..pages].iter().all(|g| g.whole) {
                            gpu_material.whole_pipeline(&mesh, winding)
                        } else {
                            pipeline
                        };
                        let first = kept_rows;
                        kept_rows += len as u32;
                        let h = mesh.bounds.half;
                        let c = mesh.bounds.centre;
                        let radius = (h[0] * h[0] + h[1] * h[1] + h[2] * h[2]).sqrt();
                        draws.push(Draw {
                            material,
                            mesh: bucket.mesh,
                            first,
                            count: len as u32,
                            pipeline,
                            skin: None,
                            buffer: Some(buffer),
                            moves,
                            indirect: Some(Indirect::Rows(slot.cull_jobs.len() as u32)),
                        });
                        slot.cull_jobs.push(CullJob {
                            source: Some(buffer),
                            cull: Cull::Rows {
                                rows: len as u32,
                                first,
                                from: 0,
                                sphere: [c[0], c[1], c[2], radius],
                            },
                            indices: mesh.count,
                        });
                        body_pages.push(of(0, pages));
                        self.stats.gpu_culled_buckets += 1;
                    } else {
                        self.stats.bodies_culled += len as u32;
                    }
                }
                // The pages seen, a draw a run of them at one level.
                let mut run: Option<(usize, [f32; 3], [f32; 3], MeshId)> = None;
                for p in (0..=pages).filter(|_| !on_gpu) {
                    let page = (p < pages).then(|| {
                        let mut g = self.bodies[at as usize].buckets[b].pages[p];
                        (g.centre, g.half) = grown((g.centre, g.half), swaying);
                        g
                    });
                    let level = page.map(|g| {
                        self.level_at(bucket.mesh, &mesh, g.scale, (g.centre, g.half), &lod_view)
                    });
                    let seen = match page.filter(|g| frustum.sees(g.centre, g.half)) {
                        Some(g)
                            if (lag == 0.0 || !g.moves)
                                && hidden(&occlusion, g.centre, g.half, &[0.0; 4]) =>
                        {
                            self.stats.occluded += 1;
                            None
                        }
                        seen => seen,
                    };
                    if page.is_some() {
                        if seen.is_some() {
                            self.stats.bodies += rows_of(p);
                        } else {
                            self.stats.bodies_culled += rows_of(p);
                        }
                    }
                    let level = level.unwrap_or(bucket.mesh);
                    if let Some(g) = seen {
                        match &mut run {
                            Some(r) if r.3 == level => {
                                (r.1, r.2) = union((r.1, r.2), (g.centre, g.half));
                                continue;
                            }
                            Some(_) => {}
                            None => {
                                run = Some((p, g.centre, g.half, level));
                                continue;
                            }
                        }
                    }
                    // A run ends at a page unseen or at another level; one
                    // seen at another level starts the next.
                    let next = seen.map(|g| (p, g.centre, g.half, level));
                    let Some((p0, centre, half, drawn)) = core::mem::replace(&mut run, next) else {
                        continue;
                    };
                    if drawn != bucket.mesh {
                        self.stats.simpler += (p0..p).map(rows_of).sum::<u32>();
                    }
                    if gpu_material.lit {
                        let c = super::vec3(centre[0], centre[1], centre[2]);
                        let depth = (c - eye).dot(forward);
                        let reach = super::vec3(half[0], half[1], half[2]).length();
                        receivers = (
                            receivers.0.min(depth - reach),
                            receivers.1.max(depth + reach),
                        );
                    }
                    let pages_of = &self.bodies[at as usize].buckets[b].pages[p0..p];
                    let (material, pipeline) = match self.painted(drawn) {
                        Some((m, g, quad)) => (m, g.pipeline(&quad, winding)),
                        None if pages_of.iter().all(|g| g.whole) => {
                            (material, gpu_material.whole_pipeline(&mesh, winding))
                        }
                        None => (material, pipeline),
                    };
                    draws.push(Draw {
                        material,
                        mesh: drawn,
                        first: (p0 * BODY_PAGE) as u32,
                        count: (p0..p).map(rows_of).sum(),
                        pipeline,
                        skin: None,
                        buffer: Some(buffer),
                        moves: pages_of.iter().any(|g| g.moves),
                        indirect: None,
                    });
                    body_pages.push(of(p0, p));
                }
                if !casting {
                    continue;
                }
                for p0 in (0..pages).step_by(CAST_PAGES) {
                    let p1 = (p0 + CAST_PAGES).min(pages);
                    let gpu = &self.bodies[at as usize].buckets[b];
                    let (centre, half) = grown(
                        gpu.pages[p0 + 1..p1]
                            .iter()
                            .fold((gpu.pages[p0].centre, gpu.pages[p0].half), |a, g| {
                                union(a, (g.centre, g.half))
                            }),
                        swaying,
                    );
                    let scale = gpu.pages[p0..p1].iter().fold(0.0f32, |s, g| s.max(g.scale));
                    let level = self.level_at(bucket.mesh, &mesh, scale, (centre, half), &lod_view);
                    let (material, whole) = match self.painted(level) {
                        Some((m, g, _)) => (m, g.whole()),
                        None => (cast_as, gpu_material.casts_whole()),
                    };
                    let whole = whole && gpu.pages[p0..p1].iter().all(|g| g.whole);
                    group_casters.push(GroupCaster {
                        buffer,
                        material,
                        mesh: level,
                        first: (p0 * BODY_PAGE) as u32,
                        count: (p0..p1).map(rows_of).sum(),
                        centre,
                        half,
                        pages: Some(of(p0, p1)),
                        written: gpu.pages[p0..p1].iter().fold(local::SEEN, |h, g| {
                            local::mix(local::mix(h, g.boxed as u32), (g.boxed >> 32) as u32)
                        }),
                        moves: gpu.pages[p0..p1].iter().any(|g| g.moves),
                        whole,
                    });
                    for k in 0..3 {
                        caster_box.0[k] = caster_box.0[k].min(centre[k] - half[k]);
                        caster_box.1[k] = caster_box.1[k].max(centre[k] + half[k]);
                    }
                }
            }
        }
        self.evict_bodies(backend);
        // A large still mesh placed a few times is culled by its clusters,
        // each placement a job and an indirect draw of its own.
        let mut kept_indices = 0u32;
        for d in (0..draws.len()).filter(|_| gpu_cull) {
            let draw = draws[d];
            let Some(Some(mesh)) = self.meshes.get(draw.mesh.index()).copied() else {
                continue;
            };
            let Some((clusters, count)) = mesh.clusters else {
                continue;
            };
            if draw.indirect.is_some() || draw.skin.is_some() || draw.count > CLUSTER_ROWS {
                continue;
            }
            // The wind moves a swaying mesh's clusters off their boxes and
            // turns their faces.
            let (_, drawn_in) = self.material(draw.material);
            if sway_margin(&drawn_in) > 0.0 {
                continue;
            }
            let cone = !drawn_in.double_sided;
            for r in 0..draw.count {
                let placed = Draw {
                    first: draw.first + r,
                    count: 1,
                    indirect: Some(Indirect::Clusters(slot.cull_jobs.len() as u32)),
                    ..draw
                };
                if r == 0 {
                    draws[d] = placed;
                } else {
                    draws.push(placed);
                }
                slot.cull_jobs.push(CullJob {
                    source: draw.buffer,
                    cull: Cull::Clusters {
                        mesh: clusters,
                        clusters: count,
                        row: draw.first + r,
                        out: kept_indices,
                        cone,
                    },
                    indices: mesh.count,
                });
                kept_indices += mesh.count;
                self.stats.gpu_clustered_draws += 1;
            }
        }
        if !slot.cull_jobs.is_empty() {
            let cull = cull_buffers(
                backend,
                slot.cull.take(),
                kept_rows,
                kept_indices,
                slot.cull_jobs.len() as u32,
            );
            let eye = [eye.x, eye.y, eye.z];
            let mut jobs = Vec::with_capacity(slot.cull_jobs.len() * JOB_BYTES);
            for (k, job) in slot.cull_jobs.iter().enumerate() {
                jobs.extend_from_slice(&job.record(
                    &frustum.planes(),
                    slot.frame.lag,
                    eye,
                    k as u32,
                    cull.index_base(),
                ));
            }
            backend.write_buffer(cull.jobs, 0, &jobs);
            slot.cull = Some(cull);
        }
        let opaque = draws.len();
        // The grass's tiles the view sees, drawn with the opaque meshes.
        slot.grass_tiles = (total, 0);
        slot.grass_near = 0;
        if let Some(grass) = &slot.frame.grass {
            let mut tiles = core::mem::take(&mut self.grass_scratch);
            tiles.clear();
            let e = slot.frame.camera.eye;
            let mut rest = core::mem::take(&mut self.grass_rest);
            let finest = grass.tiles(
                [e.x, e.y, e.z],
                &|c, h| frustum.sees(c, h),
                &mut tiles,
                &mut rest,
            );
            self.grass_rest = rest;
            for tile in &tiles {
                push(&mut scratch, tile);
            }
            slot.grass_tiles = (total, tiles.len() as u32);
            slot.grass_near = finest as u32;
            total += tiles.len() as u32;
            self.stats.instances += tiles.len() as u32;
            self.grass_scratch = tiles;
        }
        // A sky and the screen passes draw over an instance buffer too, when
        // nothing else fills it, and a frame that draws nothing still clears
        // its targets to its background.
        // A group's blended instances are drawn from its own buffer.
        if scratch.is_empty()
            && whole.is_empty()
            && blended.iter().all(|b| b.from.is_some())
            && glassy.is_empty()
        {
            push(&mut scratch, &SceneInstance::default());
            total += 1;
        }
        let camera = slot.frame.camera;
        let sprite_pipeline = match slot.frame.sprites() {
            [] => 0,
            _ => match self.mesh(backend, Shape::Plane.into()) {
                Some(plane) => self
                    .material(MaterialId::SPRITE)
                    .1
                    .pipeline(&plane, Winding::Kept),
                None => 0,
            },
        };
        for sprite in slot.frame.sprites() {
            if !frustum.sees(sprite.position.to_array(), [sprite.radius; 3]) {
                self.stats.culled += 1;
                continue;
            }
            let depth = (sprite.position - eye).dot(forward);
            let least = MIN_SPRITE_PIXELS * camera.pixel_at(depth, used[1]);
            blended.push(Blended {
                depth,
                material: MaterialId::SPRITE,
                mesh: Shape::Plane.into(),
                skin: None,
                instance: sprite.facing((right, up, forward), least),
                pipeline: sprite_pipeline,
                from: None,
            });
        }
        // The emitters' particles, a chunk an instance, each emitter's
        // drawn at its origin's depth.
        for emitter in slot.frame.particles() {
            let Some(Some(gpu)) = self.materials.get(emitter.particles.index()) else {
                continue;
            };
            let Some(look) = gpu.particles else {
                continue;
            };
            let Some((time, stop)) = look.times(emitter) else {
                continue;
            };
            let reach = look.reach + emitter.velocity.length() * look.life;
            if !frustum.sees(emitter.origin.to_array(), [reach; 3]) {
                self.stats.culled += 1;
                continue;
            }
            has_soft_particles |= look.soft;
            let depth = (emitter.origin - eye).dot(forward);
            let tint = premultiplied(emitter.tint);
            for first in (0..look.count).step_by(PARTICLE_CHUNK as usize) {
                blended.push(Blended {
                    depth,
                    material: emitter.particles,
                    mesh: Shape::Plane.into(),
                    skin: None,
                    instance: particle_chunk(
                        emitter.origin.to_array(),
                        emitter.direction.to_array(),
                        emitter.velocity.to_array(),
                        time,
                        emitter.seed,
                        first,
                        stop,
                        tint,
                    ),
                    pipeline: 0,
                    from: None,
                });
            }
        }
        // The splat clouds, each drawn whole at its centre's depth, its
        // splats sorted back to front along the view within it.
        slot.splat_sorts.clear();
        let sort_kernels = if slot.frame.splats().is_empty() {
            None
        } else {
            self.sort_kernels(backend)
        };
        for &(cloud, place) in slot.frame.splats() {
            let Some(Some(c)) = self.splat_clouds.get_mut(cloud.index()) else {
                continue;
            };
            let r = place.rows;
            let (centre, half) = c.bounds;
            let at = |i: usize| {
                r[i][0] * centre[0] + r[i][1] * centre[1] + r[i][2] * centre[2] + r[i][3]
            };
            let world = [at(0), at(1), at(2)];
            let reach = core::array::from_fn(|i| {
                r[i][0].abs() * half[0] + r[i][1].abs() * half[1] + r[i][2].abs() * half[2]
            });
            // Drawn once a fill, and cast once, each where it is first
            // pushed that does.
            let visible = c.drawn != self.fills && frustum.sees(world, reach);
            let casts = casting
                && c.cast != self.fills
                && place.color[3] > 0.0
                && slot.frame.casting_splats.contains(&cloud);
            if !visible && !casts {
                self.stats.culled += 1;
                continue;
            }
            let a = place.color[3];
            let tint = if a > 0.0 {
                [
                    place.color[0] / a,
                    place.color[1] / a,
                    place.color[2] / a,
                    a,
                ]
            } else {
                [0.0; 4]
            };
            let uniforms = SplatUniforms { rows: r, tint };
            if c.uniforms != Some(uniforms) {
                let mut bytes = [0u8; SplatUniforms::SIZE];
                uniforms.write_to(&mut bytes);
                if let Some(Some(gpu)) = self.materials.get(cloud.index()) {
                    backend.write_buffer(gpu.buffer, 0, &bytes);
                }
                c.uniforms = Some(uniforms);
            }
            if casts && c.casters(backend).is_some() {
                c.cast = self.fills;
                let stretch =
                    |j: usize| (r[0][j].powi(2) + r[1][j].powi(2) + r[2][j].powi(2)).sqrt();
                splat_casters.push(SplatCaster {
                    cloud,
                    rows: r,
                    scale: stretch(0).max(stretch(1)).max(stretch(2)).max(1e-12),
                    centre: world,
                    half: reach,
                });
                for k in 0..3 {
                    caster_box.0[k] = caster_box.0[k].min(world[k] - reach[k]);
                    caster_box.1[k] = caster_box.1[k].max(world[k] + reach[k]);
                }
            }
            if !visible {
                self.stats.culled += 1;
                continue;
            }
            c.drawn = self.fills;
            // Along the view in the cloud: the affine's transpose by it.
            let f = [forward.x, forward.y, forward.z];
            let along = core::array::from_fn(|j| r[0][j] * f[0] + r[1][j] * f[1] + r[2][j] * f[2]);
            // The eye in the cloud: through the affine's inverse.
            let seen_from = {
                let m = [
                    [r[0][0], r[0][1], r[0][2]],
                    [r[1][0], r[1][1], r[1][2]],
                    [r[2][0], r[2][1], r[2][2]],
                ];
                let e = [eye.x - r[0][3], eye.y - r[1][3], eye.z - r[2][3]];
                let cof = |i: usize, j: usize| {
                    let (a, b) = ((i + 1) % 3, (i + 2) % 3);
                    let (c, d) = ((j + 1) % 3, (j + 2) % 3);
                    m[a][c] * m[b][d] - m[a][d] * m[b][c]
                };
                let det = m[0][0] * cof(0, 0) + m[0][1] * cof(0, 1) + m[0][2] * cof(0, 2);
                let k = if det.abs() > 1e-20 { 1.0 / det } else { 0.0 };
                // The inverse is the cofactors' transpose over the determinant.
                core::array::from_fn(|i| {
                    (cof(0, i) * e[0] + cof(1, i) * e[1] + cof(2, i) * e[2]) * k
                })
            };
            let ordered = c.order(backend, along, seen_from, sort_kernels);
            if ordered.wrote {
                self.stats.uploaded += u64::from(c.len()) * SceneInstance::SIZE as u64;
            }
            slot.splat_sorts.extend(ordered.sort);
            self.stats.splats += c.len();
            let depth = (viso_math::Vec3::new(world[0], world[1], world[2]) - eye).dot(forward);
            blended.push(Blended {
                depth,
                material: cloud,
                mesh: Shape::Plane.into(),
                skin: None,
                instance: place,
                pipeline: 0,
                from: Some((c.buffer, 0, c.len(), false)),
            });
        }
        // The decals' boxes, drawn first of the blended, over the opaque.
        for &(material, instance) in slot.frame.decals() {
            if !self
                .materials
                .get(material.index())
                .is_some_and(|m| m.is_some_and(|m| m.decal))
            {
                continue;
            }
            let r = instance.rows;
            let half = core::array::from_fn(|i| r[i][0].abs() + r[i][1].abs() + r[i][2].abs());
            if !frustum.sees([r[0][3], r[1][3], r[2][3]], half) {
                self.stats.culled += 1;
                continue;
            }
            has_decals = true;
            blended.push(Blended {
                depth: f32::MAX,
                material,
                mesh: Shape::Cube.into(),
                skin: None,
                instance,
                pipeline: 0,
                from: None,
            });
        }
        if has_decals {
            self.mesh(backend, Shape::Cube.into());
        }
        // The lines, after every other blended draw: those hidden behind
        // the opaque surfaces, then those over everything.
        let (lines, over) = slot.frame.lines();
        if !lines.is_empty() || !over.is_empty() {
            let [hidden, shown] = self.line_materials(backend);
            for (material, depth, all) in [(hidden, -1e30, lines), (shown, f32::MIN, over)] {
                for &instance in all {
                    // One of the view: its anchor, a share of the view,
                    // as the pixel it is.
                    let mut instance = instance;
                    if instance.rows[2][3] > 0.5 {
                        instance.rows[2][0] *= used[0] as f32;
                        instance.rows[2][1] *= used[1] as f32;
                    }
                    blended.push(Blended {
                        depth,
                        material,
                        mesh: Shape::Plane.into(),
                        skin: None,
                        instance,
                        pipeline: 0,
                        from: None,
                    });
                }
            }
        }
        if !blended.is_empty() {
            self.mesh(backend, Shape::Plane.into());
            // Back to front, so each blends over what is behind it; a run of
            // one mesh in one material is one draw.
            blended.sort_by(|a, b| b.depth.total_cmp(&a.depth));
            for b in &blended {
                if let Some((buffer, first, count, moves)) = b.from {
                    match draws.last_mut() {
                        Some(d)
                            if d.buffer == Some(buffer)
                                && d.indirect.is_none()
                                && d.skin.is_none()
                                && d.pipeline == b.pipeline
                                && d.material == b.material
                                && d.mesh == b.mesh
                                && d.first + d.count == first =>
                        {
                            d.count += count;
                            d.moves |= moves;
                        }
                        _ => draws.push(Draw {
                            material: b.material,
                            mesh: b.mesh,
                            first,
                            count,
                            pipeline: b.pipeline,
                            skin: None,
                            buffer: Some(buffer),
                            moves,
                            indirect: None,
                        }),
                    }
                    continue;
                }
                push(&mut scratch, &b.instance);
                let pipeline = b.pipeline;
                match draws.last_mut() {
                    Some(d)
                        if b.skin.is_none()
                            && d.skin.is_none()
                            && d.buffer.is_none()
                            && d.pipeline == pipeline
                            && d.material == b.material
                            && d.mesh == b.mesh
                            && d.first + d.count == total =>
                    {
                        d.count += 1;
                        d.moves |= moved(&b.instance);
                    }
                    _ => draws.push(Draw {
                        material: b.material,
                        mesh: b.mesh,
                        first: total,
                        count: 1,
                        pipeline,
                        skin: b.skin,
                        buffer: None,
                        moves: moved(&b.instance),
                        indirect: None,
                    }),
                }
                total += 1;
            }
        }
        // The glass, after the rest, front to back: each hides the glass
        // behind it.
        let glass_first = draws.len();
        glassy.sort_by(|a, b| a.depth.total_cmp(&b.depth));
        for b in &glassy {
            push(&mut scratch, &b.instance);
            let after = draws.len() > glass_first;
            match draws.last_mut() {
                Some(d)
                    if after
                        && b.skin.is_none()
                        && d.skin.is_none()
                        && d.buffer.is_none()
                        && d.pipeline == b.pipeline
                        && d.material == b.material
                        && d.mesh == b.mesh
                        && d.first + d.count == total =>
                {
                    d.count += 1;
                    d.moves |= moved(&b.instance);
                }
                _ => draws.push(Draw {
                    material: b.material,
                    mesh: b.mesh,
                    first: total,
                    count: 1,
                    pipeline: b.pipeline,
                    skin: b.skin,
                    buffer: None,
                    moves: moved(&b.instance),
                    indirect: None,
                }),
            }
            total += 1;
        }
        // The groups' glass, drawn from their own buffers.
        draws.append(&mut group_glass);
        // What the frame highlights, after the rest, drawn into the
        // highlight's mask alone.
        let mut highlights = core::mem::take(&mut slot.highlights);
        highlights.clear();
        if slot.frame.post.highlight.on() {
            for &(mesh_id, material, instance) in slot.frame.highlights() {
                let Some(mesh) = self.mesh(backend, mesh_id).filter(|m| !m.skinned) else {
                    continue;
                };
                let (centre, half) = mesh.bounds.placed(&instance);
                if !frustum.sees(centre, half) {
                    continue;
                }
                let (material, _) = self.material(material);
                push(&mut scratch, &instance);
                match highlights.last_mut() {
                    Some(d)
                        if d.mesh == mesh_id
                            && d.material == material
                            && d.first + d.count == total =>
                    {
                        d.count += 1;
                    }
                    _ => highlights.push(Draw {
                        material,
                        mesh: mesh_id,
                        first: total,
                        count: 1,
                        pipeline: 0,
                        skin: None,
                        buffer: None,
                        moves: false,
                        indirect: None,
                    }),
                }
                total += 1;
            }
        }
        // The shadow: cascades fitted to the receivers within its reach,
        // each drawing the casters that reach its tile, a run of one mesh
        // cast as one material a draw.
        let mut shadow_draws = core::mem::take(&mut slot.shadow_draws);
        shadow_draws.clear();
        let near = receivers.0.max(camera.near);
        let far = receivers.1.min(shadows.distance);
        let mut fitted_shadow: Option<ShadowFit> = None;
        slot.shadow_keeps = false;
        let grass_casts = slot.grass_near > 0;
        if !casters.is_empty()
            || !group_casters.is_empty()
            || !splat_casters.is_empty()
            || grass_casts
        {
            let d = lighting.direction;
            let light = if d.length() > 1e-6 {
                d.normalize()
            } else {
                super::vec3(0.0, 1.0, 0.0)
            };
            let cascades = (sun_casts && far > near).then(|| {
                shadow::fit(
                    &camera,
                    aspect,
                    light.to_array(),
                    (near, far),
                    caster_box,
                    tile,
                )
            });
            let mut fit = ShadowFit {
                cascades,
                local,
                tile,
            };
            // A light's view is kept where the atlas holds it as drawn
            // before, seeing the same: its light and tile alike, and its
            // casters each where they were, none posed by joints, fading,
            // moving in a body set or moving with the clock.
            let same_atlas = slot
                .shadow
                .is_some_and(|t| t.tile == fit.tile && t.rows == fit.rows());
            // What a view's key holds of the material a caster casts as: the
            // generation it was made at and its cut's parameters, and whether
            // it moves with the clock, swayed by a wind that blows or cut by a
            // hook passed the time.
            let calm = slot.frame.wind.uniforms()[0] == [0.0; 4];
            let cast_as = |seen: u64, material: MaterialId| -> (u64, bool) {
                let Some(Some(gpu)) = self.materials.get(material.index()) else {
                    return (seen, false);
                };
                let sways = !calm && gpu.uniforms.flags() & MATERIAL_SWAY != 0;
                if !gpu.cuts {
                    return (local::mix(seen, gpu.generation), sways);
                }
                let ticks = gpu
                    .hooks
                    .and_then(|k| self.hooked.get(usize::from(k)))
                    .is_some_and(|h| h.hooks.reads_time(viso_shader::program::Hook::Clip));
                let seen = gpu
                    .params
                    .iter()
                    .flatten()
                    .map(|v| v.to_bits())
                    .fold(local::mix(seen, gpu.generation), local::mix);
                (seen, sways || ticks)
            };
            casters.sort_unstable_by_key(|c| (c.skin, c.material.index(), c.mesh, c.whole));
            for cascade in 0..SHADOW_TILES {
                let view = cascade.checked_sub(SHADOW_CASCADES);
                if view.is_some_and(|v| fit.local[v].is_none()) {
                    continue;
                }
                let scissor = fit.texels(cascade);
                let (scratch_at, draws_at, total_at) = (scratch.len(), shadow_draws.len(), total);
                let mut seen = view
                    .and_then(|v| fit.local[v])
                    .map_or(local::SEEN, |v| v.seen);
                let mut moving = false;
                for c in &casters {
                    if !fit.reaches(cascade, c.centre, c.half) {
                        continue;
                    }
                    if view.is_some() {
                        let i = &c.instance;
                        moving |= c.skin.is_some() || i.motion[3] > 0.0;
                        seen = i
                            .rows
                            .iter()
                            .flatten()
                            .chain(&i.color)
                            .chain(&i.motion)
                            .map(|v| v.to_bits())
                            .chain([c.mesh.index() as u32, c.material.index() as u32])
                            .fold(seen, local::mix);
                        let (look, ticks) = cast_as(seen, c.material);
                        seen = look;
                        moving |= ticks;
                    }
                    push(&mut scratch, &c.instance);
                    match shadow_draws.last_mut() {
                        Some(d)
                            if c.skin.is_none()
                                && d.skin.is_none()
                                && d.buffer.is_none()
                                && d.cascade == cascade
                                && d.material == c.material
                                && d.mesh == c.mesh
                                && d.whole == c.whole
                                && d.first + d.count == total =>
                        {
                            d.count += 1;
                        }
                        _ => shadow_draws.push(ShadowDraw {
                            cascade,
                            scissor,
                            material: c.material,
                            mesh: c.mesh,
                            first: total,
                            count: 1,
                            skin: c.skin,
                            buffer: None,
                            splats: false,
                            grass: false,
                            whole: c.whole,
                        }),
                    }
                    total += 1;
                }
                for c in &group_casters {
                    if fit.reaches(cascade, c.centre, c.half) {
                        if view.is_some() {
                            moving |= c.moves;
                            seen = [c.buffer.index, c.buffer.generation, c.first, c.count]
                                .into_iter()
                                .chain([c.written as u32, (c.written >> 32) as u32])
                                .chain([c.mesh.index() as u32, c.material.index() as u32])
                                .chain(c.centre.iter().chain(&c.half).map(|v| v.to_bits()))
                                .fold(seen, local::mix);
                            let (look, ticks) = cast_as(seen, c.material);
                            seen = look;
                            moving |= ticks;
                        }
                        body_pages.extend(c.pages);
                        shadow_draws.push(ShadowDraw {
                            cascade,
                            scissor,
                            material: c.material,
                            mesh: c.mesh,
                            first: c.first,
                            count: c.count,
                            skin: None,
                            buffer: Some(c.buffer),
                            splats: false,
                            grass: false,
                            whole: c.whole,
                        });
                    }
                }
                // Each casting cloud's chunks that reach the tile, of the
                // coarsest level its texels cannot tell from its splats.
                for c in &splat_casters {
                    if !fit.reaches(cascade, c.centre, c.half) {
                        continue;
                    }
                    let Some(Some(cloud)) = self.splat_clouds.get(c.cloud.index()) else {
                        continue;
                    };
                    let Some(levels) = cloud.made_casters() else {
                        continue;
                    };
                    if view.is_some() {
                        seen = c
                            .rows
                            .iter()
                            .flatten()
                            .map(|v| v.to_bits())
                            .chain([c.cloud.index() as u32])
                            .fold(seen, local::mix);
                        seen = cast_as(seen, c.cloud).0;
                    }
                    let cell = fit
                        .texel(cascade)
                        .map_or(0.0, |t| SPLAT_CELL_TEXELS * t / c.scale);
                    let r = c.rows;
                    let mut run: Option<(u32, u32)> = None;
                    let mut flush = |run: &mut Option<(u32, u32)>| {
                        if let Some((first, count)) = run.take() {
                            shadow_draws.push(ShadowDraw {
                                cascade,
                                scissor,
                                material: c.cloud,
                                mesh: Shape::Plane.into(),
                                first,
                                count,
                                skin: None,
                                buffer: Some(levels.buffer),
                                splats: true,
                                grass: false,
                                whole: false,
                            });
                        }
                    };
                    for chunk in &levels.level(cell).chunks {
                        let (m, h) = (chunk.centre, chunk.half);
                        let centre = core::array::from_fn(|i| {
                            r[i][0] * m[0] + r[i][1] * m[1] + r[i][2] * m[2] + r[i][3]
                        });
                        let half = core::array::from_fn(|i| {
                            r[i][0].abs() * h[0] + r[i][1].abs() * h[1] + r[i][2].abs() * h[2]
                        });
                        if !fit.reaches(cascade, centre, half) {
                            flush(&mut run);
                            continue;
                        }
                        match &mut run {
                            Some((first, count)) if *first + *count == chunk.first => {
                                *count += chunk.count;
                            }
                            _ => {
                                flush(&mut run);
                                run = Some((chunk.first, chunk.count));
                            }
                        }
                    }
                    flush(&mut run);
                }
                // The grass casts into the nearest cascade alone: farther
                // out a texel is wider than its blades.
                if cascade == 0 && grass_casts && fit.cascades.is_some() {
                    shadow_draws.push(ShadowDraw {
                        cascade,
                        scissor,
                        material: MaterialId::LIT,
                        mesh: Shape::Plane.into(),
                        first: slot.grass_tiles.0,
                        count: slot.grass_near,
                        skin: None,
                        buffer: None,
                        splats: false,
                        grass: true,
                        whole: false,
                    });
                }
                // The whole casters first: the fragments of the rest, which
                // may drop theirs, behind them go untested no further.
                shadow_draws[draws_at..].sort_by_key(|d| !d.whole);
                if let Some(v) = view.and_then(|v| fit.local[v].as_mut()) {
                    v.seen = seen;
                    v.kept = same_atlas && !moving && slot.local.drawn.contains(&seen);
                    if v.kept {
                        scratch.truncate(scratch_at);
                        shadow_draws.truncate(draws_at);
                        total = total_at;
                    }
                }
            }
            // Where the pass keeps the atlas, a quad first clears each tile
            // it draws anew to nothing nearer than the light's range.
            let views = || fit.local.iter().flatten();
            slot.shadow_keeps = views().any(|v| v.kept);
            if slot.shadow_keeps {
                let mut clears = core::mem::take(&mut self.clears);
                clears.clear();
                let at = total;
                push(&mut scratch, &CLEARING);
                let tile = fit.tile;
                let block = fit.cascades.map(|_| [0, 0, 2 * tile, 2 * tile]);
                for scissor in block
                    .into_iter()
                    .chain(views().filter(|v| !v.kept).map(|v| v.rect))
                {
                    clears.push(ShadowDraw {
                        cascade: CLEAR_FRAME,
                        scissor,
                        material: MaterialId::LIT,
                        mesh: Shape::Plane.into(),
                        first: at,
                        count: 1,
                        skin: None,
                        buffer: None,
                        splats: false,
                        grass: false,
                        whole: false,
                    });
                }
                shadow_draws.splice(0..0, clears.iter().copied());
                self.clears = clears;
                self.mesh(backend, Shape::Plane.into());
            }
            slot.local.pending.clear();
            slot.local.pending.extend(views().map(|v| v.seen));
            self.stats.shadow_views += views().count() as u32;
            self.stats.shadow_views_kept += views().filter(|v| v.kept).count() as u32;
            if !shadow_draws.is_empty() || slot.shadow_keeps {
                fitted_shadow = Some(fit);
            }
        }
        self.write_bodies(backend, &slot.frame, &held_bodies, &body_pages);
        self.held_bodies = held_bodies;
        self.body_pages = body_pages;
        self.stats.occluders += occlusion.occluders();
        self.occlusion = occlusion;
        let written = scratch.len()
            + whole
                .iter()
                .map(|&(_, b)| slot.frame.batch(b).len() * SceneInstance::SIZE)
                .sum::<usize>();
        if written > 0 {
            slot.ring_at = (slot.ring_at + 1) % INSTANCE_RING;
            let at = slot.ring_at;
            let buffer = match slot.ring[at] {
                Some((buffer, capacity)) if capacity >= written => buffer,
                old => {
                    if let Some((buffer, _)) = old {
                        backend.destroy_buffer(buffer);
                    }
                    let capacity = written.next_power_of_two();
                    let buffer = backend.create_buffer(&BufferDesc {
                        size: capacity,
                        usage: BufferUsage::INSTANCE
                            | BufferUsage::STORAGE
                            | BufferUsage::CPU_WRITE,
                        label: "scene-instances",
                    });
                    slot.ring[at] = Some((buffer, capacity));
                    buffer
                }
            };
            slot.instances = slot.ring[at];
            // The scratch around the whole batches, each written where it
            // was set aside.
            let (mut from, mut to) = (0, 0);
            for &(at, b) in &whole {
                if at > from {
                    backend.write_buffer(buffer, to, &scratch[from..at]);
                    to += at - from;
                }
                let bytes = instance_bytes(slot.frame.batch(b));
                backend.write_buffer(buffer, to, bytes);
                (from, to) = (at, to + bytes.len());
            }
            if scratch.len() > from {
                backend.write_buffer(buffer, to, &scratch[from..]);
            }
            self.stats.uploaded += written as u64;
        }
        // The shadow atlas: made for the tile the fit needs, let go of when
        // nothing casts.
        let shadow_texture = match fitted_shadow {
            Some(fit) => match slot.shadow {
                Some(t) if t.tile == fit.tile && t.rows == fit.rows() => Some(t.color),
                old => {
                    if let Some(old) = old {
                        backend.destroy_texture(old.color);
                        backend.destroy_texture(old.depth);
                    }
                    slot.local.drawn.clear();
                    let (tile, rows) = (fit.tile, fit.rows());
                    let texture = |backend: &mut B, format, label| {
                        backend.create_texture(&TextureDesc {
                            width: tile * 2,
                            height: tile * rows / 2,
                            format,
                            render_target: true,
                            label,
                        })
                    };
                    let targets = ShadowTargets {
                        color: texture(backend, SHADOW_FORMAT, "scene-shadow"),
                        depth: texture(backend, TextureFormat::Depth32Float, "scene-shadow-depth"),
                        tile,
                        rows,
                    };
                    slot.shadow = Some(targets);
                    Some(targets.color)
                }
            },
            None => {
                if let Some(old) = slot.shadow.take() {
                    backend.destroy_texture(old.color);
                    backend.destroy_texture(old.depth);
                }
                slot.local.drawn.clear();
                None
            }
        };
        // The frame's uniforms and environment.
        let env = self.environment(&slot.frame);
        let env_texture = match &slot.env {
            Some((texture, held)) if Arc::ptr_eq(held, &env) => *texture,
            held => {
                // A frame in flight may still sample the old atlas: it is
                // retired with every group that binds it.
                if let Some((old, _)) = held {
                    backend.destroy_texture(*old);
                }
                let texture = backend.create_texture(&TextureDesc {
                    width: ENV_WIDTH,
                    height: ENV_HEIGHT,
                    format: TextureFormat::Rgba16Float,
                    render_target: false,
                    label: "scene-environment",
                });
                backend.write_texture(
                    texture,
                    0,
                    0,
                    ENV_WIDTH,
                    ENV_HEIGHT,
                    &half_bytes(&env.texels),
                );
                self.stats.environments += 1;
                slot.env = Some((texture, Arc::clone(&env)));
                texture
            }
        };
        let shared = self.shared(backend);
        let new_frame = |backend: &mut B, label| {
            backend.create_buffer(&BufferDesc {
                size: FrameUniforms::SIZE,
                usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
                label,
            })
        };
        // Room for two blocks, one an eye of a frame both see.
        let frame_buffer = match slot.uniforms {
            Some(buffer) => buffer,
            None => *slot.uniforms.insert(backend.create_buffer(&BufferDesc {
                size: 2 * FrameUniforms::SIZE,
                usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
                label: "scene-frame",
            })),
        };
        // The ambient occlusion: half the targets' size, made while an
        // opaque lit mesh is drawn, let go of otherwise.
        let occlusion = lighting.occlusion;
        let gi = lighting.gi;
        let mirrors = lighting.screen_reflections;
        // Water reads the view's depth, which the occlusion's targets hold.
        let water = slot.frame.water;
        let traces = water.is_some_and(|w| w.reflection_steps > 0);
        let occluding = water.is_some()
            || (occlusion.strength > 0.0 || gi.strength > 0.0 || mirrors.on())
                && draws[..opaque]
                    .iter()
                    .any(|d| self.material(d.material).1.lit);
        let ao_size = size.map(|n| (n / 2).max(1));
        if slot.occlusion.is_some_and(|t| {
            !occluding
                || t.size != ao_size
                || t.reflect.is_some() != mirrors.on()
                || t.water.is_some() != traces
        }) {
            let old = slot.occlusion.take().expect("checked");
            release_occlusion(backend, old);
            for (_, group) in [slot.gi_group.take(), slot.ssr_group.take()]
                .into_iter()
                .flatten()
            {
                backend.destroy_bind_group(group);
            }
            for group in slot
                .water_trace_group
                .take()
                .map(|(_, g)| g)
                .into_iter()
                .chain(slot.water_group.take().map(|(_, g)| g))
            {
                backend.destroy_bind_group(group);
            }
        }
        if occluding {
            let blocks = *slot.occlusion_blocks.get_or_insert_with(|| {
                [(); 2 + AO_LEVELS + SSR_LEVELS].map(|_| {
                    backend.create_buffer(&BufferDesc {
                        size: AoUniforms::SIZE,
                        usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
                        label: "scene-occlusion",
                    })
                })
            });
            if slot.occlusion.is_none() {
                let texture = |backend: &mut B, format, label| {
                    backend.create_texture(&TextureDesc {
                        width: ao_size[0],
                        height: ao_size[1],
                        format,
                        render_target: true,
                        label,
                    })
                };
                let view_depth = texture(backend, SHADOW_FORMAT, "scene-view-depth");
                let depth = texture(
                    backend,
                    TextureFormat::Depth32Float,
                    "scene-occlusion-depth",
                );
                let occlusion = texture(backend, SHADOW_FORMAT, "scene-occlusion");
                let across = texture(backend, SHADOW_FORMAT, "scene-occlusion-across");
                let light = texture(backend, SHADOW_FORMAT, "scene-bounced-light");
                let reflect_format = reflect_format(backend);
                let reflect = mirrors
                    .on()
                    .then(|| texture(backend, reflect_format, "scene-reflections"));
                let water_reflect =
                    traces.then(|| texture(backend, reflect_format, "scene-water-reflections"));
                // A group of `block` reading `read`, `first` in slot 0 and
                // the coarser levels in slots 1 to 3 through the nearest
                // sampler where given.
                let group = |backend: &mut B,
                             block: BufferId,
                             read: TextureId,
                             first: TextureId,
                             levels: Option<[TextureId; AO_LEVELS]>| {
                    let mut bindings = vec![
                        Binding::Uniform(frame_buffer),
                        Binding::Uniform(block),
                        Binding::Uniform(shared.spare),
                        Binding::Texture(first),
                    ];
                    let coarser = levels.unwrap_or([shared.white; AO_LEVELS]);
                    bindings.extend(coarser.map(Binding::Texture));
                    bindings.extend([Binding::Texture(shared.white); 5 - AO_LEVELS]);
                    bindings.extend([
                        Binding::Texture(read),
                        Binding::Texture(shared.white),
                        Binding::Texture(shared.white),
                        Binding::Texture(shared.white),
                        Binding::Sampler(if levels.is_some() {
                            shared.point
                        } else {
                            shared.linear
                        }),
                        Binding::Sampler(shared.linear),
                        Binding::Sampler(shared.point),
                    ]);
                    backend.create_bind_group(&BindGroupDesc {
                        label: "scene-occlusion",
                        bindings,
                    })
                };
                // Each coarser level half the one before, drawn from it.
                let mut level_size = ao_size;
                let mut finer = view_depth;
                let levels: [AoLevel; AO_LEVELS] = core::array::from_fn(|k| {
                    level_size = level_size.map(|n| n.div_ceil(2));
                    let [width, height] = level_size;
                    let made = |backend: &mut B, format, label| {
                        backend.create_texture(&TextureDesc {
                            width,
                            height,
                            format,
                            render_target: true,
                            label,
                        })
                    };
                    let texture = made(backend, SHADOW_FORMAT, "scene-view-depth-level");
                    let depth = made(
                        backend,
                        TextureFormat::Depth32Float,
                        "scene-view-depth-level-depth",
                    );
                    let level = AoLevel {
                        texture,
                        depth,
                        size: level_size,
                        group: group(backend, blocks[2 + k], finer, shared.white, None),
                    };
                    finer = texture;
                    level
                });
                // The nearest depth's levels, each from the one before.
                let nearest = mirrors.on().then(|| {
                    let mut level_size = ao_size;
                    let mut finer = view_depth;
                    core::array::from_fn(|k| {
                        level_size = level_size.map(|n| n.div_ceil(2));
                        let [width, height] = level_size;
                        let made = |backend: &mut B, format, label| {
                            backend.create_texture(&TextureDesc {
                                width,
                                height,
                                format,
                                render_target: true,
                                label,
                            })
                        };
                        let texture = made(backend, SHADOW_FORMAT, "scene-nearest-depth-level");
                        let depth = made(
                            backend,
                            TextureFormat::Depth32Float,
                            "scene-nearest-depth-level-depth",
                        );
                        let level = AoLevel {
                            texture,
                            depth,
                            size: level_size,
                            group: group(
                                backend,
                                blocks[2 + AO_LEVELS + k],
                                finer,
                                shared.white,
                                None,
                            ),
                        };
                        finer = texture;
                        level
                    })
                });
                let groups = [
                    group(
                        backend,
                        blocks[0],
                        view_depth,
                        shared.white,
                        Some(levels.map(|l| l.texture)),
                    ),
                    group(backend, blocks[0], occlusion, shared.white, None),
                    group(backend, blocks[1], across, light, None),
                ];
                slot.occlusion = Some(OcclusionTargets {
                    view_depth,
                    depth,
                    occlusion,
                    across,
                    light,
                    reflect,
                    water: water_reflect,
                    size: ao_size,
                    groups,
                    levels,
                    nearest,
                });
            }
            let programs = [
                SceneProgram::Ao,
                SceneProgram::AoBlur,
                SceneProgram::Gi,
                SceneProgram::Ssr,
                SceneProgram::AoDepthDown,
                SceneProgram::SsrDepthDown,
            ];
            for (k, program) in programs.into_iter().enumerate() {
                let wanted = match program {
                    SceneProgram::Gi => gi.strength > 0.0,
                    SceneProgram::Ssr | SceneProgram::SsrDepthDown => mirrors.on(),
                    _ => true,
                };
                if wanted {
                    self.ao_pipelines[k].get_or_insert_with(|| ao_pipeline(backend, program));
                }
            }
            for d in &draws[..opaque] {
                if let Some(Some(mesh)) = self.meshes.get(d.mesh.index()) {
                    let key = self.depth_key(mesh, (d.material, drops_none(d.pipeline)));
                    self.depth_made(backend, key);
                }
            }
        }
        // The light map, made by the first fill that lights with any or
        // reads probes.
        if (!lit.is_empty() || slot.frame.probes.is_some()) && slot.light_map.is_none() {
            slot.probes_written = None;
            slot.light_map = Some(backend.create_texture(&TextureDesc {
                width: LIGHT_MAP_WIDTH,
                height: LIGHT_MAP_HEIGHT,
                format: TextureFormat::Rgba32Float,
                // Probes traced on the device are packed into it.
                render_target: true,
                label: "scene-lights",
            }));
        }
        let bound = [
            env_texture,
            shadow_texture.unwrap_or(shared.white),
            slot.occlusion.map_or(shared.white, |t| t.occlusion),
            slot.light_map.unwrap_or(shared.white),
            slot.occlusion
                .and_then(|t| t.reflect)
                .unwrap_or(shared.white),
        ];
        if slot.bound != Some(bound) {
            for (_, group) in slot.groups.iter_mut().filter_map(Option::take) {
                backend.destroy_bind_group(group);
            }
            for (_, _, group) in slot.skin_groups.iter_mut().filter_map(Option::take) {
                backend.destroy_bind_group(group);
            }
            slot.bound = Some(bound);
        }
        let fitted = fit_view(&view_proj, used, size);
        // With TAA the frame is drawn a sub-pixel step aside each fill,
        // an accumulation's sample along a sequence that does not repeat.
        let jitter = match post.accumulate {
            Some(n) => post::sample_jitter(n),
            None => post::jitter(slot.taa_fills),
        };
        let drawn = if post.resolves() {
            jitter_view(&fitted, jitter, size)
        } else {
            fitted
        };
        let mut uniforms = slot.frame.uniforms(&drawn, &env.sh);
        uniforms.inv_view_proj = fitted.invert().v;
        uniforms.ambient[3] = f32::from(u8::from(hdr));
        // The lights' clusters, written into the light map.
        let mut light_map = core::mem::take(&mut self.light_map);
        light_map.build(
            &mut uniforms,
            &lights,
            &lit,
            (eye, [right, up, forward], camera.near),
        );
        let mut bytes = [0u8; FrameUniforms::SIZE];
        if let Some(fit) = &fitted_shadow {
            slot.shadow_frames.resize(SHADOW_FRAMES, None);
            for (c, frame) in slot.shadow_frames.iter_mut().enumerate() {
                let made = frame.is_none();
                let buffer = *frame.get_or_insert_with(|| new_frame(backend, "scene-shadow-frame"));
                // Each tile drawn into anew gets its frame, a tile nothing
                // is drawn into one that places nothing; a caster lags as
                // the frame does, and fades by its distance from the
                // frame's eye, not the light's.
                let caster_frame = match c.checked_sub(SHADOW_CASCADES) {
                    _ if c == CLEAR_FRAME => {
                        if !made {
                            continue;
                        }
                        FrameUniforms {
                            view_proj: CLEARING_VIEW,
                            ..FrameUniforms::default()
                        }
                    }
                    Some(v) if !made && fit.local[v].is_none_or(|v| v.kept) => continue,
                    // The atlas's texel, which a splat's footprint is
                    // measured in.
                    _ => FrameUniforms {
                        view_proj: fit.clip(c).map_or([0.0; 16], |m| m.v),
                        camera: uniforms.camera,
                        motion: uniforms.motion,
                        // What sways, swaying alike; hooks at the frame's
                        // time.
                        wind: uniforms.wind,
                        occlusion: [
                            0.0,
                            1.0 / (2 * fit.tile) as f32,
                            2.0 / (fit.tile * fit.rows()) as f32,
                            0.0,
                        ],
                        ..FrameUniforms::default()
                    },
                };
                caster_frame.write_to(&mut bytes);
                backend.write_buffer(buffer, 0, &bytes);
            }
            let strength = shadows.strength.min(1.0);
            let mut sun = 0.0;
            if let Some(cascades) = &fit.cascades {
                for (c, cascade) in cascades.iter().enumerate() {
                    uniforms.shadow[c * 4..c * 4 + 3].copy_from_slice(&cascade.rows);
                    uniforms.shadow[c * 4 + 3] = [
                        cascade.bias,
                        cascade.texel,
                        cascade.grid[0],
                        cascade.grid[1],
                    ];
                }
                sun = strength;
            }
            // Each casting light's views in the light map's shadow row, a
            // point light's six in a run, and its record pointing at them.
            let mut run: Option<(usize, usize, usize)> = None;
            for (s, v) in fit
                .local
                .iter()
                .enumerate()
                .filter_map(|(s, v)| Some((s, (*v)?)))
            {
                let r = v.shadow.rows;
                light_map.view(
                    s,
                    [
                        r[0],
                        r[1],
                        r[2],
                        r[3],
                        fit.rect(SHADOW_CASCADES + s),
                        [
                            v.shadow.texel,
                            v.shadow.bias,
                            1.0 / v.rect[2] as f32,
                            strength,
                        ],
                    ],
                );
                run = match run {
                    Some((k, first, n)) if k == v.light => Some((k, first, n + 1)),
                    done => {
                        if let Some((k, first, n)) = done {
                            light_map.cast(k, first, n);
                        }
                        Some((v.light, s, 1))
                    }
                };
            }
            if let Some((k, first, n)) = run {
                light_map.cast(k, first, n);
            }
            let debug = f32::from(u8::from(shadows.debug));
            uniforms.shadow_params = [sun, 1.0 / fit.tile as f32, shadows.softness, debug];
            uniforms.shadow_atlas = [0.5, 2.0 / fit.rows() as f32, 0.0, 0.0];
        }
        // The probes' rows, written when they changed: packed on the
        // device where it traces them.
        if let (Some(map), Some(grid)) = (slot.light_map, &slot.frame.probes)
            && slot.probes_written != Some(grid.key)
            && let Some(device) = &grid.device
        {
            if self.probes_on_device(backend, device, map) {
                slot.probes_written = Some(grid.key);
            }
        } else if let (Some(map), Some(grid)) = (slot.light_map, &slot.frame.probes)
            && slot.probes_written != Some(grid.key)
        {
            let w = LIGHT_MAP_WIDTH as usize;
            let rows = grid.texels.len().div_ceil(w);
            let mut bytes = vec![0u8; rows * w * 16];
            for (out, texel) in bytes.as_chunks_mut::<16>().0.iter_mut().zip(&grid.texels) {
                for (o, v) in out.as_chunks_mut::<4>().0.iter_mut().zip(texel) {
                    o.copy_from_slice(&v.to_le_bytes());
                }
            }
            backend.write_texture(
                map,
                0,
                LIGHT_MAP_PROBE_ROW,
                LIGHT_MAP_WIDTH,
                rows as u32,
                &bytes,
            );
            self.stats.uploaded += bytes.len() as u64;
            slot.probes_written = Some(grid.key);
        }
        if let Some(map) = slot.light_map {
            for (x, y, w, h, bytes) in light_map.regions() {
                backend.write_texture(map, x, y, w, h, bytes);
                self.stats.uploaded += bytes.len() as u64;
            }
        }
        self.stats.lights += light_map.lights as u32;
        self.light_map = light_map;
        self.lit = lit;
        self.frame_lights = lights;
        slot.gi_on = false;
        slot.ssr_on = false;
        slot.ao_on = false;
        // A texel of the targets, which glass and particles read by too.
        uniforms.occlusion[1] = 1.0 / size[0] as f32;
        uniforms.occlusion[2] = 1.0 / size[1] as f32;
        if let (Some(targets), Some(blocks)) = (slot.occlusion, slot.occlusion_blocks) {
            // The light of the fill before, while its picture is still the
            // one this fill draws into, at its size.
            let picture = slot
                .post
                .as_ref()
                .map(|c| c.textures[0])
                .or(slot.targets.map(|t| t.color));
            let before = slot
                .gi_prev
                .filter(|&(_, from, at)| Some(from) == picture && at == size);
            let light_from = before.filter(|_| gi.strength > 0.0);
            if let Some((_, from, _)) = light_from
                && slot.gi_group.is_none_or(|(had, _)| had != from)
            {
                if let Some((_, group)) = slot.gi_group.take() {
                    backend.destroy_bind_group(group);
                }
                let mut bindings = vec![
                    Binding::Uniform(frame_buffer),
                    Binding::Uniform(blocks[0]),
                    Binding::Uniform(shared.spare),
                    Binding::Texture(from),
                ];
                bindings.extend([Binding::Texture(shared.white); 5]);
                bindings.extend([
                    Binding::Texture(targets.view_depth),
                    Binding::Texture(shared.white),
                    Binding::Texture(shared.white),
                    Binding::Texture(shared.white),
                    Binding::Sampler(shared.linear),
                    Binding::Sampler(shared.linear),
                    Binding::Sampler(shared.point),
                ]);
                let group = backend.create_bind_group(&BindGroupDesc {
                    label: "scene-bounced-light",
                    bindings,
                });
                slot.gi_group = Some((from, group));
            }
            slot.gi_on = light_from.is_some();
            // The screen's reflections, from the same picture.
            let mirror_from = before.filter(|_| targets.reflect.is_some());
            if let Some((view, from, _)) = mirror_from {
                let ssr_block = *slot.ssr_block.get_or_insert_with(|| {
                    backend.create_buffer(&BufferDesc {
                        size: SsrUniforms::SIZE,
                        usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
                        label: "scene-reflections",
                    })
                });
                if slot.ssr_group.is_none_or(|(had, _)| had != from) {
                    if let Some((_, group)) = slot.ssr_group.take() {
                        backend.destroy_bind_group(group);
                    }
                    let mut bindings = vec![
                        Binding::Uniform(frame_buffer),
                        Binding::Uniform(ssr_block),
                        Binding::Uniform(shared.spare),
                        Binding::Texture(from),
                    ];
                    let nearest = targets
                        .nearest
                        .map_or([shared.white; SSR_LEVELS], |l| l.map(|l| l.texture));
                    bindings.extend(nearest.map(Binding::Texture));
                    bindings.extend([Binding::Texture(shared.white); 5 - SSR_LEVELS]);
                    bindings.extend([
                        Binding::Texture(targets.view_depth),
                        Binding::Texture(shared.white),
                        Binding::Texture(shared.white),
                        Binding::Texture(shared.white),
                        Binding::Sampler(shared.linear),
                        Binding::Sampler(shared.linear),
                        Binding::Sampler(shared.point),
                    ]);
                    let group = backend.create_bind_group(&BindGroupDesc {
                        label: "scene-reflections",
                        bindings,
                    });
                    slot.ssr_group = Some((from, group));
                }
                let [w, h] = targets.size.map(|n| n as f32);
                // With a resolve the march turns every fill.
                let turn = if post.resolves() {
                    (slot.taa_fills as f32 * 0.618_034).fract()
                } else {
                    0.0
                };
                let block = SsrUniforms {
                    inv_view_proj: drawn.invert().v,
                    prev_view_proj: view,
                    texel: [1.0 / w, 1.0 / h, w, h],
                    params: [
                        mirrors.reach.max(0.0),
                        mirrors.thickness.max(0.0),
                        mirrors.steps.min(SSR_STEPS) as f32,
                        turn,
                    ],
                    bound: [
                        used[0] as f32 / size[0] as f32,
                        used[1] as f32 / size[1] as f32,
                        0.0,
                        0.0,
                    ],
                };
                let mut ssr_bytes = [0u8; SsrUniforms::SIZE];
                block.write_to(&mut ssr_bytes);
                backend.write_buffer(ssr_block, 0, &ssr_bytes);
                uniforms.reflect = [
                    mirrors.strength.clamp(0.0, 1.0),
                    mirrors.roughness * 0.5,
                    mirrors.roughness,
                    mirrors.reach.max(0.0),
                ];
            }
            slot.ssr_on = mirror_from.is_some();
            // The water: its block; its march over the fill before's
            // picture, and its draws over what the march found.
            slot.water_on = false;
            slot.water_traced = false;
            if let Some(water) = &water {
                let eye = slot.frame.camera.eye;
                let mut block = water.uniforms_for([eye.x, eye.y, eye.z]);
                let water_block = *slot.water_block.get_or_insert_with(|| {
                    backend.create_buffer(&BufferDesc {
                        size: WaterUniforms::SIZE,
                        usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
                        label: "scene-water",
                    })
                });
                let water_group = |backend: &mut B, label, textures: [TextureId; 4]| {
                    let mut bindings = vec![
                        Binding::Uniform(frame_buffer),
                        Binding::Uniform(water_block),
                        Binding::Uniform(shared.spare),
                        Binding::Texture(textures[0]),
                    ];
                    bindings.extend([Binding::Texture(shared.white); 4]);
                    bindings.extend([
                        Binding::Texture(textures[1]),
                        Binding::Texture(textures[2]),
                        Binding::Texture(shared.white),
                        Binding::Texture(textures[3]),
                        Binding::Texture(shared.white),
                        Binding::Sampler(shared.linear),
                        Binding::Sampler(shared.linear),
                        Binding::Sampler(shared.point),
                    ]);
                    backend.create_bind_group(&BindGroupDesc { label, bindings })
                };
                let traced = before.filter(|_| targets.water.is_some());
                if let Some((_, from, _)) = traced {
                    let key = [from, targets.view_depth];
                    if slot.water_trace_group.is_none_or(|(had, _)| had != key) {
                        if let Some((_, group)) = slot.water_trace_group.take() {
                            backend.destroy_bind_group(group);
                        }
                        let group = water_group(
                            backend,
                            "scene-water-reflections",
                            [from, shared.white, targets.view_depth, shared.white],
                        );
                        slot.water_trace_group = Some((key, group));
                    }
                }
                let key = [
                    targets
                        .water
                        .filter(|_| traced.is_some())
                        .unwrap_or(shared.white),
                    env_texture,
                    targets.view_depth,
                    shadow_texture.unwrap_or(shared.white),
                ];
                if slot.water_group.is_none_or(|(had, _)| had != key) {
                    if let Some((_, group)) = slot.water_group.take() {
                        backend.destroy_bind_group(group);
                    }
                    let group = water_group(backend, "scene-water", key);
                    slot.water_group = Some((key, group));
                }
                let [w, h] = targets.size.map(|n| n as f32);
                // With a resolve the march turns every fill.
                let turn = if post.resolves() {
                    (slot.taa_fills as f32 * 0.618_034).fract()
                } else {
                    0.0
                };
                block.inv_view_proj = drawn.invert().v;
                block.prev_view_proj = traced.map_or([0.0; 16], |(view, _, _)| view);
                block.texel = [1.0 / w, 1.0 / h, w, h];
                block.bound = [
                    used[0] as f32 / size[0] as f32,
                    used[1] as f32 / size[1] as f32,
                    turn,
                    f32::from(u8::from(traced.is_some())),
                ];
                let mut water_bytes = [0u8; WaterUniforms::SIZE];
                block.write_to(&mut water_bytes);
                backend.write_buffer(water_block, 0, &water_bytes);
                let color_formats = [
                    reflect_format(backend),
                    COLOR_FORMAT,
                    COLOR_FORMAT,
                    HDR_FORMAT,
                    HDR_FORMAT,
                    COLOR_FORMAT,
                    HDR_FORMAT,
                ];
                let programs = [
                    SceneProgram::WaterTrace,
                    SceneProgram::WaterFilter,
                    SceneProgram::Water,
                    SceneProgram::WaterFilter,
                    SceneProgram::Water,
                    SceneProgram::WaterLit,
                    SceneProgram::WaterLit,
                ];
                let h = usize::from(hdr);
                let (two, one) = ([0, 1 + 2 * h, 2 + 2 * h], [0, 5 + h]);
                let wanted: &[usize] = if backend.caps().dual_source_blend {
                    &one
                } else {
                    &two
                };
                for &k in wanted {
                    self.water_pipelines[k].get_or_insert_with(|| {
                        water_pipeline(
                            backend,
                            &mut self.twins,
                            programs[k],
                            color_formats[k],
                            matches!(k, 3 | 4 | 6),
                        )
                    });
                }
                self.water_depth_pipeline
                    .get_or_insert_with(|| water_depth_pipeline(backend));
                if self.water_mesh.is_none() {
                    let (vertices, indices) = super::water::water_mesh();
                    let mut vertex_bytes = Vec::with_capacity(vertices.len() * SceneVertex::SIZE);
                    SceneVertex::append_all(&vertices, &mut vertex_bytes);
                    let mut index_bytes: Vec<u8> = indices
                        .iter()
                        .flat_map(|&i| (i as u16).to_le_bytes())
                        .collect();
                    // Padded to whole words, as every device writes buffers.
                    index_bytes.resize(index_bytes.len().next_multiple_of(4), 0);
                    self.water_mesh = Some(upload(
                        backend,
                        &vertex_bytes,
                        &index_bytes,
                        IndexFormat::U16,
                        indices.len(),
                    ));
                }
                slot.water_on = true;
                slot.water_traced = traced.is_some();
            }
            slot.ao_on = occlusion.strength > 0.0 || slot.gi_on;
            uniforms.occlusion = [
                occlusion.strength.min(1.0),
                1.0 / size[0] as f32,
                1.0 / size[1] as f32,
                if slot.gi_on { gi.strength } else { 0.0 },
            ];
            let [w, h] = targets.size.map(|n| n as f32);
            let (slices, steps) = occlusion.quality.search();
            let mut block = AoUniforms {
                inv_view_proj: fitted.invert().v,
                // The bias grows with distance at least as fast as a texel's
                // footprint, so a far surface seen at a grazing angle never
                // occludes itself between texels.
                params: [
                    occlusion.radius.max(1e-6),
                    occlusion.bias.max(1e-6),
                    BIAS_PER_DISTANCE.max(slot.frame.camera.pixel_at(1.0, targets.size[1]) * 0.5),
                    slices as f32,
                ],
                texel: [1.0 / w, 1.0 / h, w, h],
                step: [1.0 / w, 0.0, 0.0, 0.0],
                prev_view_proj: light_from.map_or([0.0; 16], |(view, _, _)| view),
                gi: [
                    gi.radius.max(1e-6),
                    used[0] as f32 / size[0] as f32,
                    used[1] as f32 / size[1] as f32,
                    steps as f32,
                ],
            };
            let mut ao_bytes = [0u8; AoUniforms::SIZE];
            block.write_to(&mut ao_bytes);
            backend.write_buffer(blocks[0], 0, &ao_bytes);
            block.step = [0.0, 1.0 / h, f32::from(u8::from(slot.gi_on)), 0.0];
            block.write_to(&mut ao_bytes);
            backend.write_buffer(blocks[1], 0, &ao_bytes);
            // Each coarser level's: its own texel.
            let nearest = targets.nearest.iter().flatten();
            for (level, &buffer) in targets.levels.iter().chain(nearest).zip(&blocks[2..]) {
                let [w, h] = level.size.map(|n| n as f32);
                block.texel = [1.0 / w, 1.0 / h, w, h];
                block.write_to(&mut ao_bytes);
                backend.write_buffer(buffer, 0, &ao_bytes);
            }
        }
        uniforms.write_to(&mut bytes);
        backend.write_buffer(frame_buffer, 0, &bytes);
        // Each eye's block: its own view and place, the clusters the
        // joint camera's.
        if let Some([left, right, _]) = eyes {
            for (k, eye) in [left, right].iter().enumerate() {
                let seen = fit_view(&eye.view_proj(aspect), used, size);
                let mut block = uniforms;
                block.view_proj = seen.v;
                block.inv_view_proj = seen.invert().v;
                block.camera[..3].copy_from_slice(&eye.eye.to_array());
                block.write_to(&mut bytes);
                backend.write_buffer(frame_buffer, k * FrameUniforms::SIZE, &bytes);
            }
        }
        // A plain material drops no fragment of a whole instance either.
        if !only_sun_and_sky(&uniforms) {
            for d in &mut draws {
                if (LIT_FIRST..DETAIL_FIRST).contains(&d.pipeline) {
                    d.pipeline += WHOLE_FIRST - LIT_FIRST;
                } else if (FLAT_FIRST..WHOLE_FIRST).contains(&d.pipeline) {
                    d.pipeline += WHOLE_FIRST - FLAT_FIRST;
                }
            }
        }
        // The sky's block, and its group over it, the frame's, and for a
        // dome the environment's map and atlas.
        let dome = slot.frame.dome.filter(|_| slot.frame.sky.is_none());
        // The environment's map on the device while a dome draws from it.
        let dome_map = match (dome, &env.dome) {
            (Some(d), Some(map))
                if d.blur <= 0.0 && map.width <= backend.caps().max_texture_size =>
            {
                Some(map)
            }
            _ => None,
        };
        let dome_texture = match (dome_map, &slot.dome) {
            (Some(map), Some((texture, held))) if Arc::ptr_eq(map, held) => Some(*texture),
            (Some(map), held) => {
                if let Some((old, _)) = held {
                    backend.destroy_texture(*old);
                }
                let texture = backend.create_texture(&TextureDesc {
                    width: map.width,
                    height: map.height,
                    format: TextureFormat::Rgba16Float,
                    render_target: false,
                    label: "scene-dome",
                });
                let bytes: Vec<u8> = map.texels.iter().flat_map(|t| t.to_le_bytes()).collect();
                backend.write_texture(texture, 0, 0, map.width, map.height, &bytes);
                slot.dome = Some((texture, Arc::clone(map)));
                Some(texture)
            }
            (None, held) => {
                if let Some((old, _)) = held {
                    backend.destroy_texture(*old);
                }
                slot.dome = None;
                None
            }
        };
        let block = match (&slot.frame.sky, dome) {
            (Some(sky), _) => {
                let mut block = sky.uniforms();
                // The sun's disc at least a pixel and a half across, so a
                // small view still shows it.
                if block.sun[3] > 0.0 {
                    let pixel = slot.frame.camera.pixel_at(1.0, used[1]);
                    block.sun[3] = block.sun[3].max(pixel * 0.75);
                }
                Some(block)
            }
            (None, Some(dome)) => Some(dome.uniforms(dome_texture.is_some())),
            (None, None) => None,
        };
        if let Some(block) = block {
            self.sky_pipeline[usize::from(hdr)]
                .get_or_insert_with(|| sky_pipeline(backend, &mut self.twins, hdr));
            let mut sky_bytes = [0u8; SkyUniforms::SIZE];
            block.write_to(&mut sky_bytes);
            let bound = if dome.is_some() {
                [dome_texture, Some(env_texture)]
            } else {
                [None; 2]
            };
            if slot.sky_bound != bound
                && let Some((buffer, group)) = slot.sky.take()
            {
                backend.destroy_bind_group(group);
                backend.destroy_buffer(buffer);
            }
            slot.sky_bound = bound;
            let (buffer, _) = *slot.sky.get_or_insert_with(|| {
                let buffer = backend.create_buffer(&BufferDesc {
                    size: SkyUniforms::SIZE,
                    usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
                    label: "scene-sky",
                });
                let mut bindings = vec![
                    Binding::Uniform(frame_buffer),
                    Binding::Uniform(buffer),
                    Binding::Uniform(shared.spare),
                ];
                let mut textures = [shared.white; TEXTURE_SLOTS];
                textures[0] = bound[0].unwrap_or(shared.white);
                textures[5] = bound[1].unwrap_or(shared.white);
                bindings.extend(textures.map(Binding::Texture));
                bindings.extend([
                    Binding::Sampler(shared.linear),
                    Binding::Sampler(shared.linear),
                    Binding::Sampler(shared.point),
                ]);
                let group = backend.create_bind_group(&BindGroupDesc {
                    label: "scene-sky",
                    bindings,
                });
                (buffer, group)
            });
            backend.write_buffer(buffer, 0, &sky_bytes);
        }
        slot.sky_drawn = block.is_some();
        // The grass's block, its group over it, the frame's and the shadow
        // atlas, its pipeline and its tile's template.
        if let Some(grass) = &slot.frame.grass {
            self.grass_pipelines[usize::from(hdr)]
                .get_or_insert_with(|| grass_pipeline(backend, &mut self.twins, hdr));
            let block = *slot.grass_block.get_or_insert_with(|| {
                backend.create_buffer(&BufferDesc {
                    size: GrassUniforms::SIZE,
                    usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
                    label: "scene-grass",
                })
            });
            let mut grass_bytes = [0u8; GrassUniforms::SIZE];
            grass.uniforms().write_to(&mut grass_bytes);
            backend.write_buffer(block, 0, &grass_bytes);
            let maps = [
                shadow_texture.unwrap_or(shared.white),
                slot.light_map.unwrap_or(shared.white),
            ];
            if slot.grass_group.is_none_or(|(had, _)| had != maps) {
                if let Some((_, group)) = slot.grass_group.take() {
                    backend.destroy_bind_group(group);
                }
                let mut bindings = vec![
                    Binding::Uniform(frame_buffer),
                    Binding::Uniform(block),
                    Binding::Uniform(shared.spare),
                ];
                bindings.extend([Binding::Texture(shared.white); 6]);
                bindings.extend([
                    Binding::Texture(maps[0]),
                    Binding::Texture(shared.white),
                    Binding::Texture(maps[1]),
                    Binding::Texture(shared.white),
                    Binding::Sampler(shared.linear),
                    Binding::Sampler(shared.linear),
                    Binding::Sampler(shared.point),
                ]);
                let group = backend.create_bind_group(&BindGroupDesc {
                    label: "scene-grass",
                    bindings,
                });
                slot.grass_group = Some((maps, group));
            }
            // Casting under the nearest cascade's frame, reading nothing
            // of the atlas it draws into.
            let caster = slot.shadow_frames.first().copied().flatten();
            if slot.grass_shadow_group.map(|(f, _)| f) != caster {
                if let Some((_, group)) = slot.grass_shadow_group.take() {
                    backend.destroy_bind_group(group);
                }
                if let Some(frame) = caster {
                    let mut bindings = vec![
                        Binding::Uniform(frame),
                        Binding::Uniform(block),
                        Binding::Uniform(shared.spare),
                    ];
                    bindings.extend([Binding::Texture(shared.white); 10]);
                    bindings.extend([
                        Binding::Sampler(shared.linear),
                        Binding::Sampler(shared.linear),
                        Binding::Sampler(shared.point),
                    ]);
                    let group = backend.create_bind_group(&BindGroupDesc {
                        label: "scene-grass-shadow",
                        bindings,
                    });
                    slot.grass_shadow_group = Some((frame, group));
                }
            }
            self.grass_depth_pipeline
                .get_or_insert_with(|| grass_depth_pipeline(backend));
            if self.grass_mesh.is_none() {
                let (vertices, indices) = super::grass::grass_mesh();
                let mut vertex_bytes = Vec::with_capacity(vertices.len() * SceneVertex::SIZE);
                SceneVertex::append_all(&vertices, &mut vertex_bytes);
                let mut index_bytes: Vec<u8> = indices
                    .iter()
                    .flat_map(|&i| (i as u16).to_le_bytes())
                    .collect();
                index_bytes.resize(index_bytes.len().next_multiple_of(4), 0);
                self.grass_mesh = Some(upload(
                    backend,
                    &vertex_bytes,
                    &index_bytes,
                    IndexFormat::U16,
                    indices.len(),
                ));
            }
        } else {
            for (_, group) in slot.grass_group.take().into_iter().chain(
                slot.grass_shadow_group
                    .take()
                    .map(|(_, g)| ([shared.white; 2], g)),
            ) {
                backend.destroy_bind_group(group);
            }
        }
        // The post chain: made for the targets' size while the frame has
        // one, its blocks written for the pixels drawn.
        let blooms = if post.blooms() {
            post::bloom_levels(size[1])
        } else {
            0
        };
        self.retire_luts(backend);
        let look = slot
            .frame
            .lut
            .clone()
            .map(|table| self.lut(backend, &table));
        // The light shafts read the shadow atlas and the light map, or in
        // full light none.
        // Through froxels where the device draws half floats.
        let froxels = post.shafts.froxels && backend.caps().renders_half_float;
        let shaft_atlas = post.shafts.on().then(|| {
            [
                shadow_texture.unwrap_or(shared.white),
                slot.light_map.unwrap_or(shared.white),
            ]
        });
        // Glass and soft particles read the view's depth, so draw through a
        // chain that holds it.
        let reads_depth = has_glass || has_soft_particles || has_decals;
        if slot.post.as_ref().is_some_and(|c| {
            !(chained || reads_depth)
                || c.size != size
                || c.passes.0 != light
                || c.passes.1 != display
                || c.blooms != blooms
                || c.hdr != hdr
                || c.history.is_some() != post.resolves()
                || c.focus.is_some() != post.focus.on()
                || c.outlined.is_some() != post.outlines()
                || c.highlighted.is_some() != post.highlight.on()
                || c.streak.is_some() != post.motion_blur.on()
                || c.lut != look.map(|(t, _)| t)
                || c.shaft_atlas != shaft_atlas
                || c.froxels.is_some() != (shaft_atlas.is_some() && froxels)
                || c.meter.is_some() != (hdr && post.exposure.meters())
                || c.behind.is_some() != has_glass
                || (reads_depth && c.view_depth.is_none())
        }) {
            if let Some(chain) = slot.post_replaced.take() {
                release_post(backend, chain);
            }
            slot.post_replaced = slot.post.take();
        }
        if chained || reads_depth {
            if slot.post.is_none() {
                // New histories hold nothing yet.
                slot.taa_prev = None;
                slot.taa_prev_wind = None;
                slot.meter_prev = false;
            }
            let chain = slot.post.get_or_insert_with(|| {
                make_post(
                    backend,
                    &shared,
                    frame_buffer,
                    size,
                    blooms,
                    hdr,
                    post.resolves(),
                    hdr && post.exposure.meters(),
                    post.focus.on(),
                    post.outlines(),
                    post.highlight.on(),
                    post.motion_blur.on(),
                    look.map(|(t, _)| t),
                    shaft_atlas,
                    froxels,
                    has_glass,
                    reads_depth,
                    (&light, &display),
                )
            });
            let mut bytes = [0u8; PostUniforms::SIZE];
            let mut taa_bytes = [0u8; TaaUniforms::SIZE];
            slot.taa_view = fitted.v;
            slot.taa_lag = uniforms.motion[0];
            // With TAA the picture is past white, and the motion target
            // holds half floats, where the device renders them.
            let half = hdr;
            slot.pass_ready.clear();
            slot.pass_ready.resize(slot.frame.passes.len(), None);
            if slot.pass_draws.len() > slot.frame.passes.len() {
                for draw in slot.pass_draws.drain(slot.frame.passes.len()..) {
                    draw.release(backend);
                }
            }
            slot.pass_draws
                .resize_with(slot.frame.passes.len(), PassDraw::default);
            for (step, &block) in chain.steps.iter().zip(&chain.blocks) {
                if let StepKind::Pass(i) = step.kind {
                    let i = usize::from(i);
                    let pass = &slot.frame.passes[i];
                    // The last of the display passes draws into the targets.
                    let format = match step.target {
                        PASSED | PASSED_AGAIN if chain.hdr => HDR_FORMAT,
                        _ => COLOR_FORMAT,
                    };
                    slot.pass_ready[i] = 'ready: {
                        let Some((pipeline, samplers)) =
                            self.pass_pipelines.get(backend, &pass.program, format)
                        else {
                            break 'ready None;
                        };
                        let samplers = samplers.to_vec();
                        let draw = &mut slot.pass_draws[i];
                        let buffer = draw.write(backend, pass, size);
                        // Reading what it drew last, it draws into a pair of
                        // its own in turn, each read while the other is
                        // drawn, and is copied on into the chain.
                        let own = pass.history.map(|_| {
                            let copy = self.behind_pipelines[usize::from(format == HDR_FORMAT)]
                                .get_or_insert_with(|| {
                                    behind_pipeline(backend, format == HDR_FORMAT, false)
                                });
                            let copy = *copy;
                            let block = chain
                                .steps
                                .iter()
                                .position(|s| s.kind == StepKind::Last)
                                .map_or(shared.spare, |k| chain.blocks[k]);
                            let o = draw.own_history(backend, size, format, slot.used);
                            let key = (frame_buffer, block);
                            if o.copy_key != Some(key) {
                                for g in o.copies.iter_mut().filter_map(Option::take) {
                                    backend.destroy_bind_group(g);
                                }
                                o.copy_key = Some(key);
                            }
                            let textures = o.textures;
                            let copies: [BindGroupId; 2] = core::array::from_fn(|w| {
                                *o.copies[w].get_or_insert_with(|| {
                                    copy_group(backend, &shared, frame_buffer, block, textures[w])
                                })
                            });
                            (textures, copies, copy)
                        });
                        let mut groups = [[None; 2]; 2];
                        let both = chain.history.is_some() || chain.meter.is_some();
                        for (h, row) in groups.iter_mut().enumerate().take(1 + usize::from(both)) {
                            let Some(picture) = chain.picture(step.source, h) else {
                                break 'ready None;
                            };
                            for w in 0..1 + usize::from(own.is_some()) {
                                let history = own.map(|(t, _, _)| t[1 - w]);
                                let group = draw.group(backend, pass, picture, history, &samplers);
                                let layout = &pass.program.layout;
                                if group.is_none()
                                    && (!layout.textures.is_empty() || !samplers.is_empty())
                                {
                                    break 'ready None;
                                }
                                row[w] = group;
                            }
                            if own.is_none() {
                                row[1] = row[0];
                            }
                        }
                        if !both {
                            groups[1] = groups[0];
                        }
                        let mut uniforms = [0u8; InlineUniforms::MAX];
                        let layout = &pass.program.layout;
                        layout.write_uniforms(
                            &mut uniforms,
                            [size[0] as f32, size[1] as f32],
                            pass.time,
                        );
                        Some(PassReady {
                            pipeline,
                            buffer,
                            groups,
                            own: own.map(|(textures, copies, pipeline)| OwnReady {
                                textures,
                                copies,
                                pipeline,
                            }),
                            uniforms,
                            uniform_size: layout.uniform_size as usize,
                        })
                    };
                    continue;
                }
                if step.kind == StepKind::Taa {
                    let bound = post::level_used(used, size, 0);
                    let block_of = TaaUniforms {
                        inv_view_proj: fitted.invert().v,
                        prev_view_proj: slot.taa_prev.unwrap_or(fitted.v),
                        texel: [
                            1.0 / size[0] as f32,
                            1.0 / size[1] as f32,
                            (bound[0] as f32 - 0.5) / size[0] as f32,
                            (bound[1] as f32 - 0.5) / size[1] as f32,
                        ],
                        // An accumulation keeps its share of the mean, all
                        // of the first sample.
                        params: [
                            match post.accumulate {
                                Some(n) if slot.taa_prev.is_some() => 1.0 / (n as f32 + 1.0),
                                Some(_) => 1.0,
                                None if slot.taa_prev.is_some() => TAA_KEEP,
                                None => 1.0,
                            },
                            f32::from(u8::from(hdr)),
                            f32::from(u8::from(half)),
                            f32::from(u8::from(post.accumulate.is_some())),
                        ],
                    };
                    block_of.write_to(&mut taa_bytes);
                    backend.write_buffer(block, 0, &taa_bytes);
                    continue;
                }
                if matches!(
                    step.kind,
                    StepKind::DofDown | StepKind::DofGather | StepKind::Dof
                ) {
                    let inv = drawn.invert().v;
                    let block_of = post::dof_uniforms(step, &post.focus, size, used, hdr, inv);
                    let mut dof_bytes = [0u8; DofUniforms::SIZE];
                    block_of.write_to(&mut dof_bytes);
                    backend.write_buffer(block, 0, &dof_bytes);
                    continue;
                }
                if matches!(
                    step.kind,
                    StepKind::MotionStreak
                        | StepKind::MotionTile
                        | StepKind::MotionNear
                        | StepKind::MotionBlur
                ) {
                    chain.tile = post.motion_blur.tile(used[1]);
                    let block_of = post::motion_blur_uniforms(
                        &post.motion_blur,
                        size,
                        used,
                        half,
                        fitted.invert().v,
                        slot.taa_prev.unwrap_or(fitted.v),
                    );
                    let mut blur_bytes = [0u8; MotionBlurUniforms::SIZE];
                    block_of.write_to(&mut blur_bytes);
                    backend.write_buffer(block, 0, &blur_bytes);
                    continue;
                }
                if matches!(
                    step.kind,
                    StepKind::ShaftMarch
                        | StepKind::Shafts
                        | StepKind::FroxelLight
                        | StepKind::FroxelSum
                ) {
                    // With a resolve the march turns every fill.
                    let turn = if post.resolves() {
                        (slot.taa_fills as f32 * 0.618_034).fract()
                    } else {
                        0.0
                    };
                    let volumes =
                        super::fog::volume_rows(&slot.frame.fog_volumes, &slot.frame.wind);
                    let block_of = post::shaft_uniforms(
                        &post.shafts,
                        size,
                        used,
                        hdr,
                        drawn.invert().v,
                        turn,
                        volumes,
                        chain.froxels.is_some(),
                    );
                    let mut shaft_bytes = [0u8; ShaftUniforms::SIZE];
                    block_of.write_to(&mut shaft_bytes);
                    backend.write_buffer(block, 0, &shaft_bytes);
                    continue;
                }
                if step.kind == StepKind::Outline {
                    let scale = if slot.scale > 0.0 { slot.scale } else { 1.0 };
                    // The box on the target the highlights' bounds cover,
                    // so the pass looks for the mask only there.
                    let mut rect = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
                    for &(mesh, _, instance) in slot.frame.highlights() {
                        let Some(Some(m)) = self.meshes.get(mesh.index()) else {
                            continue;
                        };
                        let (centre, half) = m.bounds.placed(&instance);
                        let at = screen_box(&drawn, centre, half).unwrap_or([0.0, 0.0, 1.0, 1.0]);
                        rect = [
                            rect[0].min(at[0]),
                            rect[1].min(at[1]),
                            rect[2].max(at[2]),
                            rect[3].max(at[3]),
                        ];
                    }
                    let block_of = post::outline_uniforms(
                        &post.outline,
                        &post.highlight,
                        rect,
                        size,
                        used,
                        scale,
                    );
                    let mut outline_bytes = [0u8; OutlineUniforms::SIZE];
                    block_of.write_to(&mut outline_bytes);
                    backend.write_buffer(block, 0, &outline_bytes);
                    continue;
                }
                let mut block_of = post::uniforms(step, &post, size, used, hdr, look.map(|l| l.1));
                // A first fill starts where it meters.
                if step.kind == StepKind::Meter && !slot.meter_prev {
                    block_of.params[0] = 1.0;
                }
                block_of.write_to(&mut bytes);
                backend.write_buffer(block, 0, &bytes);
            }
            for step in chain
                .steps
                .iter()
                .filter(|s| !matches!(s.kind, StepKind::Pass(_)))
            {
                let (k, past) = post_index(step.kind, hdr);
                self.post_pipelines[past][k]
                    .get_or_insert_with(|| post_pipeline(backend, step.kind, past == 1));
            }
            // The view's depth's pipelines, and the highlights' depth.
            let highlighted = if chain.highlighted.is_some() {
                &highlights[..]
            } else {
                &[]
            };
            let viewed = if chain.view_depth.is_some() {
                &draws[..opaque]
            } else {
                &[]
            };
            for d in viewed.iter().chain(highlighted) {
                if let Some(Some(mesh)) = self.meshes.get(d.mesh.index()) {
                    let key = self.depth_key(mesh, (d.material, drops_none(d.pipeline)));
                    self.depth_made(backend, key);
                }
            }
            if let (Some(taa), Some(view_depth)) = (chain.motion, chain.view_depth) {
                // How much of its motion an instance moved since the fill
                // the history holds: as much as the lag fell, or one step
                // less than it rose, a step having passed.
                let k = match slot.taa_prev {
                    Some(_) => {
                        let fell = slot.taa_prev_lag - slot.taa_lag;
                        fell - fell.floor()
                    }
                    None => 0.0,
                };
                // The view is jittered with TAA alone.
                let shift = if post.resolves() { jitter } else { [0.0; 2] };
                let wind_now = slot.frame.wind.uniforms();
                let block = MotionUniforms {
                    prev_view_proj: slot.taa_prev.unwrap_or(fitted.v),
                    params: [
                        k,
                        2.0 * shift[0] / size[0] as f32,
                        -2.0 * shift[1] / size[1] as f32,
                        f32::from(u8::from(half)),
                    ],
                    texel: [1.0 / size[0] as f32, 1.0 / size[1] as f32, 0.0, 0.0],
                    sway: [0.0; 4],
                    prev_wind: slot.taa_prev_wind.unwrap_or(wind_now),
                };
                let mut motion_bytes = [0u8; MotionUniforms::SIZE];
                block.write_to(&mut motion_bytes);
                backend.write_buffer(taa.motion_block, 0, &motion_bytes);
                // A swaying material's draws, not skinned, move with the
                // wind: each material's block holds its sway row.
                let windy = wind_now[0][2] > 0.0 || block.prev_wind[0][2] > 0.0;
                for m in &mut chain.motion_sways {
                    m.live = false;
                }
                // The pipelines and the skinned draws' groups of what moved.
                for d in &draws[..opaque] {
                    let row =
                        sway_row(&self.materials, d.material).filter(|_| windy && d.skin.is_none());
                    if !d.moves && row.is_none() {
                        continue;
                    }
                    let Some(Some(mesh)) = self.meshes.get(d.mesh.index()) else {
                        continue;
                    };
                    let k = depth_index(mesh);
                    self.motion_pipelines[usize::from(half)][k]
                        .get_or_insert_with(|| motion_pipeline(backend, k, half));
                    if let Some(row) = row {
                        let at = match chain
                            .motion_sways
                            .iter()
                            .position(|m| m.material == d.material)
                        {
                            Some(at) => at,
                            None => {
                                let block = backend.create_buffer(&BufferDesc {
                                    size: MotionUniforms::SIZE,
                                    usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
                                    label: "scene-motion-sway",
                                });
                                let group = motion_group(
                                    backend,
                                    &shared,
                                    [frame_buffer, block, shared.spare],
                                    view_depth,
                                );
                                chain.motion_sways.push(MotionSway {
                                    material: d.material,
                                    block,
                                    group,
                                    live: false,
                                });
                                chain.motion_sways.len() - 1
                            }
                        };
                        let entry = &mut chain.motion_sways[at];
                        if !entry.live {
                            entry.live = true;
                            let mut bytes = [0u8; MotionUniforms::SIZE];
                            MotionUniforms { sway: row, ..block }.write_to(&mut bytes);
                            backend.write_buffer(entry.block, 0, &bytes);
                        }
                    }
                    if let Some(p) = d.skin {
                        let p = p as usize;
                        if chain.motion_skins.len() <= p {
                            chain.motion_skins.resize(p + 1, None);
                        }
                        chain.motion_skins[p].get_or_insert_with(|| {
                            motion_group(
                                backend,
                                &shared,
                                [frame_buffer, taa.motion_block, slot.palettes[p]],
                                view_depth,
                            )
                        });
                    }
                }
            }
        }
        // Every drawn material's bind group, and the pipelines they need: a
        // skinned draw's with its palette.
        let group_of = |backend: &mut B, gpu: &GpuMaterial, palette: BufferId| {
            let mut bindings = vec![
                Binding::Uniform(frame_buffer),
                Binding::Uniform(gpu.buffer),
                Binding::Uniform(palette),
            ];
            bindings.extend(
                gpu.maps
                    .map(|m| Binding::Texture(m.unwrap_or(shared.white))),
            );
            bindings.extend([
                Binding::Texture(bound[0]),
                Binding::Texture(bound[1]),
                Binding::Texture(bound[2]),
                Binding::Texture(bound[3]),
                Binding::Texture(bound[4]),
                Binding::Sampler(gpu.sampler),
                Binding::Sampler(shared.linear),
                Binding::Sampler(shared.point),
            ]);
            backend.create_bind_group(&BindGroupDesc {
                label: "scene",
                bindings,
            })
        };
        // The highlights' groups as well, which draw no mesh program.
        let meshes = draws[..glass_first].iter().map(|d| (d, true));
        for (d, meshed) in meshes.chain(highlights.iter().map(|d| (d, false))) {
            // Particles and decals take groups of their own.
            if meshed && {
                let gpu = self.material(d.material).1;
                gpu.own_program()
            } {
                continue;
            }
            if meshed {
                self.pipeline(backend, d.pipeline + if hdr { MESH_PIPELINES } else { 0 });
            }
            let (material, gpu) = self.material(d.material);
            match d.skin {
                Some(k) => {
                    let k = k as usize;
                    if slot.skin_groups.len() <= k {
                        slot.skin_groups.resize(k + 1, None);
                    }
                    match slot.skin_groups[k] {
                        Some((m, generation, _))
                            if m == material && generation == gpu.generation =>
                        {
                            continue;
                        }
                        Some((_, _, stale)) => backend.destroy_bind_group(stale),
                        None => {}
                    }
                    let group = group_of(backend, &gpu, slot.palettes[k]);
                    slot.skin_groups[k] = Some((material, gpu.generation, group));
                }
                None => {
                    let index = material.index();
                    if slot.groups.len() <= index {
                        slot.groups.resize(index + 1, None);
                    }
                    match slot.groups[index] {
                        Some((generation, _)) if generation == gpu.generation => continue,
                        Some((_, stale)) => backend.destroy_bind_group(stale),
                        None => {}
                    }
                    let group = group_of(backend, &gpu, shared.spare);
                    slot.groups[index] = Some((gpu.generation, group));
                }
            }
        }
        // The glass's groups: the mesh program's, but for the picture under
        // the glass in slot 7 and the view's depth in slot 9; and the
        // pipelines they and the picture's copy are drawn with.
        let under = slot.post.as_ref().and_then(|c| {
            c.behind
                .map(|(t, _)| t)
                .zip(c.view_depth)
                .zip(c.behind_blur.map(|b| b.atlas))
        });
        slot.glass_blurs = false;
        if let Some(((under, view_depth), blur)) = under.filter(|_| glass_first < draws.len()) {
            let h = usize::from(hdr);
            self.behind_pipelines[h].get_or_insert_with(|| behind_pipeline(backend, hdr, false));
            self.behind_blur_pipelines[h]
                .get_or_insert_with(|| behind_pipeline(backend, hdr, true));
            let key = [bound[0], bound[1], under, bound[3], view_depth];
            for d in &draws[glass_first..] {
                let k = d.pipeline;
                self.glass_pipelines[h][k].get_or_insert_with(|| {
                    let mode = [CullMode::Back, CullMode::None, CullMode::Front][k % 3];
                    let program = [
                        SceneProgram::Glass,
                        SceneProgram::SkinnedGlass,
                        SceneProgram::ExtraGlass,
                        SceneProgram::ExtraSkinnedGlass,
                    ][k / 3];
                    mesh_pipeline(backend, &mut self.twins, program, false, mode, hdr, None)
                });
                let (material, gpu) = self.material(d.material);
                slot.glass_blurs |= glass_blurs(gpu.uniforms.params[1]);
                let index = material.index();
                // A skinned draw's group binds its palette, kept by it.
                let palette = match d.skin {
                    Some(p) => {
                        let p = p as usize;
                        if slot.glass_skin_groups.len() <= p {
                            slot.glass_skin_groups.resize(p + 1, None);
                        }
                        match slot.glass_skin_groups[p] {
                            Some((m, generation, held, _))
                                if m == material && generation == gpu.generation && held == key =>
                            {
                                continue;
                            }
                            Some((_, _, _, stale)) => backend.destroy_bind_group(stale),
                            None => {}
                        }
                        slot.palettes[p]
                    }
                    None => {
                        if slot.glass_groups.len() <= index {
                            slot.glass_groups.resize(index + 1, None);
                        }
                        match slot.glass_groups[index] {
                            Some((generation, held, _))
                                if generation == gpu.generation && held == key =>
                            {
                                continue;
                            }
                            Some((_, _, stale)) => backend.destroy_bind_group(stale),
                            None => {}
                        }
                        shared.spare
                    }
                };
                let mut bindings = vec![
                    Binding::Uniform(frame_buffer),
                    Binding::Uniform(gpu.buffer),
                    Binding::Uniform(palette),
                ];
                // The occlusion map's slot, which glass does not read,
                // holds the blurred levels.
                let mut maps = gpu.maps.map(|m| m.unwrap_or(shared.white));
                maps[3] = blur;
                bindings.extend(maps.map(Binding::Texture));
                bindings.extend(key.map(Binding::Texture));
                bindings.extend([
                    Binding::Sampler(gpu.sampler),
                    Binding::Sampler(shared.linear),
                    Binding::Sampler(shared.point),
                ]);
                let group = backend.create_bind_group(&BindGroupDesc {
                    label: "scene-glass",
                    bindings,
                });
                match d.skin {
                    Some(p) => {
                        slot.glass_skin_groups[p as usize] =
                            Some((material, gpu.generation, key, group));
                    }
                    None => slot.glass_groups[index] = Some((gpu.generation, key, group)),
                }
            }
        }
        // The particles' groups: their block and flipbook, the shadow atlas
        // and the view's depth; their pipeline and their chunk's template.
        let view_depth = slot
            .post
            .as_ref()
            .and_then(|c| c.view_depth)
            .unwrap_or(shared.white);
        let mut particles_drawn = false;
        let mut decals_drawn = false;
        let mut lines_drawn = [false; 2];
        let mut splats_drawn = false;
        for d in &draws[..glass_first] {
            let (material, gpu) = self.material(d.material);
            if !gpu.own_program() {
                continue;
            }
            splats_drawn |= gpu.splats;
            particles_drawn |= gpu.particles.is_some();
            decals_drawn |= gpu.decal;
            if let Some(over) = gpu.lines {
                lines_drawn[usize::from(over)] = true;
            }
            let key = [bound[0], bound[1], shared.white, bound[3], view_depth];
            let index = material.index();
            if slot.glass_groups.len() <= index {
                slot.glass_groups.resize(index + 1, None);
            }
            match slot.glass_groups[index] {
                Some((generation, held, _)) if generation == gpu.generation && held == key => {
                    continue;
                }
                Some((_, _, stale)) => backend.destroy_bind_group(stale),
                None => {}
            }
            let mut bindings = vec![
                Binding::Uniform(frame_buffer),
                Binding::Uniform(gpu.buffer),
                Binding::Uniform(shared.spare),
            ];
            bindings.extend(
                gpu.maps
                    .map(|m| Binding::Texture(m.unwrap_or(shared.white))),
            );
            bindings.extend(key.map(Binding::Texture));
            bindings.extend([
                Binding::Sampler(gpu.sampler),
                Binding::Sampler(shared.linear),
                Binding::Sampler(shared.point),
            ]);
            let group = backend.create_bind_group(&BindGroupDesc {
                label: if gpu.decal {
                    "scene-decal"
                } else if gpu.lines.is_some() {
                    "scene-lines"
                } else if gpu.splats {
                    "scene-splats"
                } else {
                    "scene-particles"
                },
                bindings,
            });
            slot.glass_groups[index] = Some((gpu.generation, key, group));
        }
        if decals_drawn {
            self.decal_pipelines[usize::from(hdr)]
                .get_or_insert_with(|| decal_pipeline(backend, &mut self.twins, hdr));
        }
        for over in [false, true] {
            if lines_drawn[usize::from(over)] {
                self.line_pipelines[usize::from(over)][usize::from(hdr)]
                    .get_or_insert_with(|| line_pipeline(backend, &mut self.twins, hdr, over));
            }
        }
        if splats_drawn {
            self.splat_pipelines[usize::from(hdr)]
                .get_or_insert_with(|| splat_pipeline(backend, &mut self.twins, hdr));
        }
        if shadow_draws.iter().any(|d| d.splats) {
            splats_drawn = true;
            self.splat_depth_pipeline
                .get_or_insert_with(|| splat_depth_pipeline(backend));
        }
        if (lines_drawn.contains(&true) || splats_drawn) && self.line_mesh.is_none() {
            let corner = |x: f32, y: f32| SceneVertex {
                position: [x, y, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [0.0; 2],
                tangent: [1.0, 0.0, 0.0, 1.0],
            };
            let vertices = [
                corner(-1.0, -1.0),
                corner(1.0, -1.0),
                corner(1.0, 1.0),
                corner(-1.0, 1.0),
            ];
            let mut vertex_bytes = Vec::with_capacity(4 * SceneVertex::SIZE);
            SceneVertex::append_all(&vertices, &mut vertex_bytes);
            let index_bytes: Vec<u8> = [0u16, 1, 2, 0, 2, 3]
                .iter()
                .flat_map(|i| i.to_le_bytes())
                .collect();
            self.line_mesh = Some(upload(
                backend,
                &vertex_bytes,
                &index_bytes,
                IndexFormat::U16,
                6,
            ));
        }
        if particles_drawn {
            self.particle_pipelines[usize::from(hdr)]
                .get_or_insert_with(|| particle_pipeline(backend, &mut self.twins, hdr));
            if self.particle_mesh.is_none() {
                let (vertices, indices) = super::particles::particle_mesh();
                let mut vertex_bytes = Vec::with_capacity(vertices.len() * SceneVertex::SIZE);
                SceneVertex::append_all(&vertices, &mut vertex_bytes);
                let mut index_bytes: Vec<u8> = indices
                    .iter()
                    .flat_map(|&i| (i as u16).to_le_bytes())
                    .collect();
                index_bytes.resize(index_bytes.len().next_multiple_of(4), 0);
                self.particle_mesh = Some(upload(
                    backend,
                    &vertex_bytes,
                    &index_bytes,
                    IndexFormat::U16,
                    indices.len(),
                ));
            }
        }
        // Every casting material's groups, one per shadow tile.
        let shadow_groups_of = |backend: &mut B, gpu: &GpuMaterial, palette: BufferId| {
            core::array::from_fn(|c| {
                let frame = slot.shadow_frames[c].expect("every shadow tile's frame is written");
                let mut bindings = vec![
                    Binding::Uniform(frame),
                    Binding::Uniform(gpu.buffer),
                    Binding::Uniform(palette),
                    Binding::Texture(gpu.maps[0].unwrap_or(shared.white)),
                ];
                bindings.extend([Binding::Texture(shared.white); TEXTURE_SLOTS - 1]);
                bindings.extend([
                    Binding::Sampler(gpu.sampler),
                    Binding::Sampler(shared.linear),
                    Binding::Sampler(shared.point),
                ]);
                backend.create_bind_group(&BindGroupDesc {
                    label: "scene-shadow",
                    bindings,
                })
            })
        };
        for d in &shadow_draws {
            if !d.splats
                && let Some(Some(mesh)) = self.meshes.get(d.mesh.index())
            {
                let key = self.depth_key(mesh, (d.material, d.whole));
                self.depth_made(backend, key);
            }
            let (material, gpu) = self.material(d.material);
            match d.skin {
                Some(k) => {
                    let k = k as usize;
                    if slot.skin_shadow_groups.len() <= k {
                        slot.skin_shadow_groups.resize(k + 1, None);
                    }
                    match slot.skin_shadow_groups[k] {
                        Some((m, generation, _))
                            if m == material && generation == gpu.generation =>
                        {
                            continue;
                        }
                        Some((_, _, stale)) => {
                            for group in stale {
                                backend.destroy_bind_group(group);
                            }
                        }
                        None => {}
                    }
                    let groups = shadow_groups_of(backend, &gpu, slot.palettes[k]);
                    slot.skin_shadow_groups[k] = Some((material, gpu.generation, groups));
                }
                None => {
                    let index = material.index();
                    if slot.shadow_groups.len() <= index {
                        slot.shadow_groups.resize(index + 1, None);
                    }
                    match slot.shadow_groups[index] {
                        Some((generation, _)) if generation == gpu.generation => continue,
                        Some((_, stale)) => {
                            for group in stale {
                                backend.destroy_bind_group(group);
                            }
                        }
                        None => {}
                    }
                    let groups = shadow_groups_of(backend, &gpu, shared.spare);
                    slot.shadow_groups[index] = Some((gpu.generation, groups));
                }
            }
        }
        slot.draws = draws;
        slot.highlights = highlights;
        slot.opaque = opaque;
        slot.glass_first = glass_first;
        slot.shadow_draws = shadow_draws;
        slot.clear = slot.frame.clear_color();
        // The picture this fill draws, and the view it draws it through:
        // the next fill's bounced light.
        let picture = slot
            .post
            .as_ref()
            .map(|c| c.textures[0])
            .or(slot.targets.map(|t| t.color));
        slot.gi_prev = picture
            .filter(|_| gi.strength > 0.0 || mirrors.on() || traces)
            .map(|p| (drawn.v, p, size));
        if gi.strength <= 0.0
            && let Some((_, group)) = slot.gi_group.take()
        {
            backend.destroy_bind_group(group);
        }
        if !mirrors.on()
            && let Some((_, group)) = slot.ssr_group.take()
        {
            backend.destroy_bind_group(group);
        }
        if !traces && let Some((_, group)) = slot.water_trace_group.take() {
            backend.destroy_bind_group(group);
        }
        if water.is_none()
            && let Some((_, group)) = slot.water_group.take()
        {
            backend.destroy_bind_group(group);
        }
        // Both eyes drawn at once, if nothing of the frame reads the view
        // drawn; else it is filled again an eye at a time.
        let mut mono = false;
        if let Some([left, right, _]) = eyes {
            slot.frame.camera = left;
            let at_once = slot.post.is_none()
                && slot.occlusion.is_none()
                && slot.gi_prev.is_none()
                && !slot.water_on
                && slot.clear[3] >= 1.0
                && self.twins.make(backend);
            if at_once {
                slot.views = Some([left, right]);
                if slot.view_depth.is_none_or(|(_, at)| at != size) {
                    if let Some((old, _)) = slot.view_depth.take() {
                        backend.destroy_texture(old);
                    }
                    let depth = backend.create_texture_array(
                        &TextureDesc {
                            width: size[0],
                            height: size[1],
                            format: TextureFormat::Depth32Float,
                            render_target: true,
                            label: "scene-view-depth",
                        },
                        2,
                    );
                    slot.view_depth = Some((depth, size));
                }
            } else {
                slot.views = None;
                slot.mono = Some(slot.revision);
                mono = true;
            }
        } else {
            slot.views = None;
            if let Some((old, _)) = slot.view_depth.take() {
                backend.destroy_texture(old);
            }
        }
        self.slots[i] = Some(slot);
        self.scratch = scratch;
        self.whole = whole;
        self.blended = blended;
        self.glassy = glassy;
        self.group_glass = group_glass;
        self.casters = casters;
        self.group_casters = group_casters;
        self.splat_casters = splat_casters;
        if mono {
            self.fill(backend, i, size, max_size);
        }
    }

    /// Whether slot `i` was last filled to draw both its eyes at once
    /// ([`SceneFrame::stereo`]), into a [`RenderTarget::Views`] pass.
    pub(crate) fn stereo(&self, i: usize) -> bool {
        self.slots
            .get(i)
            .and_then(Option::as_ref)
            .is_some_and(|s| s.views.is_some())
    }

    /// Append the passes of every slot filled since it last rendered: its
    /// shadow casters, then its scene.
    /// Record the passes of every slot due to render. Slot `direct.0`
    /// ([`direct_slot`](Self::direct_slot)) renders its picture's pass into
    /// `direct.1`, the surface, instead, against `direct.2` as its depth
    /// where named (which the pass then keeps); a slot whose picture does
    /// not hold its last render renders it again. Whether the scene's depth
    /// went into `direct.2`.
    pub(crate) fn encode(
        &mut self,
        commands: &mut Vec<DrawCommand>,
        passes: &mut Vec<RenderPass>,
        dispatches: &mut Vec<Dispatch>,
        direct: Option<(usize, RenderTarget, Option<TextureId>)>,
    ) -> bool {
        // A new frame's uploads start the budget over.
        self.spent = 0;
        let mut kept_depth = false;
        // Lightmaps baked on the device ahead of every scene reading them.
        self.encode_bakes(commands, passes);
        self.encode_probes(commands, passes);
        for (i, slot) in self.slots.iter_mut().enumerate() {
            let Some(slot) = slot else {
                continue;
            };
            let into = direct
                .filter(|&(at, ..)| at == i)
                .map(|(_, target, _)| target);
            let into_depth = direct.filter(|&(at, ..)| at == i).and_then(|(.., d)| d);
            let Some(targets) = slot.targets.filter(|_| slot.pending || slot.direct) else {
                continue;
            };
            slot.pending = false;
            slot.direct = into.is_some();
            if slot.traced.as_ref().is_some_and(|t| t.on) {
                SceneLane::encode_traced(
                    &mut self.stats,
                    (self.shared, self.trace_pipelines),
                    slot,
                    targets,
                    into,
                    commands,
                    passes,
                );
                continue;
            }
            let Some((instances, _)) = slot.instances else {
                continue;
            };
            // The morphs the device does, ahead of every pass of the slot.
            if let (Some((records, _)), Some(Some(morph))) = (slot.morph_records, self.morph_kernel)
            {
                for (k, &(out, source, vertices)) in slot.morph_jobs.iter().enumerate() {
                    dispatches.push(Dispatch {
                        pipeline: morph,
                        buffers: [
                            Some((out, 0)),
                            Some((source, 0)),
                            Some((source, 0)),
                            Some((records, k * JOB_BYTES)),
                        ],
                        groups: [vertices.div_ceil(MORPH_THREADS), 1, 1],
                        before: passes.len() as u32,
                    });
                }
                self.stats.compute_dispatches += slot.morph_jobs.len() as u32;
            }
            // The splat clouds sorted on the GPU, ahead of every pass of the
            // slot: the keys, then each radix pass.
            if let Some(Some([keys, count, scan, offsets, scatter])) = self.sort_kernels {
                let before = passes.len() as u32;
                for job in &slot.splat_sorts {
                    let mut push = |pipeline, record: usize, groups: u32| {
                        dispatches.push(Dispatch {
                            pipeline,
                            buffers: [
                                Some((job.source, 0)),
                                Some((job.scratch, 0)),
                                Some((job.sorted, 0)),
                                Some((job.jobs, record * JOB_BYTES)),
                            ],
                            groups: [groups.max(1), 1, 1],
                            before,
                        });
                    };
                    push(keys, 0, job.splats.div_ceil(SORT_THREADS));
                    for record in [1, 2] {
                        push(count, record, job.groups);
                        push(scan, record, job.groups.div_ceil(SORT_THREADS));
                        push(offsets, record, job.groups.div_ceil(SORT_THREADS));
                        push(scatter, record, job.groups);
                    }
                }
                self.stats.compute_dispatches += 9 * slot.splat_sorts.len() as u32;
            }
            // The buckets culled on the GPU, ahead of every pass of the slot:
            // their arguments started over, then each bucket's rows.
            let cull = slot.cull.filter(|_| !slot.cull_jobs.is_empty());
            if let (Some(c), Some(Some([rows, clusters, reset]))) = (cull, self.cull_kernels) {
                let before = passes.len() as u32;
                dispatches.push(Dispatch {
                    pipeline: reset,
                    buffers: [
                        Some((c.jobs, 0)),
                        Some((c.jobs, 0)),
                        Some((c.args, 0)),
                        Some((c.jobs, 0)),
                    ],
                    groups: [slot.cull_jobs.len() as u32, 1, 1],
                    before,
                });
                for (k, job) in slot.cull_jobs.iter().enumerate() {
                    let source = job.source.unwrap_or(instances);
                    let (pipeline, read, threads) = match job.cull {
                        Cull::Rows { rows: n, .. } => (rows, c.kept, n),
                        Cull::Clusters {
                            mesh, clusters: n, ..
                        } => (clusters, mesh, n),
                    };
                    dispatches.push(Dispatch {
                        pipeline,
                        buffers: [
                            Some((source, 0)),
                            Some((read, 0)),
                            Some((c.args, 0)),
                            Some((c.jobs, k * JOB_BYTES)),
                        ],
                        groups: [threads.div_ceil(CULL_THREADS), 1, 1],
                        before,
                    });
                }
                self.stats.compute_dispatches += slot.cull_jobs.len() as u32 + 1;
            }
            let instanced = |mesh: &GpuMesh, first: u32, count: u32| {
                (
                    Geometry::InstancedMesh {
                        vertex_buffer: mesh.vertices,
                        index_buffer: mesh.indices,
                        index_format: mesh.format,
                        index_offset: 0,
                        index_count: mesh.count,
                        count,
                    },
                    first as usize * SceneInstance::SIZE,
                )
            };
            // A draw's geometry, instance buffer and offset: through its cull
            // job's arguments and kept rows, or its own.
            let drawn = |mesh: &GpuMesh, draw: &Draw| match (draw.indirect, cull) {
                (Some(Indirect::Rows(k)), Some(c)) => (
                    Geometry::InstancedMeshIndirect {
                        vertex_buffer: mesh.vertices,
                        index_buffer: mesh.indices,
                        index_format: mesh.format,
                        args: c.args,
                        args_offset: k as usize * Geometry::INDIRECT_ARGS,
                    },
                    c.kept,
                    draw.first as usize * SceneInstance::SIZE,
                ),
                (Some(Indirect::Clusters(k)), Some(c)) => (
                    Geometry::InstancedMeshIndirect {
                        vertex_buffer: mesh.vertices,
                        index_buffer: c.args,
                        index_format: IndexFormat::U32,
                        args: c.args,
                        args_offset: k as usize * Geometry::INDIRECT_ARGS,
                    },
                    draw.buffer.unwrap_or(instances),
                    draw.first as usize * SceneInstance::SIZE,
                ),
                _ => {
                    let (geometry, offset) = instanced(mesh, draw.first, draw.count);
                    (geometry, draw.buffer.unwrap_or(instances), offset)
                }
            };
            if let Some(shadow) = slot.shadow
                && !slot.shadow_draws.is_empty()
            {
                let first_command = commands.len() as u32;
                for draw in &slot.shadow_draws {
                    if draw.grass {
                        if let (Some((_, group)), Some(pipeline), Some(mesh)) = (
                            slot.grass_shadow_group,
                            self.grass_depth_pipeline,
                            self.grass_mesh,
                        ) {
                            let (geometry, instance_offset) =
                                instanced(&mesh, draw.first, draw.count);
                            let [x, y, w, h] = draw.scissor;
                            commands.push(DrawCommand {
                                pipeline,
                                bind_group: Some(group),
                                geometry,
                                instance_buffer: instances,
                                instance_offset,
                                uniforms: InlineUniforms::EMPTY,
                                scissor: Some((x, y, w, h)),
                            });
                            self.stats.shadow_draws += 1;
                        }
                        continue;
                    }
                    let mesh = if draw.splats {
                        self.line_mesh
                    } else {
                        self.meshes.get(draw.mesh.index()).copied().flatten()
                    };
                    let Some(mesh) = mesh else {
                        continue;
                    };
                    let mesh = &mesh;
                    let groups = match draw.skin {
                        Some(k) => slot
                            .skin_shadow_groups
                            .get(k as usize)
                            .copied()
                            .flatten()
                            .map(|(_, _, g)| g),
                        None => slot
                            .shadow_groups
                            .get(draw.material.index())
                            .copied()
                            .flatten()
                            .map(|(_, g)| g),
                    };
                    let pipeline = if draw.splats {
                        self.splat_depth_pipeline
                    } else {
                        depth_in(
                            &self.materials,
                            &self.hooked,
                            &self.depth_pipelines,
                            mesh,
                            (draw.material, draw.whole),
                        )
                    };
                    let (Some(groups), Some(pipeline)) = (groups, pipeline) else {
                        continue;
                    };
                    let (geometry, instance_offset) = instanced(mesh, draw.first, draw.count);
                    let [x, y, w, h] = draw.scissor;
                    commands.push(DrawCommand {
                        pipeline,
                        bind_group: Some(groups[draw.cascade]),
                        geometry,
                        instance_buffer: draw.buffer.unwrap_or(instances),
                        instance_offset,
                        uniforms: InlineUniforms::EMPTY,
                        scissor: Some((x, y, w, h)),
                    });
                    self.stats.shadow_draws += 1;
                }
                // The atlas holds, once drawn, the views this pass leaves.
                slot.local.drawn.clear();
                slot.local.drawn.extend_from_slice(&slot.local.pending);
                passes.push(RenderPass {
                    target: RenderTarget::Texture(shadow.color),
                    load: if slot.shadow_keeps {
                        LoadOp::Load
                    } else {
                        LoadOp::Clear([1.0; 4])
                    },
                    depth: Some(DepthAttachment {
                        texture: shadow.depth,
                        clear: 0.0,
                    }),
                    first_command,
                    command_count: commands.len() as u32 - first_command,
                });
                self.stats.shadow_passes += 1;
            }
            // The grass's tiles into a view's depth.
            let grass_depth = {
                let drawn = match (
                    slot.grass_group,
                    self.grass_depth_pipeline,
                    self.grass_mesh,
                    (slot.grass_tiles.0, slot.grass_near),
                ) {
                    (Some((_, group)), Some(pipeline), Some(mesh), (first, count)) if count > 0 => {
                        let (geometry, instance_offset) = instanced(&mesh, first, count);
                        Some((pipeline, group, geometry, instance_offset))
                    }
                    _ => None,
                };
                move |scissor| {
                    drawn.map(|(pipeline, group, geometry, instance_offset)| DrawCommand {
                        pipeline,
                        bind_group: Some(group),
                        geometry,
                        instance_buffer: instances,
                        instance_offset,
                        uniforms: InlineUniforms::EMPTY,
                        scissor,
                    })
                }
            };
            // The ambient occlusion: the view's depth of the opaque draws,
            // its occlusion, then the blur across and down.
            if let (Some(ao), [Some(raw), Some(blur), gi, ssr, down, nearest_down], Some(shared)) =
                (slot.occlusion, self.ao_pipelines, self.shared)
            {
                let scissor = Some((
                    slot.used[0].div_ceil(2).min(ao.size[0]),
                    slot.used[1].div_ceil(2).min(ao.size[1]),
                ))
                .map(|(w, h)| (0, 0, w, h));
                let pass = |target, clear, first: u32, count: u32| RenderPass {
                    target: RenderTarget::Texture(target),
                    load: LoadOp::Clear(clear),
                    depth: Some(DepthAttachment {
                        texture: ao.depth,
                        clear: 0.0,
                    }),
                    first_command: first,
                    command_count: count,
                };
                let first_command = commands.len() as u32;
                for draw in &slot.draws[..slot.opaque.min(slot.draws.len())] {
                    let Some(Some(mesh)) = self.meshes.get(draw.mesh.index()) else {
                        continue;
                    };
                    let group = match draw.skin {
                        Some(k) => slot
                            .skin_groups
                            .get(k as usize)
                            .copied()
                            .flatten()
                            .map(|(_, _, g)| g),
                        None => slot
                            .groups
                            .get(draw.material.index())
                            .copied()
                            .flatten()
                            .map(|(_, g)| g),
                    };
                    let (Some(group), Some(pipeline)) = (
                        group,
                        depth_in(
                            &self.materials,
                            &self.hooked,
                            &self.depth_pipelines,
                            mesh,
                            (draw.material, drops_none(draw.pipeline)),
                        ),
                    ) else {
                        continue;
                    };
                    let (geometry, instance_buffer, instance_offset) = drawn(mesh, draw);
                    commands.push(DrawCommand {
                        pipeline,
                        bind_group: Some(group),
                        geometry,
                        instance_buffer,
                        instance_offset,
                        uniforms: InlineUniforms::EMPTY,
                        scissor,
                    });
                }
                commands.extend(grass_depth(scissor));
                passes.push(pass(
                    ao.view_depth,
                    [1.0; 4],
                    first_command,
                    commands.len() as u32 - first_command,
                ));
                // The nearest depth's coarser levels, each from the one
                // before, which the reflections' rays march through.
                if let (true, Some(down), Some(levels)) = (slot.ssr_on, nearest_down, ao.nearest) {
                    let (geometry, instance_offset) = instanced(&shared.screen, 0, 1);
                    let (mut w, mut h) = scissor.map_or((0, 0), |(_, _, w, h)| (w, h));
                    for level in &levels {
                        (w, h) = (w.div_ceil(2), h.div_ceil(2));
                        passes.push(RenderPass {
                            target: RenderTarget::Texture(level.texture),
                            load: LoadOp::Clear([1.0; 4]),
                            depth: Some(DepthAttachment {
                                texture: level.depth,
                                clear: 0.0,
                            }),
                            first_command: commands.len() as u32,
                            command_count: 1,
                        });
                        commands.push(DrawCommand {
                            pipeline: down,
                            bind_group: Some(level.group),
                            geometry,
                            instance_buffer: instances,
                            instance_offset,
                            uniforms: InlineUniforms::EMPTY,
                            scissor: Some((0, 0, w.min(level.size[0]), h.min(level.size[1]))),
                        });
                    }
                }
                // The water's reflections, from the fill before's picture.
                if let (true, Some(pipeline), Some((_, group)), Some(mesh), Some(target)) = (
                    slot.water_traced,
                    self.water_pipelines[0],
                    slot.water_trace_group,
                    self.water_mesh,
                    ao.water,
                ) {
                    let (geometry, instance_offset) = instanced(&mesh, 0, 1);
                    passes.push(pass(target, [0.0; 4], commands.len() as u32, 1));
                    commands.push(DrawCommand {
                        pipeline,
                        bind_group: Some(group),
                        geometry,
                        instance_buffer: instances,
                        instance_offset,
                        uniforms: InlineUniforms::EMPTY,
                        scissor,
                    });
                }
                let (geometry, instance_offset) = instanced(&shared.screen, 0, 1);
                // The light bounced from the fill before, which the last
                // blur keeps beside the occlusion.
                // The screen's reflections, from the fill before's picture.
                if let (true, Some(ssr), Some((_, group)), Some(reflect)) =
                    (slot.ssr_on, ssr, slot.ssr_group, ao.reflect)
                {
                    passes.push(pass(reflect, [0.0; 4], commands.len() as u32, 1));
                    commands.push(DrawCommand {
                        pipeline: ssr,
                        bind_group: Some(group),
                        geometry,
                        instance_buffer: instances,
                        instance_offset,
                        uniforms: InlineUniforms::EMPTY,
                        scissor,
                    });
                }
                if let (true, Some(gi), Some((_, group))) = (slot.gi_on, gi, slot.gi_group) {
                    passes.push(pass(
                        ao.light,
                        [0.0, 0.0, 0.0, 1.0],
                        commands.len() as u32,
                        1,
                    ));
                    commands.push(DrawCommand {
                        pipeline: gi,
                        bind_group: Some(group),
                        geometry,
                        instance_buffer: instances,
                        instance_offset,
                        uniforms: InlineUniforms::EMPTY,
                        scissor,
                    });
                }
                // The view's depth's coarser levels, each from the one
                // before, which the occlusion's far taps read.
                if let (true, Some(down)) = (slot.ao_on, down) {
                    let (mut w, mut h) = scissor.map_or((0, 0), |(_, _, w, h)| (w, h));
                    for level in &ao.levels {
                        (w, h) = (w.div_ceil(2), h.div_ceil(2));
                        passes.push(RenderPass {
                            target: RenderTarget::Texture(level.texture),
                            load: LoadOp::Clear([1.0; 4]),
                            depth: Some(DepthAttachment {
                                texture: level.depth,
                                clear: 0.0,
                            }),
                            first_command: commands.len() as u32,
                            command_count: 1,
                        });
                        commands.push(DrawCommand {
                            pipeline: down,
                            bind_group: Some(level.group),
                            geometry,
                            instance_buffer: instances,
                            instance_offset,
                            uniforms: InlineUniforms::EMPTY,
                            scissor: Some((0, 0, w.min(level.size[0]), h.min(level.size[1]))),
                        });
                    }
                }
                for (k, (pipeline, target)) in
                    [(raw, ao.occlusion), (blur, ao.across), (blur, ao.occlusion)]
                        .into_iter()
                        .enumerate()
                        .filter(|_| slot.ao_on)
                {
                    passes.push(pass(target, [1.0, 0.0, 0.0, 1.0], commands.len() as u32, 1));
                    commands.push(DrawCommand {
                        pipeline,
                        bind_group: Some(ao.groups[k]),
                        geometry,
                        instance_buffer: instances,
                        instance_offset,
                        uniforms: InlineUniforms::EMPTY,
                        scissor,
                    });
                }
                self.stats.occlusion_passes += 1;
            }
            // With TAA or a depth of field, the view's depth of the opaque
            // draws, which the resolve reprojects by and the depth of field
            // blurs by.
            if let Some(view_depth) = slot.post.as_ref().and_then(|c| c.view_depth) {
                let first_command = commands.len() as u32;
                for draw in &slot.draws[..slot.opaque.min(slot.draws.len())] {
                    let Some(Some(mesh)) = self.meshes.get(draw.mesh.index()) else {
                        continue;
                    };
                    let group = match draw.skin {
                        Some(k) => slot
                            .skin_groups
                            .get(k as usize)
                            .copied()
                            .flatten()
                            .map(|(_, _, g)| g),
                        None => slot
                            .groups
                            .get(draw.material.index())
                            .copied()
                            .flatten()
                            .map(|(_, g)| g),
                    };
                    let (Some(group), Some(pipeline)) = (
                        group,
                        depth_in(
                            &self.materials,
                            &self.hooked,
                            &self.depth_pipelines,
                            mesh,
                            (draw.material, drops_none(draw.pipeline)),
                        ),
                    ) else {
                        continue;
                    };
                    let (geometry, instance_buffer, instance_offset) = drawn(mesh, draw);
                    commands.push(DrawCommand {
                        pipeline,
                        bind_group: Some(group),
                        geometry,
                        instance_buffer,
                        instance_offset,
                        uniforms: InlineUniforms::EMPTY,
                        scissor: Some((0, 0, slot.used[0], slot.used[1])),
                    });
                }
                commands.extend(grass_depth(Some((0, 0, slot.used[0], slot.used[1]))));
                // The water's surface over them, so what reads the depth
                // finds the surface and not what lies under it.
                if let (true, Some(pipeline), Some((_, group)), Some(mesh)) = (
                    slot.water_on,
                    self.water_depth_pipeline,
                    slot.water_group,
                    self.water_mesh,
                ) {
                    let (geometry, instance_offset) = instanced(&mesh, 0, 1);
                    commands.push(DrawCommand {
                        pipeline,
                        bind_group: Some(group),
                        geometry,
                        instance_buffer: instances,
                        instance_offset,
                        uniforms: InlineUniforms::EMPTY,
                        scissor: Some((0, 0, slot.used[0], slot.used[1])),
                    });
                }
                passes.push(RenderPass {
                    target: RenderTarget::Texture(view_depth),
                    load: LoadOp::Clear([1.0; 4]),
                    depth: Some(DepthAttachment {
                        texture: targets.depth,
                        clear: 0.0,
                    }),
                    first_command,
                    command_count: commands.len() as u32 - first_command,
                });
                self.stats.passes += 1;
            }
            // With TAA or a motion blur, how far what moved did, where the
            // view's depth holds it; cleared to no motion even when nothing
            // moves, once after a fill something did.
            if let Some(chain) = slot.post.as_mut()
                && let Some(taa) = chain.motion
            {
                let half = usize::from(chain.hdr);
                let first_command = commands.len() as u32;
                let opaque = &slot.draws[..slot.opaque.min(slot.draws.len())];
                for draw in opaque {
                    let swaying = draw.skin.is_none().then(|| {
                        chain
                            .motion_sways
                            .iter()
                            .find(|m| m.live && m.material == draw.material)
                    });
                    let swaying = swaying.flatten().map(|m| m.group);
                    if !draw.moves && swaying.is_none() {
                        continue;
                    }
                    let Some(Some(mesh)) = self.meshes.get(draw.mesh.index()) else {
                        continue;
                    };
                    let group = match draw.skin {
                        Some(k) => chain.motion_skins.get(k as usize).copied().flatten(),
                        None => swaying.or(Some(taa.motion_group)),
                    };
                    let (Some(group), Some(pipeline)) =
                        (group, self.motion_pipelines[half][depth_index(mesh)])
                    else {
                        continue;
                    };
                    let (geometry, instance_buffer, instance_offset) = drawn(mesh, draw);
                    commands.push(DrawCommand {
                        pipeline,
                        bind_group: Some(group),
                        geometry,
                        instance_buffer,
                        instance_offset,
                        uniforms: InlineUniforms::EMPTY,
                        scissor: Some((0, 0, slot.used[0], slot.used[1])),
                    });
                    self.stats.motion_draws += 1;
                }
                let count = commands.len() as u32 - first_command;
                if count > 0 || chain.motion_stale {
                    passes.push(RenderPass {
                        target: RenderTarget::Texture(taa.motion),
                        load: LoadOp::Clear([0.0; 4]),
                        depth: Some(DepthAttachment {
                            texture: targets.depth,
                            clear: 0.0,
                        }),
                        first_command,
                        command_count: count,
                    });
                    self.stats.passes += 1;
                }
                chain.motion_stale = count > 0;
            }
            // With a highlight, the depth of what the frame highlights; cleared
            // once after a fill that highlighted something, when nothing is.
            if let Some(chain) = slot.post.as_mut()
                && let Some(mask) = chain.highlighted
            {
                let first_command = commands.len() as u32;
                for draw in &slot.highlights {
                    let Some(Some(mesh)) = self.meshes.get(draw.mesh.index()) else {
                        continue;
                    };
                    let group = slot
                        .groups
                        .get(draw.material.index())
                        .copied()
                        .flatten()
                        .map(|(_, g)| g);
                    let (Some(group), Some(pipeline)) = (
                        group,
                        depth_in(
                            &self.materials,
                            &self.hooked,
                            &self.depth_pipelines,
                            mesh,
                            (draw.material, drops_none(draw.pipeline)),
                        ),
                    ) else {
                        continue;
                    };
                    let (geometry, instance_buffer, instance_offset) = drawn(mesh, draw);
                    commands.push(DrawCommand {
                        pipeline,
                        bind_group: Some(group),
                        geometry,
                        instance_buffer,
                        instance_offset,
                        uniforms: InlineUniforms::EMPTY,
                        scissor: Some((0, 0, slot.used[0], slot.used[1])),
                    });
                }
                let count = commands.len() as u32 - first_command;
                if count > 0 || chain.highlight_stale {
                    passes.push(RenderPass {
                        target: RenderTarget::Texture(mask),
                        load: LoadOp::Clear([1.0; 4]),
                        depth: Some(DepthAttachment {
                            texture: targets.depth,
                            clear: 0.0,
                        }),
                        first_command,
                        command_count: count,
                    });
                    self.stats.passes += 1;
                }
                chain.highlight_stale = count > 0;
            }
            let first_command = commands.len() as u32;
            let hdr = slot.post.as_ref().is_some_and(|c| c.hdr);
            let sky = match (slot.sky, self.sky_pipeline[usize::from(hdr)], self.shared) {
                (Some((_, group)), Some(pipeline), Some(shared)) if slot.sky_drawn => {
                    let (geometry, instance_offset) = instanced(&shared.screen, 0, 1);
                    Some(DrawCommand {
                        pipeline,
                        bind_group: Some(group),
                        geometry,
                        instance_buffer: instances,
                        instance_offset,
                        uniforms: InlineUniforms::EMPTY,
                        scissor: Some((0, 0, slot.used[0], slot.used[1])),
                    })
                }
                _ => None,
            };
            // The water over the opaque draws and the sky, before the
            // blended: what it lets through, then its light, in one draw
            // where the device blends two sources.
            let water = match (slot.water_on, slot.water_group, self.water_mesh) {
                (true, Some((_, group)), Some(mesh)) => {
                    let h = usize::from(hdr);
                    let (geometry, instance_offset) = instanced(&mesh, 0, 1);
                    let draw = |pipeline| DrawCommand {
                        pipeline,
                        bind_group: Some(group),
                        geometry,
                        instance_buffer: instances,
                        instance_offset,
                        uniforms: InlineUniforms::EMPTY,
                        scissor: Some((0, 0, slot.used[0], slot.used[1])),
                    };
                    // Made only where the device blends two sources.
                    if let Some(lit) = self.water_pipelines[5 + h] {
                        Some([Some(draw(lit)), None])
                    } else {
                        self.water_pipelines[1 + 2 * h]
                            .zip(self.water_pipelines[2 + 2 * h])
                            .map(|(filter, light)| [Some(draw(filter)), Some(draw(light))])
                    }
                }
                _ => None,
            };
            // The grass's tiles, with the opaque draws.
            let grass = match (slot.grass_group, self.grass_mesh, slot.grass_tiles) {
                (Some((_, group)), Some(mesh), (first, count)) if count > 0 => {
                    self.grass_pipelines[usize::from(hdr)].map(|pipeline| {
                        let (geometry, instance_offset) = instanced(&mesh, first, count);
                        DrawCommand {
                            pipeline,
                            bind_group: Some(group),
                            geometry,
                            instance_buffer: instances,
                            instance_offset,
                            uniforms: InlineUniforms::EMPTY,
                            scissor: Some((0, 0, slot.used[0], slot.used[1])),
                        }
                    })
                }
                _ => None,
            };
            if grass.is_some() {
                self.stats.draws += 1;
            }
            let glass_first = slot.glass_first.min(slot.draws.len());
            for (k, draw) in slot.draws[..glass_first].iter().enumerate() {
                if k == slot.opaque {
                    commands.extend(grass);
                    commands.extend(sky);
                    commands.extend(water.into_iter().flatten().flatten());
                }
                // A run of particle chunks over their template, or of decals'
                // boxes.
                if let Some(Some(gpu)) = self.materials.get(draw.material.index())
                    && gpu.own_program()
                {
                    let group = slot
                        .glass_groups
                        .get(draw.material.index())
                        .copied()
                        .flatten();
                    let (mesh, pipeline) = if let Some(over) = gpu.lines {
                        (
                            self.line_mesh,
                            self.line_pipelines[usize::from(over)][usize::from(hdr)],
                        )
                    } else if gpu.splats {
                        (self.line_mesh, self.splat_pipelines[usize::from(hdr)])
                    } else if gpu.decal {
                        (
                            self.meshes.get(draw.mesh.index()).copied().flatten(),
                            self.decal_pipelines[usize::from(hdr)],
                        )
                    } else {
                        (
                            self.particle_mesh,
                            self.particle_pipelines[usize::from(hdr)],
                        )
                    };
                    if let (Some((_, _, group)), Some(mesh), Some(pipeline)) =
                        (group, mesh, pipeline)
                    {
                        let (geometry, instance_offset) = instanced(&mesh, draw.first, draw.count);
                        commands.push(DrawCommand {
                            pipeline,
                            bind_group: Some(group),
                            geometry,
                            instance_buffer: draw.buffer.unwrap_or(instances),
                            instance_offset,
                            uniforms: InlineUniforms::EMPTY,
                            scissor: Some((0, 0, slot.used[0], slot.used[1])),
                        });
                        self.stats.draws += 1;
                        self.stats.instances += draw.count;
                    }
                    continue;
                }
                let Some(Some(mesh)) = self.meshes.get(draw.mesh.index()) else {
                    continue;
                };
                let group = match draw.skin {
                    Some(k) => slot
                        .skin_groups
                        .get(k as usize)
                        .copied()
                        .flatten()
                        .map(|(_, _, g)| g),
                    None => slot
                        .groups
                        .get(draw.material.index())
                        .copied()
                        .flatten()
                        .map(|(_, g)| g),
                };
                let (Some(group), Some(pipeline)) = (
                    group,
                    made_in(&self.pipelines, &self.hooked, hdr, draw.pipeline),
                ) else {
                    continue;
                };
                let (geometry, instance_buffer, instance_offset) = drawn(mesh, draw);
                commands.push(DrawCommand {
                    pipeline,
                    bind_group: Some(group),
                    geometry,
                    instance_buffer,
                    instance_offset,
                    uniforms: InlineUniforms::EMPTY,
                    scissor: Some((0, 0, slot.used[0], slot.used[1])),
                });
                self.stats.draws += 1;
                self.stats.instances += draw.count;
            }
            if slot.opaque >= glass_first {
                commands.extend(grass);
                commands.extend(sky);
                commands.extend(water.into_iter().flatten().flatten());
            }
            let picture = slot.post.as_ref().map_or(targets.color, |c| c.textures[0]);
            if into.is_some() {
                self.stats.direct += 1;
            }
            // With glass in view, the rest is drawn into the picture under
            // it, which the glass's pass copies into the picture first.
            let under = slot
                .post
                .as_ref()
                .and_then(|c| c.behind)
                .filter(|_| glass_first < slot.draws.len());
            // Both eyes at once: the draws' two-view twins, against a
            // depth a layer an eye.
            let mut depth = targets.depth;
            if let (Some(RenderTarget::Views(_)), Some((views, _))) = (into, slot.view_depth) {
                depth = views;
                for c in &mut commands[first_command as usize..] {
                    c.pipeline = self
                        .twins
                        .of
                        .get(&c.pipeline)
                        .copied()
                        .unwrap_or(c.pipeline);
                }
            }
            // Straight into the target, against the depth it names.
            if into.is_some()
                && let Some(d) = into_depth
            {
                depth = d;
                kept_depth = true;
            }
            passes.push(RenderPass {
                target: into.unwrap_or(RenderTarget::Texture(under.map_or(picture, |(t, _)| t))),
                load: LoadOp::Clear(slot.clear),
                depth: Some(DepthAttachment {
                    texture: depth,
                    clear: 0.0,
                }),
                first_command,
                command_count: commands.len() as u32 - first_command,
            });
            self.stats.passes += 1;
            let h = usize::from(hdr);
            // The blurred levels of the picture under the glass, before
            // the glass reads them, where a pane in view blurs: the half-size
            // one, then all of them packed into their atlas from it.
            if let (true, Some(_), Some(shared), Some(pack), Some(copy), Some(blur)) = (
                slot.glass_blurs,
                under,
                self.shared,
                self.behind_blur_pipelines[h],
                self.behind_pipelines[h],
                slot.post.as_ref().and_then(|c| c.behind_blur),
            ) {
                let (geometry, instance_offset) = instanced(&shared.screen, 0, 1);
                for k in 0..2 {
                    let (target, pipeline, [w, h]) = if k == 0 {
                        (blur.half, copy, post::level_size(targets.size, 1))
                    } else {
                        (blur.atlas, pack, blur_atlas_size(targets.size))
                    };
                    passes.push(RenderPass {
                        target: RenderTarget::Texture(target),
                        load: LoadOp::Clear([0.0; 4]),
                        depth: Some(DepthAttachment {
                            texture: blur.depths[k],
                            clear: 0.0,
                        }),
                        first_command: commands.len() as u32,
                        command_count: 1,
                    });
                    commands.push(DrawCommand {
                        pipeline,
                        bind_group: Some(blur.groups[k]),
                        geometry,
                        instance_buffer: instances,
                        instance_offset,
                        uniforms: InlineUniforms::EMPTY,
                        scissor: Some((0, 0, w, h)),
                    });
                }
                self.stats.passes += 2;
            }
            if let (Some((_, copy_group)), Some(shared), Some(copy)) =
                (under, self.shared, self.behind_pipelines[h])
            {
                let first_command = commands.len() as u32;
                let (geometry, instance_offset) = instanced(&shared.screen, 0, 1);
                commands.push(DrawCommand {
                    pipeline: copy,
                    bind_group: Some(copy_group),
                    geometry,
                    instance_buffer: instances,
                    instance_offset,
                    uniforms: InlineUniforms::EMPTY,
                    scissor: Some((0, 0, slot.used[0], slot.used[1])),
                });
                for draw in &slot.draws[glass_first..] {
                    let Some(Some(mesh)) = self.meshes.get(draw.mesh.index()) else {
                        continue;
                    };
                    let group = match draw.skin {
                        Some(p) => slot
                            .glass_skin_groups
                            .get(p as usize)
                            .copied()
                            .flatten()
                            .map(|(_, _, _, g)| g),
                        None => slot
                            .glass_groups
                            .get(draw.material.index())
                            .copied()
                            .flatten()
                            .map(|(_, _, g)| g),
                    };
                    let (Some(group), Some(pipeline)) =
                        (group, self.glass_pipelines[h][draw.pipeline])
                    else {
                        continue;
                    };
                    let (geometry, instance_buffer, instance_offset) = drawn(mesh, draw);
                    commands.push(DrawCommand {
                        pipeline,
                        bind_group: Some(group),
                        geometry,
                        instance_buffer,
                        instance_offset,
                        uniforms: InlineUniforms::EMPTY,
                        scissor: Some((0, 0, slot.used[0], slot.used[1])),
                    });
                    self.stats.draws += 1;
                    self.stats.instances += draw.count;
                }
                passes.push(RenderPass {
                    target: RenderTarget::Texture(picture),
                    load: LoadOp::Clear(slot.clear),
                    depth: Some(DepthAttachment {
                        texture: targets.depth,
                        clear: 0.0,
                    }),
                    first_command,
                    command_count: commands.len() as u32 - first_command,
                });
                self.stats.passes += 1;
            }
            // The post chain over the picture, its last pass into the
            // targets.
            // An odd fill resolves into the other history.
            let odd = slot.taa_fills % 2 == 1;
            if let (Some(chain), Some(shared)) = (&slot.post, self.shared) {
                let (geometry, instance_offset) = instanced(&shared.screen, 0, 1);
                let groups = if odd && (chain.history.is_some() || chain.meter.is_some()) {
                    &chain.odd
                } else {
                    &chain.groups
                };
                for (step, &group) in chain.steps.iter().zip(groups) {
                    let (k, past) = post_index(step.kind, hdr);
                    // A pass with its own program, or a step of the chain's.
                    let own = match step.kind {
                        StepKind::Pass(i) => match slot.pass_ready.get(usize::from(i)) {
                            Some(Some(ready)) => Some(ready),
                            _ => continue,
                        },
                        _ => None,
                    };
                    let Some(pipeline) = own.map(|r| r.pipeline).or(self.post_pipelines[past][k])
                    else {
                        continue;
                    };
                    let level = post::level(step.target, chain.blooms);
                    let (target, depth) = match (step.target, chain.history) {
                        (OUTPUT, _) => (targets.color, targets.depth),
                        (RESOLVED, Some(history)) => (history[usize::from(odd)], targets.depth),
                        (STREAKED | STREAKS | TILED | NEARED, _) => match chain.streak {
                            Some(m) if step.target == STREAKED => (m[0], targets.depth),
                            Some(m) if step.target == STREAKS => (m[1], targets.depth),
                            Some(m) if step.target == TILED => (m[2], m[4]),
                            Some(m) => (m[3], m[4]),
                            None => continue,
                        },
                        (METERED, _) => match chain.meter {
                            Some(m) => (m.texels[usize::from(odd)], m.depth),
                            None => continue,
                        },
                        (OUTLINED, _) => match chain.outlined {
                            Some(o) => (o, targets.depth),
                            None => continue,
                        },
                        (SHAFTED | SHAFT_LIGHT, _) => match (chain.shafted, chain.froxels) {
                            (Some(o), _) if step.target == SHAFTED => (o[0], targets.depth),
                            (Some(o), Some((_, d, _))) => (o[1], d),
                            (Some(o), None) => (o[1], chain.depths[0]),
                            (None, _) => continue,
                        },
                        (FROXELS, _) => match chain.froxels {
                            Some((f, d, _)) => (f, d),
                            None => continue,
                        },
                        (PASSED | PASSED_AGAIN, _) => match chain.passed {
                            Some(p) => (p[usize::from(step.target == PASSED_AGAIN)], targets.depth),
                            None => continue,
                        },
                        (SHOWN | SHOWN_AGAIN, _) => match chain.shown {
                            Some(p) => (p[usize::from(step.target == SHOWN_AGAIN)], targets.depth),
                            None => continue,
                        },
                        (FOCUSED | UNFOCUSED | DEFOCUSED, _) => match chain.focus {
                            Some(f) if step.target == FOCUSED => (f[0], targets.depth),
                            Some(f) if step.target == UNFOCUSED => (f[1], chain.depths[0]),
                            Some(f) => (f[2], chain.depths[0]),
                            None => continue,
                        },
                        (t, _) => (chain.textures[t], chain.depths[level as usize - 1]),
                    };
                    // The froxels' atlas, drawn whole.
                    let froxel = matches!(step.kind, StepKind::FroxelLight | StepKind::FroxelSum);
                    let [w, h] = if step.target == METERED {
                        [1, 1]
                    } else if let (true, Some((_, _, atlas))) = (froxel, chain.froxels) {
                        atlas
                    } else if step.target == TILED || step.target == NEARED {
                        post::tiles_used(chain.tile, slot.used, targets.size)
                    } else {
                        post::level_used(slot.used, targets.size, level)
                    };
                    // One reading its own history draws into its pair, into
                    // the one it did not draw into last (its first time,
                    // the other cleared), and is copied on into the target.
                    let mut copied = None;
                    let mut drawn_into = target;
                    let mut turn = 0;
                    if let (Some(ready), StepKind::Pass(i)) = (own, step.kind)
                        && let Some(pair) = ready.own
                        && let Some(o) = slot
                            .pass_draws
                            .get_mut(usize::from(i))
                            .and_then(|d| d.own.as_mut())
                    {
                        turn = 1 - o.last;
                        o.last = turn;
                        if core::mem::take(&mut o.fresh) {
                            passes.push(RenderPass {
                                target: RenderTarget::Texture(pair.textures[1 - turn]),
                                load: LoadOp::Clear([0.0; 4]),
                                depth: None,
                                first_command: commands.len() as u32,
                                command_count: 0,
                            });
                        }
                        drawn_into = pair.textures[turn];
                        copied = Some((pair, target));
                    }
                    passes.push(RenderPass {
                        target: RenderTarget::Texture(drawn_into),
                        load: LoadOp::Clear([0.0; 4]),
                        // A pass's program draws without a depth.
                        depth: own.is_none().then_some(DepthAttachment {
                            texture: depth,
                            clear: 0.0,
                        }),
                        first_command: commands.len() as u32,
                        command_count: 1,
                    });
                    commands.push(match own {
                        Some(ready) => DrawCommand {
                            pipeline,
                            bind_group: ready.groups[usize::from(odd)][turn],
                            geometry: Geometry::Generated { count: 1 },
                            instance_buffer: ready.buffer,
                            instance_offset: 0,
                            uniforms: InlineUniforms::new(&ready.uniforms[..ready.uniform_size]),
                            scissor: Some((0, 0, w, h)),
                        },
                        None => DrawCommand {
                            pipeline,
                            bind_group: Some(group),
                            geometry,
                            instance_buffer: instances,
                            instance_offset,
                            uniforms: InlineUniforms::EMPTY,
                            scissor: Some((0, 0, w, h)),
                        },
                    });
                    if let Some((pair, target)) = copied {
                        passes.push(RenderPass {
                            target: RenderTarget::Texture(target),
                            load: LoadOp::Clear([0.0; 4]),
                            depth: Some(DepthAttachment {
                                texture: targets.depth,
                                clear: 0.0,
                            }),
                            first_command: commands.len() as u32,
                            command_count: 1,
                        });
                        commands.push(DrawCommand {
                            pipeline: pair.pipeline,
                            bind_group: Some(pair.copies[turn]),
                            geometry,
                            instance_buffer: instances,
                            instance_offset,
                            uniforms: InlineUniforms::EMPTY,
                            scissor: Some((0, 0, w, h)),
                        });
                    }
                }
                self.stats.post_passes += 1;
            }
            // The view the motion vectors and the resolve reach back to.
            if slot.post.as_ref().is_some_and(|c| c.motion.is_some()) {
                slot.taa_prev = Some(slot.taa_view);
                slot.taa_prev_lag = slot.taa_lag;
                slot.taa_prev_wind = Some(slot.frame.wind.uniforms());
            }
            if slot
                .post
                .as_ref()
                .is_some_and(|c| c.history.is_some() || c.meter.is_some())
            {
                slot.taa_fills = slot.taa_fills.wrapping_add(1);
            }
            if slot.post.as_ref().is_some_and(|c| c.meter.is_some()) {
                slot.meter_prev = true;
            }
        }
        kept_depth
    }

    /// The counters since the last call, which resets them.
    pub(crate) fn take_stats(&mut self) -> SceneStats {
        core::mem::take(&mut self.stats)
    }
}

/// `program` in `lang`, calling `hooks` where it has them.
fn program_code(
    program: SceneProgram,
    hooks: Option<&Arc<SurfaceHooks>>,
    lang: viso_gpu::ShaderLang,
) -> viso_gpu::ShaderCode {
    hooks
        .and_then(|h| hooked_scene_program_code(program, h, lang))
        .unwrap_or_else(|| scene_program_code(program, lang))
}

/// The pipeline of mesh program `program`: opaque, or `blended`
/// (premultiplied over, depth-tested but never written); culling faces by
/// `cull`.
fn mesh_pipeline<B: GpuBackend>(
    backend: &mut B,
    twins: &mut Twins,
    program: SceneProgram,
    blended: bool,
    cull: CullMode,
    hdr: bool,
    hooks: Option<&Arc<SurfaceHooks>>,
) -> PipelineId {
    let (depth, blend) = if blended {
        (DepthState::REVERSED_TEST_ONLY, BlendMode::PremultipliedOver)
    } else {
        (DepthState::REVERSED, BlendMode::Replace)
    };
    twins.pipeline(
        backend,
        &PipelineDesc {
            label: if blended { "scene-blended" } else { "scene" },
            builtin: BuiltinShader::Scene,
            variant: program as u32
                | u32::from(blended) << 8
                | (cull as u32) << 9
                | u32::from(hdr) << 12,
            code: program_code(program, hooks, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: if hdr { HDR_FORMAT } else { COLOR_FORMAT },
            depth: Some(depth),
            cull,
            blend,
            instance_schema: program.vertex_schema(),
        },
        hooks,
    )
}

/// A post chain for targets of `size`, blooming or not, resolving over
/// fills or not, metering or not, through a depth of field or not, its
/// groups over the frame's block `frame`.
#[allow(clippy::too_many_arguments)]
fn make_post<B: GpuBackend>(
    backend: &mut B,
    shared: &Shared,
    frame: BufferId,
    size: [u32; 2],
    blooms: usize,
    hdr: bool,
    taa: bool,
    meter: bool,
    focus: bool,
    outline: bool,
    highlight: bool,
    motion_blur: bool,
    lut: Option<TextureId>,
    shaft_atlas: Option<[TextureId; 2]>,
    froxels: bool,
    glass: bool,
    reads_depth: bool,
    (light, display): (&[u8], &[u8]),
) -> PostTargets {
    let shafts = shaft_atlas.is_some();
    let froxels = shafts && froxels;
    let (extra, mut steps) = post::steps(blooms, taa, meter, focus, outline, motion_blur, shafts);
    if froxels {
        post::with_froxels(&mut steps);
    }
    post::with_passes(&mut steps, light, display);
    let texture = |backend: &mut B, level: u32, format, label| {
        let [width, height] = post::level_size(size, level);
        backend.create_texture(&TextureDesc {
            width,
            height,
            format,
            render_target: true,
            label,
        })
    };
    let format = if hdr { HDR_FORMAT } else { COLOR_FORMAT };
    let textures: Vec<TextureId> = (0..=extra)
        .map(|t| {
            let label = if t == 0 {
                "scene-picture"
            } else {
                "scene-bloom"
            };
            texture(backend, post::level(t, blooms), format, label)
        })
        .collect();
    // The depth of field draws at half the size too.
    let levels = if blooms > 0 {
        blooms as u32
    } else {
        u32::from(focus || shafts)
    };
    let depths = (1..=levels)
        .map(|l| texture(backend, l, TextureFormat::Depth32Float, "scene-bloom-depth"))
        .collect();
    let view_depth = (taa || focus || outline || motion_blur || shafts || reads_depth)
        .then(|| texture(backend, 0, SHADOW_FORMAT, "scene-view-depth"));
    // Half floats where the picture is past white, else packed.
    let motion_format = if hdr { HDR_FORMAT } else { SHADOW_FORMAT };
    let streak = motion_blur.then(|| {
        // Tiles of the narrowest width, so any fits.
        let [width, height] = post::tile_size(size);
        let tile = |backend: &mut B, format, label| {
            backend.create_texture(&TextureDesc {
                width,
                height,
                format,
                render_target: true,
                label,
            })
        };
        [
            texture(backend, 0, format, "scene-streaked"),
            texture(backend, 0, motion_format, "scene-streaks"),
            tile(backend, motion_format, "scene-motion-tiles"),
            tile(backend, motion_format, "scene-motion-near"),
            tile(
                backend,
                TextureFormat::Depth32Float,
                "scene-motion-tile-depth",
            ),
        ]
    });
    let outlined = outline.then(|| texture(backend, 0, format, "scene-outlined"));
    // Through froxels, the march lights their atlas and the sum fills
    // another alike.
    let cells = post::froxel_grid(size);
    let atlas = [cells[0], cells[1] * post::FROXEL_SLICES];
    let froxel_atlas = |backend: &mut B, format, label| {
        backend.create_texture(&TextureDesc {
            width: atlas[0],
            height: atlas[1],
            format,
            render_target: true,
            label,
        })
    };
    let shafted = shafts.then(|| {
        [
            texture(backend, 0, format, "scene-shafted"),
            if froxels {
                froxel_atlas(backend, HDR_FORMAT, "scene-froxel-light")
            } else {
                texture(backend, 1, format, "scene-shaft-march")
            },
        ]
    });
    let froxels = froxels.then(|| {
        (
            froxel_atlas(backend, HDR_FORMAT, "scene-froxels"),
            froxel_atlas(backend, TextureFormat::Depth32Float, "scene-froxel-depth"),
            atlas,
        )
    });
    let highlighted = highlight.then(|| texture(backend, 0, SHADOW_FORMAT, "scene-highlighted"));
    let passed =
        (!light.is_empty()).then(|| [0, 1].map(|_| texture(backend, 0, format, "scene-passed")));
    let shown = (!display.is_empty())
        .then(|| [0, 1].map(|_| texture(backend, 0, COLOR_FORMAT, "scene-shown")));
    let focus = focus.then(|| {
        [
            texture(backend, 0, format, "scene-focused"),
            texture(backend, 1, format, "scene-unfocused"),
            texture(backend, 1, format, "scene-defocused"),
        ]
    });
    let history = taa.then(|| [0, 1].map(|_| texture(backend, 0, format, "scene-history")));
    let motion = view_depth.filter(|_| taa || motion_blur).map(|view_depth| {
        let motion_block = backend.create_buffer(&BufferDesc {
            size: MotionUniforms::SIZE,
            usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
            label: "scene-motion",
        });
        MotionTargets {
            motion: texture(backend, 0, motion_format, "scene-motion"),
            motion_block,
            motion_group: motion_group(
                backend,
                shared,
                [frame, motion_block, shared.spare],
                view_depth,
            ),
        }
    });
    // Texture `t` of the chain on a fill writing history `h`.
    let meter = meter.then(|| {
        let texel = |backend: &mut B, format, label| {
            backend.create_texture(&TextureDesc {
                width: 1,
                height: 1,
                format,
                render_target: true,
                label,
            })
        };
        MeterTargets {
            texels: [0, 1].map(|_| texel(backend, HDR_FORMAT, "scene-meter")),
            depth: texel(backend, TextureFormat::Depth32Float, "scene-meter-depth"),
        }
    });
    let resolve = |t: usize, h: usize| match (t, history, meter) {
        (OUTLINED, _, _) => outlined.expect("a chain with outlines"),
        (SHAFTED, _, _) => shafted.expect("a chain with light shafts")[0],
        (SHAFT_LIGHT, _, _) => shafted.expect("a chain with light shafts")[1],
        (FROXELS, _, _) => froxels.expect("a chain through froxels").0,
        (PASSED, _, _) => passed.expect("a chain with light passes")[0],
        (PASSED_AGAIN, _, _) => passed.expect("a chain with light passes")[1],
        (SHOWN, _, _) => shown.expect("a chain with display passes")[0],
        (SHOWN_AGAIN, _, _) => shown.expect("a chain with display passes")[1],
        (STREAKED, _, _) => streak.expect("a chain through a motion blur")[0],
        (STREAKS, _, _) => streak.expect("a chain through a motion blur")[1],
        (TILED, _, _) => streak.expect("a chain through a motion blur")[2],
        (NEARED, _, _) => streak.expect("a chain through a motion blur")[3],
        (FOCUSED, _, _) => focus.expect("a chain through a depth of field")[0],
        (UNFOCUSED, _, _) => focus.expect("a chain through a depth of field")[1],
        (DEFOCUSED, _, _) => focus.expect("a chain through a depth of field")[2],
        (RESOLVED, Some(history), _) => history[h],
        (PREVIOUS, Some(history), _) => history[1 - h],
        (METERED, _, Some(m)) => m.texels[h],
        (METERED_BEFORE, _, Some(m)) => m.texels[1 - h],
        (t, _, _) => textures[t],
    };
    let group = |backend: &mut B, step: &Step, block: BufferId, h: usize| {
        let second = step.second.map_or(shared.white, |t| resolve(t, h));
        let view_depth = view_depth.unwrap_or(shared.white);
        let (depth, motion) = match (step.kind, motion) {
            (StepKind::Taa | StepKind::MotionStreak, Some(m)) => (view_depth, m.motion),
            // The tiles and the blur read the streaks in slot 6.
            (StepKind::MotionTile | StepKind::MotionBlur, _) => (resolve(STREAKS, h), shared.white),
            (StepKind::DofDown, _) => (view_depth, shared.white),
            // The outlines read the highlight's mask in slot 4.
            (StepKind::Outline, _) => (view_depth, highlighted.unwrap_or(shared.white)),
            (
                StepKind::ShaftMarch
                | StepKind::Shafts
                | StepKind::FroxelLight
                | StepKind::FroxelSum,
                _,
            ) => (view_depth, shared.white),
            // The last pass reads the downsample's blur in slot 4.
            (StepKind::Dof, _) => (view_depth, resolve(UNFOCUSED, h)),
            // The last pass reads the meter's texel in slot 6 and the
            // look's table in slot 4.
            (StepKind::Last, _) => (
                meter.map_or(shared.white, |_| resolve(METERED, h)),
                lut.unwrap_or(shared.white),
            ),
            _ => (shared.white, shared.white),
        };
        let mut bindings = vec![
            Binding::Uniform(frame),
            Binding::Uniform(block),
            Binding::Uniform(shared.spare),
        ];
        // The light shafts' march reads the shadow atlas in slot 0 and the
        // light map in slot 8.
        let [atlas, light_map] = match (step.kind, shaft_atlas) {
            (StepKind::ShaftMarch | StepKind::FroxelLight, Some(read)) => read,
            _ => [shared.white; 2],
        };
        bindings.push(Binding::Texture(atlas));
        bindings.extend([Binding::Texture(shared.white); 3]);
        // The motion target is read texel by texel, through the nearest
        // sampler in slot 0; the depth of field's downsample, through the
        // linear one.
        let first = if matches!(step.kind, StepKind::Dof | StepKind::Last) {
            shared.linear
        } else {
            shared.point
        };
        bindings.extend([
            Binding::Texture(motion),
            Binding::Texture(second),
            Binding::Texture(depth),
            Binding::Texture(resolve(step.source, h)),
            Binding::Texture(light_map),
            Binding::Texture(shared.white),
            Binding::Sampler(first),
            Binding::Sampler(shared.linear),
            Binding::Sampler(shared.point),
        ]);
        backend.create_bind_group(&BindGroupDesc {
            label: "scene-post",
            bindings,
        })
    };
    let mut blocks = Vec::with_capacity(steps.len());
    let mut groups = Vec::with_capacity(steps.len());
    let mut odd = Vec::new();
    for step in &steps {
        let block = backend.create_buffer(&BufferDesc {
            size: match step.kind {
                StepKind::Taa => TaaUniforms::SIZE,
                StepKind::DofDown | StepKind::DofGather | StepKind::Dof => DofUniforms::SIZE,
                StepKind::Outline => OutlineUniforms::SIZE,
                StepKind::ShaftMarch
                | StepKind::Shafts
                | StepKind::FroxelLight
                | StepKind::FroxelSum => ShaftUniforms::SIZE,
                StepKind::MotionStreak
                | StepKind::MotionTile
                | StepKind::MotionNear
                | StepKind::MotionBlur => MotionBlurUniforms::SIZE,
                _ => PostUniforms::SIZE,
            },
            usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
            label: "scene-post",
        });
        groups.push(group(backend, step, block, 0));
        if history.is_some() || meter.is_some() {
            odd.push(group(backend, step, block, 1));
        }
        blocks.push(block);
    }
    // The picture under the glass, read in slot 7 by its copy, whose block
    // is the last pass's, which it reads nothing of.
    let block = steps
        .iter()
        .position(|s| s.kind == StepKind::Last)
        .map_or(shared.spare, |k| blocks[k]);
    // A group reading `read` in slots 7, 5, 6 and 4.
    let behind_group = |backend: &mut B, read: [TextureId; 4], label| {
        let mut bindings = vec![
            Binding::Uniform(frame),
            Binding::Uniform(block),
            Binding::Uniform(shared.spare),
        ];
        bindings.extend([Binding::Texture(shared.white); 4]);
        bindings.extend([
            Binding::Texture(read[3]),
            Binding::Texture(read[1]),
            Binding::Texture(read[2]),
            Binding::Texture(read[0]),
            Binding::Texture(shared.white),
            Binding::Texture(shared.white),
            Binding::Sampler(shared.linear),
            Binding::Sampler(shared.linear),
            Binding::Sampler(shared.point),
        ]);
        backend.create_bind_group(&BindGroupDesc { label, bindings })
    };
    let reading = |t| [t, shared.white, shared.white, shared.white];
    // The picture under the glass, read in slot 7 by its copy, whose block
    // is the last pass's, which it reads nothing of.
    let behind = glass.then(|| {
        let under = texture(backend, 0, format, "scene-behind");
        let group = behind_group(backend, reading(under), "scene-behind");
        (under, group)
    });
    let behind_blur = behind.map(|(under, _)| {
        let sized = |backend: &mut B, [width, height]: [u32; 2], format, label| {
            backend.create_texture(&TextureDesc {
                width,
                height,
                format,
                render_target: true,
                label,
            })
        };
        let atlas_size = blur_atlas_size(size);
        let half_size = post::level_size(size, 1);
        let half = sized(backend, half_size, format, "scene-behind-half");
        let depths = [half_size, atlas_size].map(|at| {
            sized(
                backend,
                at,
                TextureFormat::Depth32Float,
                "scene-behind-blur-depth",
            )
        });
        let groups = [under, half].map(|t| behind_group(backend, reading(t), "scene-behind-blur"));
        BehindBlur {
            half,
            atlas: sized(backend, atlas_size, format, "scene-behind-blur"),
            depths,
            groups,
        }
    });
    PostTargets {
        size,
        blooms,
        hdr,
        textures,
        depths,
        steps,
        blocks,
        groups,
        view_depth,
        focus,
        outlined,
        shafted,
        shaft_atlas,
        froxels,
        passes: (light.to_vec(), display.to_vec()),
        passed,
        shown,
        highlighted,
        highlight_stale: true,
        streak,
        tile: 8,
        lut,
        motion,
        history,
        odd,
        meter,
        motion_skins: Vec::new(),
        motion_sways: Vec::new(),
        motion_stale: true,
        behind,
        behind_blur,
    }
}

/// The box in target coordinates (`y` down) the box about `centre` of
/// `half` extents covers through `view`: none where a corner is behind the
/// camera.
fn screen_box(view: &super::Mat4, centre: [f32; 3], half: [f32; 3]) -> Option<[f32; 4]> {
    let m = &view.v;
    let mut rect = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    for k in 0..8 {
        let p: [f32; 3] =
            core::array::from_fn(|i| centre[i] + if k >> i & 1 == 1 { half[i] } else { -half[i] });
        let q: [f32; 4] =
            core::array::from_fn(|i| m[i] * p[0] + m[4 + i] * p[1] + m[8 + i] * p[2] + m[12 + i]);
        if q[3] <= 1e-6 {
            return None;
        }
        let uv = [q[0] / q[3] * 0.5 + 0.5, 0.5 - q[1] / q[3] * 0.5];
        rect = [
            rect[0].min(uv[0]),
            rect[1].min(uv[1]),
            rect[2].max(uv[0]),
            rect[3].max(uv[1]),
        ];
    }
    Some(rect)
}

/// The motion pass's group over `blocks` (the frame's, the motion block
/// and a palette, or the spare block for a draw that is not skinned),
/// reading the view's depth `view_depth`.
fn motion_group<B: GpuBackend>(
    backend: &mut B,
    shared: &Shared,
    blocks: [BufferId; 3],
    view_depth: TextureId,
) -> BindGroupId {
    let mut bindings: Vec<Binding> = blocks.map(Binding::Uniform).into();
    bindings.extend([Binding::Texture(shared.white); 6]);
    bindings.extend([
        Binding::Texture(view_depth),
        Binding::Texture(shared.white),
        Binding::Texture(shared.white),
        Binding::Texture(shared.white),
        Binding::Sampler(shared.linear),
        Binding::Sampler(shared.linear),
        Binding::Sampler(shared.point),
    ]);
    backend.create_bind_group(&BindGroupDesc {
        label: "scene-motion",
        bindings,
    })
}

/// The group copying `source` over a target as the glass copies the
/// picture under it, through the chain's `frame` and `block`.
fn copy_group<B: GpuBackend>(
    backend: &mut B,
    shared: &Shared,
    frame: BufferId,
    block: BufferId,
    source: TextureId,
) -> BindGroupId {
    let mut bindings = vec![
        Binding::Uniform(frame),
        Binding::Uniform(block),
        Binding::Uniform(shared.spare),
    ];
    bindings.extend([Binding::Texture(shared.white); 7]);
    bindings.extend([
        Binding::Texture(source),
        Binding::Texture(shared.white),
        Binding::Texture(shared.white),
        Binding::Sampler(shared.linear),
        Binding::Sampler(shared.linear),
        Binding::Sampler(shared.point),
    ]);
    backend.create_bind_group(&BindGroupDesc {
        label: "scene-pass-copy",
        bindings,
    })
}

/// Destroy a slot's post chain.
fn release_post<B: GpuBackend>(backend: &mut B, chain: PostTargets) {
    let motion_groups = chain.motion.map(|t| t.motion_group);
    let behind_group = chain.behind.map(|(_, g)| g);
    for group in chain
        .groups
        .into_iter()
        .chain(chain.odd)
        .chain(behind_group)
        .chain(chain.behind_blur.into_iter().flat_map(|b| b.groups))
        .chain(chain.motion_skins.into_iter().flatten())
        .chain(motion_groups)
        .chain(chain.motion_sways.iter().map(|m| m.group))
    {
        backend.destroy_bind_group(group);
    }
    for buffer in chain
        .blocks
        .into_iter()
        .chain(chain.motion.map(|t| t.motion_block))
        .chain(chain.motion_sways.iter().map(|m| m.block))
    {
        backend.destroy_buffer(buffer);
    }
    let motion = chain.motion.map(|t| t.motion);
    let meter = chain
        .meter
        .into_iter()
        .flat_map(|m| [m.texels[0], m.texels[1], m.depth]);
    for texture in chain
        .textures
        .into_iter()
        .chain(chain.depths)
        .chain(motion)
        .chain(chain.history.into_iter().flatten())
        .chain(meter)
        .chain(chain.view_depth)
        .chain(chain.focus.into_iter().flatten())
        .chain(chain.outlined)
        .chain(chain.shafted.into_iter().flatten())
        .chain(chain.froxels.into_iter().flat_map(|(t, d, _)| [t, d]))
        .chain(chain.highlighted)
        .chain(chain.passed.into_iter().flatten())
        .chain(chain.shown.into_iter().flatten())
        .chain(chain.streak.into_iter().flatten())
        .chain(chain.behind.map(|(t, _)| t))
        .chain(
            chain
                .behind_blur
                .into_iter()
                .flat_map(|b| [b.half, b.atlas].into_iter().chain(b.depths)),
        )
    {
        backend.destroy_texture(texture);
    }
}

/// Where a post step's pipeline is kept: by its kind, and whether it
/// writes past white (the last pass never does, writing the target).
fn post_index(kind: StepKind, hdr: bool) -> (usize, usize) {
    let k = match kind {
        StepKind::Down => 0,
        StepKind::Up => 1,
        StepKind::Last => 2,
        StepKind::Taa => 3,
        StepKind::Meter => 4,
        StepKind::Dof => 5,
        StepKind::DofDown => 6,
        StepKind::DofGather => 7,
        StepKind::Outline => 8,
        StepKind::MotionTile => 9,
        StepKind::MotionNear => 10,
        StepKind::MotionBlur => 11,
        StepKind::MotionStreak => 12,
        StepKind::Shafts => 13,
        StepKind::ShaftMarch => 14,
        StepKind::FroxelLight => 15,
        StepKind::FroxelSum => 16,
        // A pass draws with its own program's pipeline.
        StepKind::Pass(_) => 0,
    };
    (k, usize::from(hdr && kind != StepKind::Last))
}

/// The pipeline of a post step of `kind`: the temporal resolve, the bloom's
/// downsample, its upsample or the last pass, over the whole target, depth
/// neither tested nor written; into a level past white or the target's
/// format.
fn post_pipeline<B: GpuBackend>(backend: &mut B, kind: StepKind, hdr: bool) -> PipelineId {
    let program = match kind {
        StepKind::Down => SceneProgram::BloomDown,
        StepKind::Up => SceneProgram::BloomUp,
        StepKind::Last => SceneProgram::Post,
        StepKind::Taa => SceneProgram::Taa,
        StepKind::Meter => SceneProgram::Meter,
        StepKind::Dof => SceneProgram::Dof,
        StepKind::DofDown => SceneProgram::DofDown,
        StepKind::DofGather => SceneProgram::DofGather,
        StepKind::Outline => SceneProgram::Outline,
        StepKind::MotionStreak => SceneProgram::MotionStreak,
        StepKind::MotionTile => SceneProgram::MotionTile,
        StepKind::MotionNear => SceneProgram::MotionNear,
        StepKind::MotionBlur => SceneProgram::MotionBlur,
        StepKind::ShaftMarch => SceneProgram::ShaftMarch,
        StepKind::Shafts => SceneProgram::Shafts,
        StepKind::FroxelLight => SceneProgram::ShaftMarch,
        StepKind::FroxelSum => SceneProgram::FroxelSum,
        StepKind::Pass(_) => unreachable!("a pass draws with its own program"),
    };
    // The froxels hold half floats.
    let froxels = matches!(kind, StepKind::FroxelLight | StepKind::FroxelSum);
    // The streaks and tiles hold motion: half floats past white, else
    // packed.
    let tiles = matches!(
        kind,
        StepKind::MotionStreak | StepKind::MotionTile | StepKind::MotionNear
    );
    scene_pipeline(
        backend,
        &PipelineDesc {
            label: match kind {
                StepKind::Down => "scene-bloom-down",
                StepKind::Up => "scene-bloom-up",
                StepKind::Last => "scene-post",
                StepKind::Taa => "scene-taa",
                StepKind::Meter => "scene-meter",
                StepKind::Dof => "scene-dof",
                StepKind::DofDown => "scene-dof-down",
                StepKind::DofGather => "scene-dof-gather",
                StepKind::Outline => "scene-outline",
                StepKind::MotionStreak => "scene-motion-streak",
                StepKind::MotionTile => "scene-motion-tile",
                StepKind::MotionNear => "scene-motion-near",
                StepKind::MotionBlur => "scene-motion-blur",
                StepKind::ShaftMarch => "scene-shaft-march",
                StepKind::Shafts => "scene-shafts",
                StepKind::FroxelLight => "scene-froxel-light",
                StepKind::FroxelSum => "scene-froxel-sum",
                StepKind::Pass(_) => unreachable!("a pass draws with its own program"),
            },
            builtin: BuiltinShader::Scene,
            variant: program as u32 | u32::from(hdr) << 12,
            code: scene_program_code(program, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: match (hdr || froxels, tiles) {
                (true, _) => HDR_FORMAT,
                (false, true) => SHADOW_FORMAT,
                (false, false) => COLOR_FORMAT,
            },
            depth: Some(DepthState {
                format: TextureFormat::Depth32Float,
                compare: CompareFunction::Always,
                write: false,
            }),
            cull: CullMode::None,
            blend: BlendMode::Replace,
            instance_schema: program.vertex_schema(),
        },
    )
}

/// Destroy a slot's ambient occlusion targets and their groups.
fn release_occlusion<B: GpuBackend>(backend: &mut B, targets: OcclusionTargets) {
    for group in targets.groups {
        backend.destroy_bind_group(group);
    }
    for level in targets
        .levels
        .into_iter()
        .chain(targets.nearest.into_iter().flatten())
    {
        backend.destroy_bind_group(level.group);
        backend.destroy_texture(level.texture);
        backend.destroy_texture(level.depth);
    }
    for texture in [
        targets.view_depth,
        targets.depth,
        targets.occlusion,
        targets.across,
        targets.light,
    ]
    .into_iter()
    .chain(targets.reflect)
    .chain(targets.water)
    {
        backend.destroy_texture(texture);
    }
}

/// The occlusion program's pipeline, or the occlusion blur's when `blur`:
/// over the whole occlusion target, depth neither tested nor written.
fn ao_pipeline<B: GpuBackend>(backend: &mut B, program: SceneProgram) -> PipelineId {
    scene_pipeline(
        backend,
        &PipelineDesc {
            label: match program {
                SceneProgram::AoBlur => "scene-occlusion-blur",
                SceneProgram::AoDepthDown => "scene-view-depth-level",
                SceneProgram::SsrDepthDown => "scene-nearest-depth-level",
                SceneProgram::Gi => "scene-bounced-light",
                SceneProgram::Ssr => "scene-reflections",
                _ => "scene-occlusion",
            },
            builtin: BuiltinShader::Scene,
            variant: program as u32,
            code: scene_program_code(program, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: if program == SceneProgram::Ssr {
                reflect_format(backend)
            } else {
                SHADOW_FORMAT
            },
            depth: Some(DepthState {
                format: TextureFormat::Depth32Float,
                compare: CompareFunction::Always,
                write: false,
            }),
            cull: CullMode::None,
            blend: BlendMode::Replace,
            instance_schema: program.vertex_schema(),
        },
    )
}

/// A water program's pipeline into `color_format`: its march writing the
/// nearest of the water's depth; what it lets through multiplied in where
/// it lies in front of the opaque depth; its light added there, writing
/// its depth for the blended draws over it; or both of those at once.
fn water_pipeline<B: GpuBackend>(
    backend: &mut B,
    twins: &mut Twins,
    program: SceneProgram,
    color_format: TextureFormat,
    hdr: bool,
) -> PipelineId {
    let (label, depth, blend) = match program {
        SceneProgram::WaterTrace => (
            "scene-water-reflections",
            DepthState::REVERSED,
            BlendMode::Replace,
        ),
        SceneProgram::WaterFilter => (
            "scene-water-filter",
            DepthState::REVERSED_TEST_ONLY,
            BlendMode::Multiply,
        ),
        SceneProgram::WaterLit => (
            "scene-water-lit",
            DepthState {
                write: true,
                ..DepthState::REVERSED_TEST_ONLY
            },
            BlendMode::Filtered,
        ),
        _ => (
            "scene-water",
            DepthState {
                write: true,
                ..DepthState::REVERSED_TEST_ONLY
            },
            BlendMode::PremultipliedOver,
        ),
    };
    twins.pipeline(
        backend,
        &PipelineDesc {
            label,
            builtin: BuiltinShader::Scene,
            variant: program as u32 | u32::from(hdr) << 12,
            code: scene_program_code(program, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format,
            depth: Some(depth),
            cull: CullMode::None,
            blend,
            instance_schema: program.vertex_schema(),
        },
        None,
    )
}

/// The grass's pipeline: opaque, both sides of its blades, into the
/// target's format or a picture past white.
fn grass_pipeline<B: GpuBackend>(backend: &mut B, twins: &mut Twins, hdr: bool) -> PipelineId {
    let program = SceneProgram::Grass;
    twins.pipeline(
        backend,
        &PipelineDesc {
            label: "scene-grass",
            builtin: BuiltinShader::Scene,
            variant: program as u32 | u32::from(hdr) << 12,
            code: scene_program_code(program, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: if hdr { HDR_FORMAT } else { COLOR_FORMAT },
            depth: Some(DepthState::REVERSED),
            cull: CullMode::None,
            blend: BlendMode::Replace,
            instance_schema: program.vertex_schema(),
        },
        None,
    )
}

/// The grass depth program's pipeline: into the shadow atlas and the
/// view's depth, both sides of its blades.
fn grass_depth_pipeline<B: GpuBackend>(backend: &mut B) -> PipelineId {
    let program = SceneProgram::GrassDepth;
    scene_pipeline(
        backend,
        &PipelineDesc {
            label: "scene-grass-depth",
            builtin: BuiltinShader::Scene,
            variant: program as u32,
            code: scene_program_code(program, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: SHADOW_FORMAT,
            depth: Some(DepthState::REVERSED),
            cull: CullMode::None,
            blend: BlendMode::Replace,
            instance_schema: program.vertex_schema(),
        },
    )
}

/// The water depth program's pipeline: into the view's depth, both sides
/// of its surface.
fn water_depth_pipeline<B: GpuBackend>(backend: &mut B) -> PipelineId {
    let program = SceneProgram::WaterDepth;
    scene_pipeline(
        backend,
        &PipelineDesc {
            label: "scene-water-depth",
            builtin: BuiltinShader::Scene,
            variant: program as u32,
            code: scene_program_code(program, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: SHADOW_FORMAT,
            depth: Some(DepthState::REVERSED),
            cull: CullMode::None,
            blend: BlendMode::Replace,
            instance_schema: program.vertex_schema(),
        },
    )
}

/// The particles' pipeline: blended over what lies behind, the depth
/// tested and not written, both faces, into the target's format or a
/// picture past white.
fn particle_pipeline<B: GpuBackend>(backend: &mut B, twins: &mut Twins, hdr: bool) -> PipelineId {
    let program = SceneProgram::Particles;
    twins.pipeline(
        backend,
        &PipelineDesc {
            label: "scene-particles",
            builtin: BuiltinShader::Scene,
            variant: program as u32 | u32::from(hdr) << 12,
            code: scene_program_code(program, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: if hdr { HDR_FORMAT } else { COLOR_FORMAT },
            depth: Some(DepthState::REVERSED_TEST_ONLY),
            cull: CullMode::None,
            blend: BlendMode::PremultipliedOver,
            instance_schema: program.vertex_schema(),
        },
        None,
    )
}

/// The lines' pipeline: blended over what lies behind, both faces, the
/// depth tested and not written, or neither for those drawn `over`
/// everything; into the target's format or a picture past white.
fn line_pipeline<B: GpuBackend>(
    backend: &mut B,
    twins: &mut Twins,
    hdr: bool,
    over: bool,
) -> PipelineId {
    let program = SceneProgram::Lines;
    twins.pipeline(
        backend,
        &PipelineDesc {
            label: "scene-lines",
            builtin: BuiltinShader::Scene,
            variant: program as u32 | u32::from(hdr) << 12 | u32::from(over) << 13,
            code: scene_program_code(program, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: if hdr { HDR_FORMAT } else { COLOR_FORMAT },
            depth: Some(if over {
                DepthState {
                    format: TextureFormat::Depth32Float,
                    compare: CompareFunction::Always,
                    write: false,
                }
            } else {
                DepthState::REVERSED_TEST_ONLY
            }),
            cull: CullMode::None,
            blend: BlendMode::PremultipliedOver,
            instance_schema: program.vertex_schema(),
        },
        None,
    )
}

/// The splats' pipeline: blended over what lies behind, both faces, the
/// depth tested and not written; into the target's format or a picture
/// past white.
fn splat_pipeline<B: GpuBackend>(backend: &mut B, twins: &mut Twins, hdr: bool) -> PipelineId {
    let program = SceneProgram::Splats;
    twins.pipeline(
        backend,
        &PipelineDesc {
            label: "scene-splats",
            builtin: BuiltinShader::Scene,
            variant: program as u32 | u32::from(hdr) << 12,
            code: scene_program_code(program, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: if hdr { HDR_FORMAT } else { COLOR_FORMAT },
            depth: Some(DepthState::REVERSED_TEST_ONLY),
            cull: CullMode::None,
            blend: BlendMode::PremultipliedOver,
            instance_schema: program.vertex_schema(),
        },
        None,
    )
}

/// The splat depth program's pipeline: splats cast into the shadow
/// atlas, both faces, the depth tested and written.
fn splat_depth_pipeline<B: GpuBackend>(backend: &mut B) -> PipelineId {
    let program = SceneProgram::SplatDepth;
    scene_pipeline(
        backend,
        &PipelineDesc {
            label: "scene-splat-shadow",
            builtin: BuiltinShader::Scene,
            variant: program as u32,
            code: scene_program_code(program, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: SHADOW_FORMAT,
            depth: Some(DepthState::REVERSED),
            cull: CullMode::None,
            blend: BlendMode::Replace,
            instance_schema: program.vertex_schema(),
        },
    )
}

/// The decals' pipeline: their boxes' back faces, so a box the eye is in
/// is drawn too, blended over what lies behind, the depth neither tested
/// nor written (what they cover lies in front of their back faces), into
/// the target's format or a picture past white.
fn decal_pipeline<B: GpuBackend>(backend: &mut B, twins: &mut Twins, hdr: bool) -> PipelineId {
    let program = SceneProgram::Decal;
    twins.pipeline(
        backend,
        &PipelineDesc {
            label: "scene-decal",
            builtin: BuiltinShader::Scene,
            variant: program as u32 | u32::from(hdr) << 12,
            code: scene_program_code(program, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: if hdr { HDR_FORMAT } else { COLOR_FORMAT },
            depth: Some(DepthState {
                format: TextureFormat::Depth32Float,
                compare: CompareFunction::Always,
                write: false,
            }),
            cull: CullMode::Front,
            blend: BlendMode::PremultipliedOver,
            instance_schema: program.vertex_schema(),
        },
        None,
    )
}

/// The pipeline of the picture under the glass copied into the glass's
/// target, or with `blur` of its blurred levels into their atlas: over the
/// whole of it, the depth neither tested nor written.
fn behind_pipeline<B: GpuBackend>(backend: &mut B, hdr: bool, blur: bool) -> PipelineId {
    let program = if blur {
        SceneProgram::BehindBlur
    } else {
        SceneProgram::Behind
    };
    scene_pipeline(
        backend,
        &PipelineDesc {
            label: if blur {
                "scene-behind-blur"
            } else {
                "scene-behind"
            },
            builtin: BuiltinShader::Scene,
            variant: program as u32 | u32::from(hdr) << 12,
            code: scene_program_code(program, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: if hdr { HDR_FORMAT } else { COLOR_FORMAT },
            depth: Some(DepthState {
                format: TextureFormat::Depth32Float,
                compare: CompareFunction::Always,
                write: false,
            }),
            cull: CullMode::None,
            blend: BlendMode::Replace,
            instance_schema: program.vertex_schema(),
        },
    )
}

/// The format the screen's reflections are kept in: half floats, which
/// hold a picture past white, where the device renders them.
fn reflect_format<B: GpuBackend>(backend: &B) -> TextureFormat {
    if backend.caps().renders_half_float {
        HDR_FORMAT
    } else {
        SHADOW_FORMAT
    }
}

/// The sky program's pipeline: drawn where the depth is still clear, never
/// writing it.
fn sky_pipeline<B: GpuBackend>(backend: &mut B, twins: &mut Twins, hdr: bool) -> PipelineId {
    twins.pipeline(
        backend,
        &PipelineDesc {
            label: "scene-sky",
            builtin: BuiltinShader::Scene,
            variant: SceneProgram::Sky as u32 | u32::from(hdr) << 12,
            code: scene_program_code(SceneProgram::Sky, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: if hdr { HDR_FORMAT } else { COLOR_FORMAT },
            depth: Some(DepthState {
                format: TextureFormat::Depth32Float,
                compare: CompareFunction::GreaterEqual,
                write: false,
            }),
            cull: CullMode::None,
            blend: BlendMode::Replace,
            instance_schema: SceneProgram::Sky.vertex_schema(),
        },
        None,
    )
}

/// The depth program's pipeline at `index` of
/// [`SceneLane::depth_pipelines`]: shadow casters into an atlas, drawing
/// both faces so open meshes cast too.
fn depth_pipeline<B: GpuBackend>(
    backend: &mut B,
    index: usize,
    hooks: Option<&Arc<SurfaceHooks>>,
) -> PipelineId {
    let program = match index {
        0 => SceneProgram::Depth,
        1 => SceneProgram::SkinnedDepth,
        2 => SceneProgram::ExtraDepth,
        3 => SceneProgram::ExtraSkinnedDepth,
        WHOLE_DEPTH => SceneProgram::WholeDepth,
        _ => SceneProgram::WholeExtraDepth,
    };
    scene_pipeline(
        backend,
        &PipelineDesc {
            label: "scene-shadow",
            builtin: BuiltinShader::Scene,
            variant: program as u32,
            code: program_code(program, hooks, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: SHADOW_FORMAT,
            depth: Some(DepthState::REVERSED),
            cull: CullMode::None,
            blend: BlendMode::Replace,
            instance_schema: program.vertex_schema(),
        },
    )
}

/// The motion program's pipeline by [`depth_index`]: the moving draws
/// over the view, depth neither tested nor written (the program keeps the
/// view's own surface), into a motion target of half floats or packed.
fn motion_pipeline<B: GpuBackend>(backend: &mut B, index: usize, half: bool) -> PipelineId {
    let mut program = if index % 2 == 1 {
        SceneProgram::SkinnedMotion
    } else {
        SceneProgram::Motion
    };
    if index >= 2 {
        program = program.with_extra();
    }
    scene_pipeline(
        backend,
        &PipelineDesc {
            label: "scene-motion",
            builtin: BuiltinShader::Scene,
            variant: program as u32 | u32::from(half) << 12,
            code: scene_program_code(program, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: if half { HDR_FORMAT } else { SHADOW_FORMAT },
            depth: Some(DepthState {
                format: TextureFormat::Depth32Float,
                compare: CompareFunction::Always,
                write: false,
            }),
            cull: CullMode::None,
            blend: BlendMode::Replace,
            instance_schema: program.vertex_schema(),
        },
    )
}

/// How many glass pipelines there are past white or not: one for each
/// culling of each of the four glass programs.
const GLASS_PIPELINES: usize = 12;

/// The glass pipeline drawing `mesh` where its material's mesh pipeline
/// would be `pipeline`: its culling, in the program for its vertices.
fn glass_pipeline(mesh: &GpuMesh, pipeline: usize) -> usize {
    pipeline % 3 + 3 * (usize::from(mesh.skinned) + 2 * usize::from(mesh.extra))
}

/// The eyes of `slot`'s frame drawn at once into a target of `size`, and
/// the camera that sees what both do: where the frame has a second eye
/// and perspective cameras, the device draws two views a pass, the target
/// is the size the frame is drawn at, nothing of the frame reads the view
/// once drawn (a post chain, the occlusion, the bounced light, the screen's
/// reflections, water) and its fill was not found to need it.
fn stereo_eyes(caps: &viso_gpu::Caps, slot: &Slot, size: [u32; 2]) -> Option<[Camera; 3]> {
    let f = &slot.frame;
    let right = f.stereo?;
    let l = &f.lighting;
    let reads = f.post.on()
        || !f.passes.is_empty()
        || f.lut.is_some()
        || f.water.is_some()
        || f.traced.is_some()
        || l.occlusion.strength > 0.0
        || l.gi.strength > 0.0
        || l.screen_reflections.on();
    if !caps.multiview || reads || slot.used != size || slot.mono == Some(slot.revision) {
        return None;
    }
    let aspect = size[0] as f32 / size[1] as f32;
    let joint = f.camera.joint(&right, aspect)?;
    Some([f.camera, right, joint])
}

/// The pipelines of `kernels`, built together, where every one has code in
/// the backend's language and builds; else none, the built ones let go.
fn make_kernels<B: GpuBackend, const N: usize>(
    backend: &mut B,
    kernels: [Kernel; N],
) -> Option<[PipelineId; N]> {
    let lang = backend.shader_lang();
    let descs = kernels
        .iter()
        .map(|k| {
            Some(ComputePipelineDesc {
                label: k.entry(),
                code: k.code(lang)?,
                entry: k.entry(),
                threads: k.threads(),
                writes: k.writes(),
            })
        })
        .collect::<Option<Vec<_>>>()?;
    let made = backend.create_compute_pipelines(&descs);
    let built = made.iter().all(Option::is_some);
    let made: Vec<PipelineId> = made.into_iter().flatten().collect();
    if built {
        return made.try_into().ok();
    }
    for id in made {
        backend.destroy_compute_pipeline(id);
    }
    None
}

/// The pipeline `desc` describes, over its program's vertex layout.
fn scene_pipeline<B: GpuBackend>(backend: &mut B, desc: &PipelineDesc) -> PipelineId {
    let program = SceneProgram::of_variant(desc.variant).unwrap_or(SceneProgram::Mesh);
    let layout = match (program.skinned(), program.extra()) {
        (false, false) => &VertexLayout::LAYOUT,
        (true, false) => &SkinnedLayout::LAYOUT,
        (false, true) => &ExtraLayout::LAYOUT,
        (true, true) => &SkinnedExtraLayout::LAYOUT,
    };
    backend
        .create_pipeline(desc, layout)
        .expect("the scene vertex layouts match their programs' schemas")
}

/// A mesh's buffers on the device: `vertex_bytes`, and `count` indices
/// `index_bytes` of `format`.
fn upload<B: GpuBackend>(
    backend: &mut B,
    vertex_bytes: &[u8],
    index_bytes: &[u8],
    format: IndexFormat,
    count: usize,
) -> GpuMesh {
    let buffer = |backend: &mut B, bytes: &[u8], usage, label| {
        let b = backend.create_buffer(&BufferDesc {
            size: bytes.len().max(4),
            usage: usage | BufferUsage::CPU_WRITE,
            label,
        });
        backend.write_buffer(b, 0, bytes);
        b
    };
    GpuMesh {
        vertices: buffer(backend, vertex_bytes, BufferUsage::VERTEX, "scene-mesh"),
        faceted: false,
        indices: buffer(
            backend,
            index_bytes,
            BufferUsage::INDEX,
            "scene-mesh-indices",
        ),
        format,
        count: count as u32,
        bounds: Bounds::UNIT,
        skinned: false,
        extra: false,
        joints: [0; MAX_JOINTS / 64],
        clusters: None,
        vertex_count: 0,
        lods: NO_LODS,
        shares: false,
        paints: None,
    }
}

/// The joints `vertices` follow with some weight, a bit each; an index past
/// the palette reads its last joint.
fn used_joints(vertices: &[SkinnedVertex]) -> [u64; MAX_JOINTS / 64] {
    let mut used = [0u64; MAX_JOINTS / 64];
    for v in vertices {
        let [a, b] = v.weights;
        let weights = [a & 0xffff, a >> 16, b & 0xffff, b >> 16];
        for (j, w) in v.joint_indices().into_iter().zip(weights) {
            if w > 0 {
                let j = j.min(MAX_JOINTS - 1);
                used[j / 64] |= 1 << (j % 64);
            }
        }
    }
    used
}

#[cfg(test)]
mod tests {
    use viso_gpu::CpuRaster;
    use viso_math::{LinearStraight, Quat, Vec3};

    use super::*;
    use crate::scene3d::{Shape, instance};

    /// What each scene program's pipeline takes to build on Metal, its
    /// source never seen before (so no cache of the system's holds it),
    /// then again as built before.
    #[test]
    #[ignore]
    #[cfg(target_vendor = "apple")]
    fn how_long_each_scene_program_takes_to_build_on_metal() {
        use viso_gpu::ShaderCode;
        let Some(mut gpu) = viso_gpu::MetalBackend::try_new() else {
            return;
        };
        let salt = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let mut rows = Vec::new();
        for program in SceneProgram::ALL {
            let ShaderCode::Msl(source) = scene_program_code(program, gpu.shader_lang()) else {
                continue;
            };
            let salted: &'static str =
                Box::leak(format!("// {salt} {}\n{source}", program as u32).into_boxed_str());
            let mut times = [std::time::Duration::ZERO; 2];
            for (k, code) in [salted, source].into_iter().enumerate() {
                let desc = PipelineDesc {
                    label: "timed",
                    builtin: BuiltinShader::Scene,
                    variant: program as u32,
                    code: ShaderCode::Msl(code),
                    vertex_entry: "vertex_main",
                    fragment_entry: "fragment_main",
                    color_format: HDR_FORMAT,
                    depth: Some(DepthState {
                        format: TextureFormat::Depth32Float,
                        compare: CompareFunction::GreaterEqual,
                        write: true,
                    }),
                    cull: CullMode::Back,
                    blend: BlendMode::Replace,
                    instance_schema: program.vertex_schema(),
                };
                let t = std::time::Instant::now();
                let _ = scene_pipeline(&mut gpu, &desc);
                times[k] = t.elapsed();
            }
            rows.push((program, source.len(), times));
        }
        rows.sort_by_key(|r| core::cmp::Reverse(r.2[0]));
        let cold: std::time::Duration = rows.iter().map(|r| r.2[0]).sum();
        let warm: std::time::Duration = rows.iter().map(|r| r.2[1]).sum();
        for (program, bytes, [c, w]) in &rows {
            eprintln!("{program:?}: {bytes} bytes, {c:?} new, {w:?} again");
        }
        eprintln!("{} programs: {cold:?} new, {warm:?} again", rows.len());
    }

    /// A program's pipelines for other targets share its library on Metal:
    /// its source compiles once.
    #[test]
    #[cfg(target_vendor = "apple")]
    fn pipelines_of_one_program_compile_its_source_once_on_metal() {
        let Some(mut gpu) = viso_gpu::MetalBackend::try_new() else {
            return;
        };
        let program = SceneProgram::LightmapDilate;
        let desc = |gpu: &viso_gpu::MetalBackend, color_format| PipelineDesc {
            label: "shared",
            builtin: BuiltinShader::Scene,
            variant: program as u32,
            code: scene_program_code(program, gpu.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format,
            depth: Some(DepthState {
                format: TextureFormat::Depth32Float,
                compare: CompareFunction::Always,
                write: false,
            }),
            cull: CullMode::None,
            blend: BlendMode::Replace,
            instance_schema: program.vertex_schema(),
        };
        let before = gpu.library_compiles();
        let a = desc(&gpu, TextureFormat::Rgba8Unorm);
        let first = scene_pipeline(&mut gpu, &a);
        let b = desc(&gpu, HDR_FORMAT);
        let second = scene_pipeline(&mut gpu, &b);
        assert_ne!(first, second);
        assert_eq!(gpu.library_compiles() - before, 1);
    }

    /// What a lit scene's first frame takes on Metal, its pipelines built
    /// then, and how many libraries it compiles.
    #[test]
    #[ignore]
    #[cfg(target_vendor = "apple")]
    fn how_long_a_first_frame_takes_on_metal() {
        use crate::{Primitive, Rect, Renderer, SceneDraw};
        let Some(mut gpu) = viso_gpu::MetalBackend::try_new() else {
            return;
        };
        let (w, h) = (640u32, 360u32);
        let before = gpu.library_compiles();
        crate::scene3d::link_for(&gpu);
        let made = std::time::Instant::now();
        let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8UnormSrgb);
        let made = made.elapsed();
        r.set_surface_size([w as f32, h as f32], 1.0);
        let target = gpu.create_texture(&TextureDesc {
            width: w,
            height: h,
            format: TextureFormat::Bgra8UnormSrgb,
            render_target: true,
            label: "timed",
        });
        let mut frame = SceneFrame::new();
        let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
        let glassy = LinearStraight::new(0.4, 0.6, 1.0, 0.5);
        for k in 0..20 {
            let at = Vec3::new(k as f32 - 10.0, 0.5, 0.0);
            let tint = if k % 3 == 0 { glassy } else { white };
            frame.push(Shape::Sphere, instance(at, Quat::IDENTITY, Vec3::ONE, tint));
        }
        frame.push(
            Shape::Cube,
            instance(
                Vec3::new(0.0, -0.5, 0.0),
                Quat::IDENTITY,
                Vec3::new(20.0, 0.5, 20.0),
                white,
            ),
        );
        r.swap_scene(SceneSlot(0), &mut frame);
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: w as f32,
            h: h as f32,
        };
        let draw = |gpu: &mut viso_gpu::MetalBackend, r: &mut Renderer| {
            let t = std::time::Instant::now();
            r.upload(
                gpu,
                &[Primitive::Scene(SceneDraw {
                    rect,
                    slot: SceneSlot(0),
                    revision: 1,
                    mask: None,
                })],
            );
            r.render_to_texture(gpu, target, [0.0; 4], [w as f32, h as f32]);
            let _ = gpu.read_texture(target);
            t.elapsed()
        };
        let first = draw(&mut gpu, &mut r);
        let second = draw(&mut gpu, &mut r);
        eprintln!(
            "renderer {made:?}, first frame {first:?} ({} libraries compiled in all), the next {second:?}",
            gpu.library_compiles() - before
        );
    }

    #[test]
    fn a_dithered_instance_crossfading_between_levels_splits_its_band() {
        use viso_gpu::scene::dither_band;
        let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
        let mut i = instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, white);
        // Whole, half to the coarser level: the two halves of every pixel.
        let (finer, coarser) = crossfade(&i, [0.0, 0.0, 10.0], 8);
        assert_eq!(finer.map(|f| f.motion[3]), Some(dither_band(0, 8)));
        assert_eq!(coarser.map(|c| c.motion[3]), Some(dither_band(8, 16)));
        // In a band of its own, each keeps its part of that band.
        i.motion[3] = dither_band(4, 12);
        let (finer, coarser) = crossfade(&i, [0.0, 0.0, 10.0], 8);
        assert_eq!(finer.map(|f| f.motion[3]), Some(dither_band(4, 8)));
        assert_eq!(coarser.map(|c| c.motion[3]), Some(dither_band(8, 12)));
        let (finer, coarser) = crossfade(&i, [0.0, 0.0, 10.0], 2);
        assert_eq!(finer.map(|f| f.motion[3]), Some(dither_band(4, 12)));
        assert!(coarser.is_none());
    }

    #[test]
    fn what_a_frame_pushes_dithered_carries_the_band() {
        let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
        let i = instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, white);
        let mut faded = i;
        faded.motion[3] = 30.0;
        let (_, far) = Dither::crossfade(0.25);
        let mut frame = SceneFrame::new();
        frame.push(Shape::Cube, i);
        frame.push_dithered(far, |frame| {
            frame.push(Shape::Sphere, i);
            frame.push_all(Shape::Cone, MaterialId::LIT, &[i, faded]);
            frame.push_skinned(
                Shape::Cube.into(),
                MaterialId::LIT,
                i,
                &[],
                ([0.0; 3], [1.0; 3]),
            );
        });
        frame.push_dithered(Dither::crossfade(1.0).0, |frame| {
            frame.push(Shape::Capsule, i)
        });
        frame.push(Shape::Cylinder, i);
        let fades: Vec<(MeshId, Vec<f32>)> = frame
            .batches()
            .map(|(_, m, all)| (m, all.iter().map(|i| i.motion[3]).collect()))
            .collect();
        let band = far.band();
        assert!(band < 0.0);
        assert_eq!(
            fades,
            [
                (Shape::Cube.into(), vec![0.0]),
                (Shape::Sphere.into(), vec![band]),
                (Shape::Cone.into(), vec![band, 30.0]),
                (Shape::Cylinder.into(), vec![0.0]),
            ]
        );
        assert_eq!(frame.skinned[0].instance.motion[3], band);
    }

    #[test]
    fn a_frame_read_where_it_lies_goes_back_only_once_the_device_is_done() {
        let mut gpu = CpuRaster::new();
        let read = gpu.create_buffer(&BufferDesc {
            size: 16,
            usage: BufferUsage::STORAGE,
            label: "read",
        });
        let mut lane = SceneLane::default();
        let slot = SceneSlot(0);
        let mut shown = SceneFrame::new();
        let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
        shown.push(
            Shape::Cube,
            instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, white),
        );
        lane.swap(slot, &mut shown);
        lane.slots[0].as_mut().unwrap().through.push(read);
        // Read where it lies: an empty frame comes back in its place.
        let mut next = SceneFrame::new();
        lane.swap(slot, &mut next);
        assert_eq!(next.instance_count(), 0);
        let state = lane.slots[0].as_mut().unwrap();
        assert_eq!(state.retired.len(), 1);
        assert!(!state.retired[0].done);
        // The device is done with it: the next swap hands it back.
        state.retired[0].check(&gpu);
        assert!(state.retired[0].done);
        let mut after = SceneFrame::new();
        lane.swap(slot, &mut after);
        assert_eq!(after.instance_count(), 1, "the frame read in place");
        let state = lane.slots[0].as_ref().unwrap();
        assert_eq!(
            state.retired.len(),
            1,
            "the one swapped out, not read in place"
        );
        assert!(state.retired[0].done);
        // With nothing read in place since, frames go back as they came.
        let mut last = SceneFrame::new();
        lane.swap(slot, &mut last);
        assert!(lane.slots[0].as_ref().unwrap().retired.len() <= RETIRED);
    }

    /// A frame under a sky whose sun stands `degrees` up from the east.
    fn sky_frame(degrees: f32) -> SceneFrame {
        let e = degrees.to_radians();
        let mut frame = SceneFrame::new();
        frame.sky = Some(Sky {
            sun: Vec3::new(e.cos(), e.sin(), 0.0),
            ..Sky::default()
        });
        frame
    }

    #[test]
    fn a_turning_sun_lights_by_a_near_sky_while_its_own_is_made_aside() {
        let mut lane = SceneLane::default();
        let noon = lane.environment(&sky_frame(40.0));
        // Turned under a degree: the same light.
        assert!(Arc::ptr_eq(&noon, &lane.environment(&sky_frame(40.5))));
        // Turned a few degrees: the near sky's light, its own made aside.
        let turned = sky_frame(44.0);
        assert!(Arc::ptr_eq(&noon, &lane.environment(&turned)));
        #[cfg(not(target_arch = "wasm32"))]
        let made = {
            let (_, making) = lane.sky_making.take().expect("made aside");
            let made = Arc::new(making.join().expect("made"));
            let sky = turned.sky.expect("a sky");
            lane.keep_sky(sky_key(&sky), Some(sky), Arc::clone(&made));
            assert!(Arc::ptr_eq(&made, &lane.environment(&turned)));
            made
        };
        // A sky far from any lit by before lights by the nearest kept
        // while its own is made aside too; with no thread, at once.
        let dusk = sky_frame(5.0);
        let standing = lane.environment(&dusk);
        #[cfg(not(target_arch = "wasm32"))]
        {
            assert!(Arc::ptr_eq(&noon, &standing), "the nearest, 40 degrees up");
            assert!(!Arc::ptr_eq(&made, &standing));
            let (_, making) = lane.sky_making.take().expect("made aside");
            let own = Arc::new(making.join().expect("made"));
            let sky = dusk.sky.expect("a sky");
            lane.keep_sky(sky_key(&sky), Some(sky), Arc::clone(&own));
            assert!(Arc::ptr_eq(&own, &lane.environment(&dusk)));
        }
        #[cfg(target_arch = "wasm32")]
        assert!(!Arc::ptr_eq(&noon, &standing));
        // A lane that has lit by no sky makes its first at once.
        let mut fresh = SceneLane::default();
        let first = fresh.environment(&dusk);
        #[cfg(not(target_arch = "wasm32"))]
        assert!(fresh.sky_making.is_none());
        assert!(Arc::ptr_eq(&first, &fresh.environment(&dusk)));
    }

    #[test]
    fn a_settled_lane_lights_a_turned_sky_by_its_own_at_once() {
        let mut lane = SceneLane::default();
        lane.set_settled(true);
        let noon = lane.environment(&sky_frame(40.0));
        let dusk = sky_frame(5.0);
        let own = lane.environment(&dusk);
        #[cfg(not(target_arch = "wasm32"))]
        assert!(lane.sky_making.is_none(), "nothing made aside");
        assert!(!Arc::ptr_eq(&noon, &own));
        assert!(Arc::ptr_eq(&own, &lane.environment(&dusk)));
    }
}
