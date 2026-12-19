//! The renderer facade: lower primitives → batches → GPU draw commands.
//!
//! [`Renderer`] is generic over the [`GpuBackend`] so the same code drives the
//! Metal and headless-raster backends (the concrete backend is chosen at
//! compile time by the facade, so there is no per-frame `dyn` dispatch). It
//! owns the cold-path GPU resources (the Quad and Image pipelines, persistent
//! instance buffers) and turns each frame's `&[Primitive]` into one [`DrawList`].
//!
//! [`Primitive::Quad`] and [`Primitive::Image`] are lowered.
//! Adjacent quads sharing one clip merge into a single instanced draw; each
//! image is a draw carrying its texture's bind group. Quad and Image draws are
//! ordered by the flat primitive stream so their z-order interleaves correctly.
//! Persistent instance buffers are reused across frames and only grow when a
//! frame needs more capacity, so a steady-state frame performs zero GPU buffer
//! allocations (exit criterion).

use viso_gpu::backend::{
    Dispatch, DrawCommand, DrawList, Geometry, IndexFormat, InlineUniforms, RenderPass,
    RenderTarget,
};
use viso_gpu::{
    BindGroupDesc, Binding, BufferUsage, ColorDomain, ColorSpace, GpuBackend, LoadOp, PipelineDesc,
    PipelineId, ProgramCode, ProgramCompiler, ProgramDesc, SamplerDesc, SurfaceId, TextureDesc,
    TextureFormat, TextureId,
};
use viso_gpu::{BindGroupId, ProgramOf, SamplerId};

use viso_math::Affine2;
use viso_shader::program::BrushLayout;
use viso_shader::{PipelineEntry, PipelineFamily, standard_manifest};

use crate::batch::{BatchFamily, BatchItem, BatchKey, BatchTarget, Covers, Draw, Run, joins, plan};
use crate::blend::Blend;
use crate::clip::{ClipShape, plan_clip};
use crate::color_effect::{ColorOp, fuse};
use crate::effect_plan::{LayerPlan, LayerRequest, plan_layer};
use crate::gradient_lut::{GradientLutAtlas, LUT_WIDTH, LutAlloc};
use crate::graph::{PassLoad, PassWork, RenderGraph};
use crate::layer_filter::LayerFilter;
use crate::mask::{MaskCache, MaskKey, MaskKind, MaskRequest, MaskSlot};
use crate::mask_pages::MaskPages;
use crate::opacity::ChildOverlap;
use crate::pool::{FamilyPool, InstancePool, Lowered, LoweredArray, Owner, ResidentMeshes};
use crate::primitive::{
    AdvancedBlendInstance, AnalyticCapsuleInstance, AnalyticEllipseInstance, AnalyticLineInstance,
    AnalyticRRectInstance, BlurInstance, ColorTransformInstance, GlyphInstance, GradientInstance,
    INK_MODE, ImageInstance, Ink, LayerFilterInstance, LineVertex, MaterialInstance, MaterialLane,
    MeshPlace, MeshVertex, NativeMaterialRegion, PaintVertex, PathCmd, Primitive, ProgramSlot,
    ProgramTextures, ProjectedInstance, QuadInstance, Rect, RoundMask, ShadowInstance, rgba_array,
};
use crate::program::{BrushProgram, ProgramError, ProgramTable};
use crate::raster_mask::{path_bounds, rasterize_path_coverage};
use crate::scene::ingest::Instance;
use crate::scene::store::{ClipFillRule, PathRamp, StoreRef};
use crate::scene::{EmitContext, PaintEntry, Scene};
use crate::transform::{NO_CHAIN, NO_ROUND, Space, TransformUpdate, Transforms};
use crate::transient::{TargetDesc, TargetId, TargetUsage, TransientTargets};
use std::borrow::Cow;
use viso_math::InterpolationSpace;

mod output;
mod patch;
mod scene3d;
mod splice;
mod texture_table;
pub use splice::Splice;
mod present;
#[cfg(test)]
mod testing;

use crate::damage::{Key, Region};
use present::Atlas;
pub use present::{DamageStats, TopImage};

/// Bytes of one quad instance.
const QUAD_STRIDE: usize = core::mem::size_of::<QuadInstance>();
/// Bytes of one analytic rounded-rectangle instance.
const ANALYTIC_RRECT_STRIDE: usize = core::mem::size_of::<AnalyticRRectInstance>();
/// Bytes of one analytic ellipse instance.
const ANALYTIC_ELLIPSE_STRIDE: usize = core::mem::size_of::<AnalyticEllipseInstance>();
/// Bytes of one analytic capsule instance.
const ANALYTIC_CAPSULE_STRIDE: usize = core::mem::size_of::<AnalyticCapsuleInstance>();
/// Bytes of one analytic line instance.
const ANALYTIC_LINE_STRIDE: usize = core::mem::size_of::<AnalyticLineInstance>();
/// Bytes of one image instance.
const IMAGE_STRIDE: usize = core::mem::size_of::<ImageInstance>();
/// Bytes of one glyph instance.
const GLYPH_STRIDE: usize = core::mem::size_of::<GlyphInstance>();
/// Bytes of one gradient instance.
const GRADIENT_STRIDE: usize = core::mem::size_of::<GradientInstance>();
/// Bytes of one analytic soft-shadow instance.
const SHADOW_STRIDE: usize = core::mem::size_of::<ShadowInstance>();
/// Bytes of one blur instance.
const BLUR_STRIDE: usize = core::mem::size_of::<BlurInstance>();
/// Bytes of one fused color-transform instance.
const COLOR_TRANSFORM_STRIDE: usize = core::mem::size_of::<ColorTransformInstance>();
/// Bytes of one isolated advanced-blend composite instance.
const ADVANCED_BLEND_STRIDE: usize = core::mem::size_of::<AdvancedBlendInstance>();
const PROJECTED_STRIDE: usize = core::mem::size_of::<ProjectedInstance>();
/// Bytes of one layer-filter pass instance.
const LAYER_FILTER_STRIDE: usize = core::mem::size_of::<LayerFilterInstance>();
/// Bytes of one frosted material composite instance.
const MATERIAL_STRIDE: usize = core::mem::size_of::<MaterialInstance>();
/// Rows in the renderer-owned 1D gradient LUT atlas: each row is one baked ramp
/// (a 3+-stop or non-linear-space gradient), `LUT_WIDTH × ROWS` RGBA8. 64 rows
/// is 64 KB — ample for a frame's distinct multi-stop gradients while trivial
/// beside image/glyph atlases.
const GRADIENT_LUT_ROWS: u32 = 64;
/// Edges of the renderer-owned R8 clip/mask pages: square coverage
/// textures ROIs pack into via the mask cache's max-rects allocator. The first
/// page is 128² (16 KiB), each added one twice the last, up to 2048² (4 MiB)
/// — so a few icons cost a few KiB, and a frame's distinct path clips, each a
/// tight ROI, still land on few textures.
const MASK_PAGE_MIN: u32 = 128;
const MASK_PAGE_MAX: u32 = 2048;

/// A stable revision hash of a path's command stream, for the mask cache key.
/// The coverage of a filled path is a pure function of its commands, so
/// hashing the raw `f32` bits of every point gives a key that changes exactly
/// when the geometry does: an unchanged path re-resolves to the same slot with
/// no re-raster, an edited path bumps the key and rebuilds.
fn hash_path_cmds(cmds: &[PathCmd]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let pt = |p: crate::primitive::Point,
              hasher: &mut std::collections::hash_map::DefaultHasher| {
        p.x.to_bits().hash(hasher);
        p.y.to_bits().hash(hasher);
    };
    for cmd in cmds {
        match *cmd {
            PathCmd::MoveTo(p) => {
                0u8.hash(&mut h);
                pt(p, &mut h);
            }
            PathCmd::LineTo(p) => {
                1u8.hash(&mut h);
                pt(p, &mut h);
            }
            PathCmd::QuadTo(c, p) => {
                2u8.hash(&mut h);
                pt(c, &mut h);
                pt(p, &mut h);
            }
            PathCmd::CubicTo(c0, c1, p) => {
                3u8.hash(&mut h);
                pt(c0, &mut h);
                pt(c1, &mut h);
                pt(p, &mut h);
            }
            PathCmd::Close => 4u8.hash(&mut h),
        }
    }
    h.finish()
}

/// The key of a path mask whose coverage `revision` names, rasterized at
/// `scale`.
fn path_mask_key(revision: u64, scale: f32) -> MaskKey {
    MaskKey {
        kind: MaskKind::Path,
        source_revision: revision,
        transform_bucket: 0,
        device_scale_q: (scale * 64.0).round() as u32,
        fill_rule: ClipFillRule::NonZero,
    }
}

/// What the coverage of `cmds` stroked by `stroke` at tessellation quality
/// `bucket` depends on: the commands, the stroke's geometry (not its color)
/// and the bucket, apart from any fill's [`hash_path_cmds`].
fn stroke_revision(cmds: &[PathCmd], stroke: &crate::primitive::Stroke, bucket: u16) -> u64 {
    use std::hash::{Hash, Hasher};
    let geometry = crate::primitive::Path {
        cmds: Vec::new(),
        fill: None,
        stroke: Some(*stroke),
        shadow: None,
        paint: crate::primitive::PathPaint::default(),
    };
    let mut h = std::collections::hash_map::DefaultHasher::new();
    "stroke".hash(&mut h);
    hash_path_cmds(cmds).hash(&mut h);
    geometry.geometry_fingerprint().hash(&mut h);
    bucket.hash(&mut h);
    h.finish()
}

/// Quad `quad` of batch `e` as lowered: placed, faded by `fold`, less
/// `origin`, as [`Instance::of`] lowers the same quad drawn on its own.
#[inline]
pub(super) fn batch_instance(
    e: &crate::scene::store::QuadBatchEntry,
    quad: &crate::primitive::Quad,
    fold: f32,
    origin: [f32; 2],
) -> QuadInstance {
    let p = e.place;
    let [x, y] = p.apply([quad.rect.x, quad.rect.y]);
    let mut inst = crate::primitive::Quad {
        rect: Rect {
            x,
            y,
            w: quad.rect.w * p.scale[0],
            h: quad.rect.h * p.scale[1],
        },
        // Rounded by the lesser scale, as `QuadBatch::placed_quad` places it.
        radius: quad.radius * p.scale[0].abs().min(p.scale[1].abs()),
        ..*quad
    }
    .to_instance();
    if fold < 1.0 {
        inst.color[3] *= fold;
        inst.border_color[3] *= fold;
    }
    inst.rect_pos[0] -= origin[0];
    inst.rect_pos[1] -= origin[1];
    inst
}

/// Push batch `e`'s quads onto `scratch`, lowered.
fn push_batch(
    scratch: &mut LoweredArray<QuadInstance>,
    e: &crate::scene::store::QuadBatchEntry,
    fold: f32,
    origin: [f32; 2],
) {
    scratch.extend(e.quads.iter().map(|q| batch_instance(e, q, fold, origin)));
}

/// The coverage of `shadow` cast by the outline `cmds`, over `roi` at
/// `scale` into `size` pixels: a drop shadow's silhouette grown by the
/// spread and blurred (drawn displaced by the offset), or an inner shadow's
/// part of the shape outside its blurred, displaced and shrunk hole.
fn shadow_coverage(
    cmds: &[PathCmd],
    shadow: &crate::primitive::PathShadow,
    roi: Rect,
    scale: f32,
    [w, h]: [u32; 2],
) -> Vec<u8> {
    use crate::path::{FillRule, OffsetJoin, offset};
    let sigma = shadow.sigma.max(0.0) * scale;
    let tolerance = 0.25 / scale.max(1.0);
    let grown = |by: f32| -> Cow<'_, [PathCmd]> {
        if by == 0.0 {
            Cow::Borrowed(cmds)
        } else {
            Cow::Owned(offset(
                cmds,
                FillRule::NonZero,
                by,
                OffsetJoin::Round,
                tolerance,
            ))
        }
    };
    if !shadow.inner {
        let mut cov =
            rasterize_path_coverage(grown(shadow.spread).iter().copied(), roi, scale, w, h);
        crate::raster_mask::blur_coverage(&mut cov, w as usize, h as usize, sigma);
        return cov;
    }
    // The hole over the roi padded by the blur's reach, so what blurs in
    // from past the shape's edge is there to blur.
    let pad = (3.0 * sigma).ceil() as u32;
    let (sw, sh) = (w + 2 * pad, h + 2 * pad);
    let source = Rect {
        x: roi.x - pad as f32 / scale,
        y: roi.y - pad as f32 / scale,
        w: sw as f32 / scale,
        h: sh as f32 / scale,
    };
    let [dx, dy] = shadow.offset;
    let moved = |p: crate::primitive::Point| crate::primitive::Point::new(p.x + dx, p.y + dy);
    let hole = grown(-shadow.spread)
        .iter()
        .map(|c| match *c {
            PathCmd::MoveTo(p) => PathCmd::MoveTo(moved(p)),
            PathCmd::LineTo(p) => PathCmd::LineTo(moved(p)),
            PathCmd::QuadTo(c, p) => PathCmd::QuadTo(moved(c), moved(p)),
            PathCmd::CubicTo(a, b, p) => PathCmd::CubicTo(moved(a), moved(b), moved(p)),
            PathCmd::Close => PathCmd::Close,
        })
        .collect::<Vec<_>>();
    let mut out = rasterize_path_coverage(hole, source, scale, sw, sh);
    crate::raster_mask::blur_coverage(&mut out, sw as usize, sh as usize, sigma);
    let shape = rasterize_path_coverage(cmds.iter().copied(), roi, scale, w, h);
    let mut cov = vec![0u8; shape.len()];
    for y in 0..h as usize {
        for x in 0..w as usize {
            let inside = u32::from(shape[y * w as usize + x]);
            let hole = u32::from(out[(y + pad as usize) * sw as usize + x + pad as usize]);
            cov[y * w as usize + x] = ((inside * (255 - hole) + 127) / 255) as u8;
        }
    }
    cov
}

/// What a [`Segment`] draws, and where its geometry lives.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum SegmentKind {
    /// A run of adjacent quads sharing this segment's clip, in the quad buffer.
    /// `start`/`count` count instances in that buffer.
    Quad,
    /// A run of adjacent analytic rounded rectangles sharing this segment's
    /// clip, in the analytic-rrect buffer. `start`/`count` count instances.
    AnalyticRRect,
    /// A run of adjacent analytic ellipses sharing this segment's clip, in the
    /// analytic-ellipse buffer. `start`/`count` count instances.
    AnalyticEllipse,
    /// A run of adjacent analytic capsules sharing this segment's clip, in the
    /// analytic-capsule buffer. `start`/`count` count instances.
    AnalyticCapsule,
    /// A run of adjacent analytic lines sharing this segment's clip, in the
    /// analytic-line buffer. `start`/`count` count instances.
    AnalyticLine,
    /// A single image, in the image buffer, sampling `bind_group`'s texture.
    /// `start`/`count` count instances in that buffer.
    Image { bind_group: BindGroupId },
    /// An erasing layer's composite, in the image buffer, sampling
    /// `bind_group`'s texture: its coverage cuts its parent target, or keeps
    /// only what it covers.
    Erase { bind_group: BindGroupId, by: Erase },
    /// One run of glyphs, in the glyph buffer, sampling `bind_group`'s A8 pool.
    /// `start`/`count` count instances in that buffer.
    GlyphRun { bind_group: BindGroupId },
    /// One run of MTSDF glyphs, in the *same* glyph buffer, sampling
    /// `bind_group`'s field pool. `start`/`count` count instances in that buffer.
    /// Shares the glyph instance ABI exactly; only the pipeline differs.
    MtsdfRun { bind_group: BindGroupId },
    /// One run of glyphs drawn from their curves, in the same glyph buffer,
    /// sampling `bind_group`'s curve atlas.
    CurveRun { bind_group: BindGroupId },
    /// A single gradient fill, in the gradient buffer, sampling `bind_group`'s
    /// baked 1D LUT atlas. `start`/`count` count instances in that buffer.
    Gradient { bind_group: BindGroupId },
    /// A run of adjacent analytic soft shadows sharing this segment's clip, in
    /// the analytic-shadow buffer. `start`/`count` count instances; binds no
    /// texture.
    AnalyticShadow,
    /// A run of adjacent triangle meshes (Path/Mesh) sharing this segment's
    /// clip, in the shared mesh vertex/index buffers. `start`/`count` count
    /// **indices** in the mesh index buffer (vertices are addressed by the
    /// absolute indices baked into the index data).
    Mesh,
    /// One line mesh, in the line vertex buffer and the shared mesh index
    /// buffer, its unorm16 positions mapped by `place` before the pass's
    /// own. `start`/`count` count indices.
    Lines { place: MeshPlace },
    /// A run of adjacent gradient-painted paths sharing this segment's clip,
    /// in the paint vertex and index buffers, sampling `bind_group`'s
    /// gradient atlas. `start`/`count` count indices.
    PaintMesh { bind_group: BindGroupId },
    /// One fused color op applied to `bind_group`'s source texture, in the
    /// color-transform buffer: an affine color matrix plus an optional gamma.
    /// `start`/`count` count instances in that buffer.
    ColorTransform { bind_group: BindGroupId },
    /// One isolated advanced-blend composite, in the advanced-blend buffer.
    /// `bind_group` binds **two** textures — the isolated layer at slot 0 and the
    /// bounded destination snapshot at slot 1 — and the fragment returns the
    /// finished composite, so this is the one kind whose pipeline writes with
    /// [`BlendMode::Replace`](viso_gpu::BlendMode::Replace).
    /// An ink layer's composite (`ink`) draws over the target instead,
    /// through a pipeline of its own.
    AdvancedBlend { bind_group: BindGroupId, ink: bool },
    /// One offscreen layer seen in perspective, in the projected buffer,
    /// sampling `bind_group`'s layer through its homography.
    Projected { bind_group: BindGroupId },
    /// One frosted material surface, in the material buffer, sampling
    /// `bind_group`'s blurred backdrop. `start`/`count` count instances in that
    /// buffer.
    Material { bind_group: BindGroupId },
    /// A run of adjacent boxes of the user program in `slot`, in that
    /// program's buffer, binding `bind_group`'s images and samplers when the
    /// program samples any. `start` is a **byte** offset there, aligned to the
    /// backend's program instance alignment; `count` counts instances.
    Program {
        slot: ProgramSlot,
        bind_group: Option<BindGroupId>,
    },
}

impl SegmentKind {
    /// The batch-planner family this kind draws through: the pipeline and the
    /// family buffer its geometry indexes.
    pub(crate) fn family(self) -> BatchFamily {
        match self {
            SegmentKind::Quad => BatchFamily::Quad,
            SegmentKind::AnalyticRRect => BatchFamily::AnalyticRRect,
            SegmentKind::AnalyticEllipse => BatchFamily::AnalyticEllipse,
            SegmentKind::AnalyticCapsule => BatchFamily::AnalyticCapsule,
            SegmentKind::AnalyticLine => BatchFamily::AnalyticLine,
            SegmentKind::Image { .. } => BatchFamily::Image,
            SegmentKind::Erase { .. } => BatchFamily::Erase,
            SegmentKind::GlyphRun { .. } => BatchFamily::GlyphRun,
            SegmentKind::MtsdfRun { .. } => BatchFamily::MtsdfRun,
            SegmentKind::CurveRun { .. } => BatchFamily::CurveRun,
            SegmentKind::Gradient { .. } => BatchFamily::Gradient,
            SegmentKind::AnalyticShadow => BatchFamily::AnalyticShadow,
            SegmentKind::Mesh => BatchFamily::Mesh,
            SegmentKind::Lines { .. } => BatchFamily::Lines,
            SegmentKind::PaintMesh { .. } => BatchFamily::PaintMesh,
            SegmentKind::ColorTransform { .. } => BatchFamily::ColorTransform,
            SegmentKind::AdvancedBlend { .. } => BatchFamily::AdvancedBlend,
            SegmentKind::Projected { .. } => BatchFamily::Projected,
            SegmentKind::Material { .. } => BatchFamily::Material,
            SegmentKind::Program { .. } => BatchFamily::Program,
        }
    }

    /// The user program this kind draws, if it is one.
    pub(crate) fn program(self) -> Option<ProgramSlot> {
        match self {
            SegmentKind::Program { slot, .. } => Some(slot),
            _ => None,
        }
    }

    /// The resource bind group folded into this kind's [`BatchKey`], if any:
    /// the sampled texture/atlas for image and glyph draws, `None` for quad and
    /// mesh (which bind no per-draw resource).
    pub(crate) fn resource(self) -> Option<BindGroupId> {
        match self {
            SegmentKind::Image { bind_group }
            | SegmentKind::Erase { bind_group, .. }
            | SegmentKind::GlyphRun { bind_group }
            | SegmentKind::MtsdfRun { bind_group }
            | SegmentKind::CurveRun { bind_group }
            | SegmentKind::Gradient { bind_group }
            | SegmentKind::PaintMesh { bind_group }
            | SegmentKind::ColorTransform { bind_group }
            | SegmentKind::AdvancedBlend { bind_group, .. }
            | SegmentKind::Projected { bind_group }
            | SegmentKind::Material { bind_group } => Some(bind_group),
            SegmentKind::Program { bind_group, .. } => bind_group,
            SegmentKind::Quad
            | SegmentKind::AnalyticRRect
            | SegmentKind::AnalyticEllipse
            | SegmentKind::AnalyticCapsule
            | SegmentKind::AnalyticLine
            | SegmentKind::AnalyticShadow
            | SegmentKind::Mesh
            | SegmentKind::Lines { .. } => None,
        }
    }
}

impl PassTarget {
    /// The backdrop capture this pass renders, if it renders one.
    pub(crate) fn capture(self) -> Option<u32> {
        match self {
            PassTarget::Capture(i) => Some(i as u32),
            _ => None,
        }
    }

    /// The batch-planner target this pass maps to (surface vs. offscreen `i` vs.
    /// backdrop capture `i`).
    pub(crate) fn batch_target(self) -> BatchTarget {
        match self {
            PassTarget::Main => BatchTarget::Main,
            PassTarget::Offscreen(i) => BatchTarget::Offscreen(i),
            PassTarget::Capture(i) => BatchTarget::Backdrop(i),
        }
    }
}

/// How many segments the draw planner folds together. A segment joins only
/// draws of its own chunk, so a splice folds again the chunks it touched and
/// no others.
const PLAN_CHUNK: usize = 256;

/// One run of segments planned on its own: how many segments, and how many
/// draws they made. A stale chunk's segments changed since; its draws are the
/// old ones, to be planned again before they are encoded.
#[derive(Debug, Clone, Copy)]
struct PlanChunk {
    segments: u32,
    draws: u32,
    stale: bool,
}

/// A contiguous run of geometry that encodes as a single draw.
///
/// Segments are built in [`Renderer::upload`] by walking the flat primitive
/// stream and its `Layer`/`LayerEnd` clip stack, preserving submission order so
/// primitives interleave by z-order. Adjacent primitives join one segment when
/// their batch key and clip match — for the texture-sampling families the key
/// includes the bind group, so a run sharing one atlas is one draw.
/// `clip == None` means unclipped.
///
/// The meaning of `start`/`count` depends on `kind`: instances for
/// [`SegmentKind::Quad`]/[`SegmentKind::Image`]/[`SegmentKind::GlyphRun`],
/// indices for [`SegmentKind::Mesh`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Segment {
    /// What this segment draws / which buffer its geometry indexes.
    pub(crate) kind: SegmentKind,
    /// Offset of the first instance or index (see `kind`) into its buffer.
    pub(crate) start: u32,
    /// Number of instances or indices (see `kind`) in the run.
    pub(crate) count: u32,
    /// The effective clip rect, or `None` for unclipped.
    ///
    /// For a segment in an offscreen pass this clip is already expressed in the
    /// offscreen texture's local space (the layer origin has been subtracted),
    /// so it scissors correctly against that pass's viewport.
    pub(crate) clip: Option<Rect>,
    /// Which render pass this segment belongs to.
    pub(crate) target: PassTarget,
    /// The transform root and moving clips this segment's draw follows.
    pub(crate) space: Space,
    /// The region its pixels may touch in its pass's space, or `None` when
    /// one of its primitives has no known extent.
    pub(crate) cover: Option<Rect>,
}

impl Segment {
    /// The batch item this segment presents to the planner: its packed state
    /// key, its structural clip, and whether its family can grow a run. Two
    /// adjacent segments merge exactly when [`joins`] holds for their items —
    /// the single merge predicate every lowering and introspection site shares.
    fn batch_item(&self) -> BatchItem {
        let key = BatchKey::pack(
            self.kind.family(),
            self.target.batch_target(),
            self.kind.resource(),
        );
        BatchItem {
            key: match self.kind.program() {
                Some(slot) => key.with_program(slot.0),
                None => key,
            },
            clip: self.clip,
            space: self.space,
            // A capture's draws stay apart, each found to reach its region
            // or not as it is encoded.
            mergeable: self.kind.family().mergeable() && self.target.capture().is_none(),
        }
    }

    /// The run this segment hands the draw planner.
    fn run(&self) -> Run {
        Run {
            item: self.batch_item(),
            start: self.start,
            count: self.count,
            cover: self.cover,
        }
    }
}

/// Which render pass a [`Segment`] is drawn into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PassTarget {
    /// The final surface pass (drawn last, composited onto the window).
    Main,
    /// An offscreen texture pass, indexed into [`Renderer::offscreen_passes`].
    /// Emitted before the surface pass so its texture is ready to composite.
    Offscreen(usize),
    /// A backdrop capture pass, indexed into [`Renderer::backdrop_captures`]:
    /// the content behind one backdrop group, re-rendered into a tight ROI
    /// target so the blurred result can be composited under the group's layers.
    Capture(usize),
}

/// One offscreen render-to-texture pass, created for a translucent
/// (`opacity < 1`) [`LayerClip`].
///
/// The layer's `Layer..LayerEnd` subtree is rendered into `texture` (sized to
/// the layer's clip rect, cleared transparent), then composited back into the
/// main pass as a textured quad at the layer's world-space rect, tinted by the
/// layer opacity. Segments whose `target` names this pass carry geometry whose
/// positions have had the layer origin subtracted, so the existing shaders draw
/// them correctly against the pass's `viewport` (= the texture extent).
struct OffscreenPass {
    /// The transient target this pass draws into. `None` until the pass is
    /// finalized at `LayerEnd`, when the content ROI is known and a target of
    /// that ROI's size class is declared against the frame-local pool. The
    /// concrete texture is resolved later, in [`TransientTargets::assign`].
    base: Option<TargetId>,
    /// The transient target the composite samples: `base` for an unblurred layer,
    /// the last rung of the blur ladder for a blurred one. `None` until finalize.
    sample: Option<TargetId>,
    /// The pass viewport `[width, height]` in physical pixels — the *size class*
    /// of the ROI, which is the extent of the pooled texture this pass writes and
    /// therefore the extent the shaders map pixels to NDC against. `[0, 0]` until
    /// finalize. Always `>= used`.
    viewport: [f32; 2],
    /// The extent this pass actually draws into, anchored at the target's
    /// top-left: the ceil of the tight content ROI, before size-class rounding.
    /// The composite samples exactly this sub-rect. `[0, 0]` until finalize.
    used: [u32; 2],
    /// The tight content ROI's world-space rect: the composite destination, and
    /// the origin subtracted from this pass's geometry. Equals the layer clip
    /// until finalize narrows it to `content ∩ clip ∩ surface`.
    rect: Rect,
    /// What its content covers, grown by a blur's reach (the clip, for a
    /// layer keeping only what it covers), and the layer's world clip: `rect`
    /// holds what of both the surface shows. Set at finalize; a splice keeps
    /// `covers` current.
    covers: Rect,
    clip: Rect,
    /// The layer opacity in `[0, 1)`, applied as the composite tint alpha.
    opacity: f32,
    /// The fused color op the composite itself applies, if this layer carried a
    /// color-effect chain: the *last* op of the chain, with the layer opacity
    /// folded into its alpha row. `None` for a plain layer, whose composite is an
    /// ordinary tinted image draw. Ops before the last one become extra
    /// [`PassWork::ColorTransform`] rungs, exactly as the blur ladder does.
    color: Option<ColorOp>,
    /// The blend this layer composites with, and the backdrop capture holding the
    /// bounded destination snapshot it reads — `None` for the overwhelmingly
    /// common `SrcOver` layer, whose composite is a plain image draw on the
    /// fixed-function blend state.
    ///
    /// When set, the composite is lowered as one `AdvancedBlend` draw instead:
    /// the fragment samples both this pass's `sample` target and the capture,
    /// evaluates the blend, and writes with [`BlendMode::Replace`]. Because that
    /// draw has no color-matrix slot, a blended layer's whole color chain is
    /// realized as [`PassWork::ColorTransform`] rungs and `color` stays `None`.
    blend: Option<(Blend, usize)>,
    /// The ink the composite draws the layer's coverage in, chosen from the
    /// mean light of the capture `blend` reads: an [`Ink`] layer, isolated
    /// as a blend is. `None` for any other.
    ink: Option<InkSource>,
    /// Whether the composite erases its parent target by its coverage (a
    /// `DstOut` layer) or keeps only what it covers (`DstIn`) rather than
    /// drawing over it: the fixed-function stage expresses either, so it
    /// reads no destination and nests anywhere.
    erase: Option<Erase>,
    /// The rounded rect the composite is masked to, in world space: the clip
    /// of a layer whose [`Primitive::ClipCorners`] rounds it. `None` for a
    /// layer its scissor clips.
    mask: Option<RoundMask>,
    /// What decides its composite beyond its content: its region, opacity,
    /// blur, color chain and mask, as a damage key.
    key: u64,
    /// The transform root it was opened in: its content is drawn where that
    /// root painted it, and its composite goes to the root's place.
    slot: u32,
    /// The program it composites through, if a [`Primitive::LayerProgram`]
    /// names one: its index in the frame's layer programs.
    program: Option<u32>,
    /// The offscreen pass it is drawn into, when it is nested in one.
    parent: Option<u32>,
    /// What decides its pixels beyond its entries: its region, blur, the
    /// opacity folded into its children and the color ops drawn before the
    /// composite, as a damage key.
    content: u64,
    /// The blur passes and color passes that draw its sampled target from
    /// its base, as ranges into the frame's.
    blurs: [u32; 2],
    colors: [u32; 2],
    /// The filter passes (its stages, then its lookups) as a range into the
    /// frame's.
    filters: [u32; 2],
    /// Whether its sampled target is pinned, kept from frame to frame.
    pinned: bool,
    /// The homography the composite draws the layer through, if it is seen
    /// in perspective.
    projection: Option<crate::primitive::Projection>,
}

/// What an offscreen layer's pinned target last held, kept across frames by
/// pass index.
#[derive(Debug, Clone, Copy, Default)]
struct LayerHeld {
    /// The layer's content key at its last encode.
    key: u64,
    /// Whether that key matched the one before: content that holds still.
    still: bool,
    /// How many encodes in a row the key held.
    still_for: u8,
    /// Whether this stretch of stillness already asked for the whole upload
    /// that pins it.
    asked: bool,
    /// The content its pinned target holds, if it is pinned and drawn.
    drawn: Option<u64>,
}

/// How many encodes in a row a layer's content holds before a frame that
/// patches, splices or moves transforms uploads whole to pin it: one still
/// frame between changes is an animation, not content at rest.
const LAYER_STILL_ENCODES: u8 = 3;

/// A layer's composite through a program: the draw, and which of its
/// textures is the layer's content.
#[derive(Debug, Clone)]
struct LayerProgramDraw {
    draw: crate::ShaderDraw,
    input: usize,
}

/// How many surfaces of texels the layers held from frame to frame may pin.
const LAYER_HOLD_SURFACES: u64 = 2;

/// The pin owners of layer targets, apart from the backdrop captures'.
const LAYER_OWNER: u32 = 1 << 31;

/// How much empty area a backdrop group may absorb before a joining layer opens
/// its own capture instead: the union is accepted while its area stays within
/// this factor of the summed area of its members' own ROIs.
///
/// `1.0` would only ever accept a union that wastes nothing (so two panels with
/// a gap between them never share); an unbounded factor would let two panels in
/// opposite screen corners share one near-full-screen capture — exactly the
/// full-screen capture that ROI-scoped backdrops exist to avoid. This is the
/// internal knob between those, tuned against the steady-state bench, not a
/// public parameter.
const BACKDROP_UNION_SLACK: f32 = 2.0;

/// How many children a layer may hold before the planner stops trying to prove
/// them disjoint and reports [`ChildOverlap::Unknown`] instead.
///
/// The proof is pairwise, so it is quadratic in the child count; the cap bounds
/// the cold-path work at `32 * 31 / 2` rect intersections per translucent layer
/// and no more. Above it the answer is "unknown", which costs one offscreen pass
/// — the same pass the scene would have paid before the planner existed, so the
/// cap can only ever lose an optimization, never correctness. Groups this wide are
/// also the ones least likely to be disjoint.
const MAX_FOLD_CHILDREN: usize = 32;

/// What the Effect Planner needs to know about a layer's own subtree, gathered by
/// one look-ahead over the primitive stream at the layer's open.
///
/// Both facts are cheap and neither can be recovered later: by the time the
/// subtree has been walked, its children have already been ingested with the
/// alpha they were going to keep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct SubtreeFacts {
    /// Whether the direct children provably do not overlap — the fact that
    /// decides whether a group opacity can be pushed into them.
    pub(super) overlap: ChildOverlap,
    /// Whether the subtree contains a shadow shaded in closed form, which is why
    /// it never asked for a blurred copy of itself (an analytic shadow).
    pub(super) analytic_shadow: bool,
}

/// Whether every draw under the layer at `layer_index`, rounded by `mask`,
/// can keep to it in its pass: none is a user program, a scene, a material,
/// a color effect, a blend, or a blur, whose shaders or composites do not
/// apply it, and no two reach past the arc of one corner. Two that do would
/// each take the arc's coverage on their own, and the one below would show
/// through the one above along it; through a layer the arc cuts them once.
pub(super) fn keeps_to_a_round_clip(
    primitives: &[Primitive],
    layer_index: usize,
    mask: RoundMask,
) -> bool {
    let radii = mask.radius.normalized(mask.rect.w, mask.rect.h).to_array();
    let mut reached = [false; 4];
    // The clips of the layers open inside it, each within the one around
    // it: a draw reaches only as far as the innermost lets it. Past the
    // deepest kept, the one around it stands in, which reaches no less.
    let mut clips = [mask.rect; NESTED_CLIPS];
    let mut depth = 0usize;
    for prim in &primitives[layer_index + 1..] {
        let (bounds, own) = match prim {
            Primitive::LayerEnd if depth == 0 => return true,
            Primitive::LayerEnd => {
                depth -= 1;
                continue;
            }
            Primitive::Layer(layer) => {
                if layer.blur_sigma > BLUR_MIN_SIGMA || layer.backdrop_sigma > BLUR_MIN_SIGMA {
                    return false;
                }
                let around = clips[depth.min(NESTED_CLIPS - 1)];
                depth += 1;
                if depth < NESTED_CLIPS {
                    clips[depth] = around.intersect(layer.clip);
                }
                continue;
            }
            Primitive::Shader(_)
            | Primitive::Scene(_)
            | Primitive::Frosted(_)
            | Primitive::ColorEffect(_)
            | Primitive::Blend(_)
            | Primitive::Ink(_)
            | Primitive::LayerProgram(_)
            | Primitive::LayerFilter(_) => return false,
            Primitive::Quad(quad) => (quad.rect, [quad.radius; 4]),
            Primitive::AnalyticRRect(rrect) => (
                rrect.rect,
                rrect
                    .radius
                    .normalized(rrect.rect.w, rrect.rect.h)
                    .to_array(),
            ),
            Primitive::Image(image) => (image.bounds(), [0.0; 4]),
            Primitive::Gradient(gradient) => (gradient.rect, [0.0; 4]),
            _ => continue,
        };
        let bounds = bounds.intersect(clips[depth.min(NESTED_CLIPS - 1)]);
        if bounds.w <= 0.0 || bounds.h <= 0.0 {
            continue;
        }
        for (corner, &radius) in radii.iter().enumerate() {
            if past_the_arc(bounds, own[corner], mask.rect, corner, radius) {
                if reached[corner] {
                    return false;
                }
                reached[corner] = true;
            }
        }
    }
    true
}

/// How many clips of layers nested in a rounded one its scan keeps.
const NESTED_CLIPS: usize = 8;

/// Whether a draw over `bounds`, its own corner there rounded by `own`,
/// reaches past the arc of `rect`'s corner `corner` (left top, right top,
/// right bottom, left bottom) of `radius`, into where its coverage falls
/// below one. A draw rounded as much, its corner inside `rect`, keeps
/// within the arc.
fn past_the_arc(bounds: Rect, own: f32, rect: Rect, corner: usize, radius: f32) -> bool {
    if radius <= 0.0 {
        return false;
    }
    let right = corner == 1 || corner == 2;
    let bottom = corner >= 2;
    // The arc's center, and the point of `bounds` nearest the corner.
    let (cx, x) = match right {
        false => (rect.x + radius, bounds.x.max(rect.x)),
        true => (
            rect.x + rect.w - radius,
            (bounds.x + bounds.w).min(rect.x + rect.w),
        ),
    };
    let (cy, y) = match bottom {
        false => (rect.y + radius, bounds.y.max(rect.y)),
        true => (
            rect.y + rect.h - radius,
            (bounds.y + bounds.h).min(rect.y + rect.h),
        ),
    };
    let inside = match right {
        false => bounds.x >= rect.x - 0.5,
        true => bounds.x + bounds.w <= rect.x + rect.w + 0.5,
    } && match bottom {
        false => bounds.y >= rect.y - 0.5,
        true => bounds.y + bounds.h <= rect.y + rect.h + 0.5,
    };
    if inside && own >= radius - 0.5 {
        return false;
    }
    let (dx, dy) = (
        if right { x - cx } else { cx - x },
        if bottom { y - cy } else { cy - y },
    );
    // Half a point inside the arc its coverage starts to fall.
    dx > 0.0 && dy > 0.0 && dx.hypot(dy) > radius - 0.5
}

/// Look ahead over the layer opened at `layer_index` and gather the facts the
/// Effect Planner needs about its content.
///
/// A group opacity folds into its children only when they provably do not overlap
/// *and* every one of them can actually carry the factor — a straight-alpha
/// instance whose alpha the renderer may scale. Anything else reports
/// [`ChildOverlap::Unknown`], which the planner treats as overlap and pays a pass
/// for ("when unsure, keep correctness"):
///
/// - a **nested layer**, whose own subtree would have to be folded through too;
/// - a **gradient**, whose inline stops are stored premultiplied and whose LUT
///   form has no per-instance alpha at all;
/// - a **path** or **mesh**, whose payloads are owned vectors — rewriting their
///   colors would allocate on the walk;
/// - a **glyph run**, whose glyphs are separate instances that may overlap each
///   other inside the run (italic and script faces routinely do), so per-instance
///   folding could double-blend within one "child".
///
/// The scan stops at the layer's matching `LayerEnd`, so a sibling layer later in
/// the stream never contaminates this one's facts.
pub(super) fn scan_layer_subtree(primitives: &[Primitive], layer_index: usize) -> SubtreeFacts {
    let mut rects: [Rect; MAX_FOLD_CHILDREN] = [Rect::ZERO; MAX_FOLD_CHILDREN];
    let mut count = 0usize;
    let mut foldable = true;
    let mut analytic_shadow = false;
    let mut depth = 0u32;
    for prim in &primitives[layer_index + 1..] {
        // One rect per drawable, in the same world space its instance is lowered
        // to, or `None` for a kind that cannot carry a folded alpha.
        let rect = match prim {
            Primitive::LayerEnd => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
                continue;
            }
            Primitive::Layer(_) => {
                depth += 1;
                foldable = false;
                continue;
            }
            // Pure annotations on whichever layer owns them.
            Primitive::ColorEffect(_)
            | Primitive::Blend(_)
            | Primitive::Ink(_)
            | Primitive::ClipCorners(_)
            | Primitive::Isolate
            | Primitive::Snapshot
            | Primitive::Project(_)
            | Primitive::LayerProgram(_)
            | Primitive::LayerFilter(_) => continue,
            _ if depth > 0 => continue,
            Primitive::Quad(quad) => Some(quad.rect),
            Primitive::AnalyticRRect(rrect) => Some(rrect.rect),
            Primitive::AnalyticEllipse(ellipse) => Some(ellipse.rect),
            Primitive::AnalyticCapsule(capsule) => Some(capsule.rect),
            Primitive::AnalyticLine(line) => {
                let reach = line.reach();
                Some(Rect {
                    x: line.p0.x.min(line.p1.x) - reach,
                    y: line.p0.y.min(line.p1.y) - reach,
                    w: (line.p1.x - line.p0.x).abs() + 2.0 * reach,
                    h: (line.p1.y - line.p0.y).abs() + 2.0 * reach,
                })
            }
            Primitive::Image(image) => Some(image.bounds()),
            Primitive::AnalyticShadow(shadow) => {
                analytic_shadow = true;
                let inst = shadow.to_instance();
                let reach = BLUR_RADIUS_SIGMAS * inst.sigma
                    + inst.spread.max(0.0)
                    + inst.offset[0].abs().max(inst.offset[1].abs());
                Some(Rect {
                    x: inst.rect_pos[0] - reach,
                    y: inst.rect_pos[1] - reach,
                    w: inst.rect_size[0] + 2.0 * reach,
                    h: inst.rect_size[1] + 2.0 * reach,
                })
            }
            _ => None,
        };
        let Some(rect) = rect else {
            foldable = false;
            continue;
        };
        if !foldable {
            continue;
        }
        if count == MAX_FOLD_CHILDREN {
            foldable = false;
            continue;
        }
        rects[count] = rect;
        count += 1;
    }
    let overlap = if !foldable {
        ChildOverlap::Unknown
    } else if pairwise_disjoint(&rects[..count]) {
        ChildOverlap::Disjoint
    } else {
        ChildOverlap::Overlapping
    };
    SubtreeFacts {
        overlap,
        analytic_shadow,
    }
}

/// Whether no two of these rects share area. `O(n^2)` over at most
/// [`MAX_FOLD_CHILDREN`] rects, with no allocation.
fn pairwise_disjoint(rects: &[Rect]) -> bool {
    for (i, a) in rects.iter().enumerate() {
        for b in &rects[i + 1..] {
            let hit = a.intersect(*b);
            if hit.w > 0.0 && hit.h > 0.0 {
                return false;
            }
        }
    }
    true
}

/// One backdrop capture pass: the content already submitted *behind* one (or one
/// shared group of) backdrop layers, re-rendered into a tight ROI target, blurred
/// by the standard ladder, and composited under each member layer's own content.
///
/// The capture is a *re-render*, not a read of the attachment the member layers
/// draw into: it depends on the producers of the content behind them, which the
/// render graph sees as ordinary read edges on those producers' targets. No
/// widget ever samples undefined framebuffer state.
///
/// Sharing is the default and the split is the exception: a layer joins the open
/// group when it asks for the same sigma, nothing has been drawn between them
/// that the group's ROI covers, and the union stays within
/// [`BACKDROP_UNION_SLACK`] of the members' own area. `N` frosted panels over one
/// background therefore cost one capture and one blur ladder, not `N` of each.
struct BackdropCapture {
    /// `paint_order.len()` at the moment the group opened: exactly the entries
    /// before this index are "behind" the group and get re-rendered into it.
    under: usize,
    /// The world-space ROI this capture renders: the union of its members' clips,
    /// each inflated by the blur reach, intersected with the surface.
    roi: Rect,
    /// Summed area of the members' own inflated ROIs, the denominator of the
    /// union-slack test (it double-counts overlap, which is what makes two
    /// overlapping panels look "compatible" by area — they are split earlier, by
    /// the blocker test).
    covered: f32,
    /// The blur sigma every member of this group asked for. A different sigma
    /// needs a different ladder, so it opens its own capture.
    sigma: f32,
    /// The transient target this pass draws into; `None` until the post-walk
    /// realizes the capture.
    base: Option<TargetId>,
    /// The transient target the member composites sample: the last rung of this
    /// group's shared blur ladder. `None` until realized.
    sample: Option<TargetId>,
    /// The pass viewport `[width, height]`: the pooled (size-class) extent of
    /// `base`, which the shaders map pixels to NDC against.
    viewport: [f32; 2],
    /// The extent this pass actually draws, at the target's top-left: the ceil of
    /// `roi`, before size-class rounding.
    used: [u32; 2],
    /// The blur passes of its ladder, `[first, end)`.
    blurs: [u32; 2],
}

/// An entry on the layer stack while lowering the flat primitive stream.
#[derive(Debug, Clone, Copy)]
struct LayerEntry {
    /// The effective clip rect in **world space**, already intersected with all
    /// ancestors.
    clip: Rect,
    /// The pass segments opened under this layer are routed to. Inherits the
    /// parent's target for an opaque (`opacity == 1`) layer; names this layer's
    /// own [`OffscreenPass`] for a translucent one.
    target: PassTarget,
    /// The world-space origin subtracted from geometry drawn under this layer,
    /// so an offscreen pass renders with its texture's top-left at `(0, 0)`.
    /// Zero for the main pass. For an offscreen layer this is a provisional
    /// origin (the clip top-left); finalize repatches it to the ROI top-left.
    origin: [f32; 2],
    /// Running union (world space) of the paint bounds of every primitive drawn
    /// directly under this layer, used only for an offscreen layer to size its
    /// tight ROI at `LayerEnd`. [`Rect::ZERO`] is the empty seed; unused for a
    /// main-target (opaque) layer.
    content_union: Rect,
    /// `scene.paint_order.len()` captured at Layer-open, so finalize can repatch
    /// exactly this layer's recorded children (`paint_order[start..]`). Unused
    /// for a main-target layer.
    paint_order_start: usize,
    /// The layer's requested content-blur sigma in physical pixels.
    /// `0.0` means no blur; `> 0.0` inserts a separable Gaussian ladder between
    /// this layer's offscreen render and its composite. Only meaningful for an
    /// offscreen (`Offscreen`) target.
    blur_sigma: f32,
    /// Where this layer's fused color ops live in [`Renderer::color_ops`]:
    /// `color_ops[color_start..color_start + color_len]`, the output of
    /// [`fuse`](crate::color_effect::fuse) over the layer's effect chain. `0` ops
    /// means no color work; `n` ops cost `n - 1` extra render-target passes,
    /// because the last op rides the layer's composite draw.
    color_start: u32,
    /// Number of fused color ops this layer owns (see `color_start`).
    color_len: u32,
    /// Its filter stages: `layer_filters[filter_start..filter_start +
    /// filter_len]`, run in order before its blur.
    filter_start: u32,
    filter_len: u32,
    /// The group opacity the Effect Planner pushed into this layer's children
    /// instead of buying an isolation pass for it, already
    /// multiplied with whatever the ancestors folded. `1.0` when nothing is folded
    /// — the case for every offscreen layer, and for every opaque layer.
    ///
    /// A folded factor is only ever established for a layer whose direct children
    /// are provably disjoint drawables, and a nested layer makes the enclosing
    /// scan report [`ChildOverlap::Unknown`], so a folded layer never contains
    /// another one. The product here therefore has at most one non-unit term; it
    /// is written as a product anyway so the invariant is not load-bearing.
    fold_opacity: f32,
    /// The moving clip chain content under this layer follows, or `NO_CHAIN`
    /// when its clip moves with no transform root.
    chain: u32,
    /// The innermost rounded clip content under this layer keeps to in its
    /// pass, its own or its parent's in the same pass, or `NO_ROUND`.
    round: u32,
    /// Its entry in [`Renderer::layers`].
    record: u32,
}

/// A layer the last upload opened, as a patch re-fades it in place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LayerRecord {
    /// The stream indices of its `Layer` primitive and of its `LayerEnd`.
    pub(crate) source: u32,
    pub(crate) end: u32,
    /// The layer as it was uploaded.
    pub(crate) layer: crate::primitive::LayerClip,
    /// The group opacity its enclosing layers pushed into it.
    pub(crate) parent_fold: f32,
    /// What it asked the planner for.
    pub(crate) request: LayerRequest,
    pub(crate) drawn: LayerDrawn,
}

/// How a layer's content reached its parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LayerDrawn {
    /// Into its parent's pass, under its clip.
    InPass,
    /// Into its parent's pass with its opacity multiplied into every child.
    Folded,
    /// Through offscreen pass `idx` and its composite.
    Offscreen(usize),
}

/// What one backdrop capture depends on, and whether that dependency moved since
/// the previous frame.
///
/// A backdrop filter is the one effect whose input is *not* its own properties: it
/// samples whatever happens to be painted behind it. So its invalidation cannot be
/// driven by a property dirty flag — a frosted panel over a scrolling list must
/// re-capture even though nothing about the panel changed, and a frosted panel over
/// a static header must not re-capture just because a list elsewhere scrolled.
///
/// The dependency is therefore scoped to the region of interest: the newest content
/// stamp ([`Scene::content_stamp`](crate::scene::Scene::content_stamp)) among the
/// entries the capture actually samples, mixed with how many there are. Two panels
/// over different content get different revisions and go dirty independently.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BackdropDependency {
    /// The capture's region of interest in world space — the rect the revision is
    /// scoped to.
    pub roi: Rect,
    /// The revision of the content under `roi`. Compared, never interpreted: the
    /// only meaningful operation is equality against the previous frame's value.
    pub revision: u64,
    /// Whether `revision` differs from the previous frame's for this capture slot.
    /// A slot that is new this frame is dirty.
    pub dirty: bool,
}

/// A (texture, sampler) pair's bind group, cached so repeated draws sharing both
/// reuse one bind group rather than allocating per frame. Sampler is part of the
/// key: the same texture drawn with Nearest and with Linear needs two bind groups.
struct TextureBinding {
    texture: TextureId,
    sampler: SamplerId,
    bind_group: BindGroupId,
}

/// The cached [`TextureBinding`]s, found by the texture's slot index: a frame
/// of a thousand distinct images finds each in one step, not by scanning
/// every binding before it.
#[derive(Default)]
struct TextureBindings {
    /// Per texture slot index, the bindings of the texture holding it (one
    /// per sampler it is drawn with).
    by_slot: Vec<Vec<TextureBinding>>,
    len: usize,
}

impl TextureBindings {
    fn get(&self, texture: TextureId, sampler: SamplerId) -> Option<BindGroupId> {
        self.by_slot
            .get(texture.index as usize)?
            .iter()
            .find(|tb| tb.texture == texture && tb.sampler == sampler)
            .map(|tb| tb.bind_group)
    }

    fn insert(&mut self, binding: TextureBinding) {
        let at = binding.texture.index as usize;
        if self.by_slot.len() <= at {
            self.by_slot.resize_with(at + 1, Vec::new);
        }
        self.by_slot[at].push(binding);
        self.len += 1;
    }

    /// Drop `texture`'s bindings, handing each bind group to `destroy`.
    fn release(&mut self, texture: TextureId, mut destroy: impl FnMut(BindGroupId)) {
        let Some(slot) = self.by_slot.get_mut(texture.index as usize) else {
            return;
        };
        let before = slot.len();
        slot.retain(|tb| {
            if tb.texture != texture {
                return true;
            }
            destroy(tb.bind_group);
            false
        });
        self.len -= before - slot.len();
    }

    fn iter(&self) -> impl Iterator<Item = &TextureBinding> {
        self.by_slot.iter().flatten()
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.len
    }
}

/// What a recorded paint-order entry samples, compared by value.
///
/// A bind group is one texture plus one sampler, and the sampler cache interns per
/// descriptor, so an equal `(texture, desc)` pair always resolves to the equal
/// [`BindGroupId`] the lowering would build. That makes this a faithful stand-in
/// for the resource field of a [`BatchKey`](crate::batch::BatchKey) on the cold
/// introspection paths, which read `&self` and so cannot intern anything.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SampledSource {
    /// A texture read through the sampler its descriptor interns to.
    Texture(TextureId, SamplerDesc),
    /// A pooled transient target — an offscreen layer's result or a capture's
    /// blurred output — whose bind group the transient pool owns and reuses, so
    /// the target identity is the resource identity.
    Transient(TargetId),
    /// A user program's images, bound with the program's samplers: one bind
    /// group per program and texture set.
    Program(ProgramSlot, ProgramTextures),
    /// A gradient's LUT and the coverage page shaping it, bound as a pair.
    Covered(TextureId, TextureId),
}

/// Which pipeline an offscreen layer's closing composite lowers through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CompositeLowering {
    /// The layer's blend mode needs a destination read, so the composite is one
    /// advanced-blend draw binding both textures.
    AdvancedBlend,
    /// The layer's color chain fused into one op, so the composite recolors while
    /// it composites.
    ColorTransform,
    /// The ordinary case: one textured quad through the image pipeline.
    Image,
    /// An erasing layer: the same quad through the image pipeline that
    /// blends destination-out.
    Erase,
    /// A program paints the layer's content box, sampling what it drew.
    Program,
    /// The layer's plane seen in perspective: one projected draw.
    Projected,
}

/// How an erasing layer's composite cuts its parent target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Erase {
    /// Takes out what it covers (`DstOut`).
    Out,
    /// Keeps only what it covers (`DstIn`).
    In,
}

/// A (source, destination) texture pair's bind group, cached the same way and for
/// the same reason as [`TextureBinding`] — an isolated advanced blend is the one
/// draw that binds two textures at once. The shared linear-clamp sampler
/// is implied rather than keyed: a blend always samples both its layer and its
/// destination snapshot with it, since both are pooled transient targets.
struct BlendBinding {
    source: TextureId,
    destination: TextureId,
    bind_group: BindGroupId,
}

/// Interns [`SamplerDesc`] to a shared [`SamplerId`] so the renderer keeps one
/// device sampler per distinct descriptor, never one per draw. The
/// cardinality is tiny (a handful of filter/address combinations), so a scanned
/// `Vec` is leaner than a hash map and matches `texture_bindings`' cold-path
/// pattern; a lookup happens once when a new descriptor first appears.
#[derive(Default)]
struct SamplerCache {
    entries: Vec<(SamplerDesc, SamplerId)>,
}

impl SamplerCache {
    /// Return the interned sampler for `desc`, creating it on first sight.
    fn intern<B: GpuBackend>(&mut self, backend: &mut B, desc: SamplerDesc) -> SamplerId {
        if let Some((_, id)) = self.entries.iter().find(|(d, _)| *d == desc) {
            return *id;
        }
        let id = backend.create_sampler(&desc);
        self.entries.push((desc, id));
        id
    }

    /// The sampler interned for `desc`, if one was.
    fn get(&self, desc: SamplerDesc) -> Option<SamplerId> {
        self.entries
            .iter()
            .find(|(d, _)| *d == desc)
            .map(|(_, id)| *id)
    }
}

/// The built-in pipelines the renderer prewarms once in [`Renderer::new`]:
/// SolidRect (quad), AnalyticRRect, AnalyticEllipse, AnalyticCapsule,
/// AnalyticLine, Image, MaskComposite (glyph), PathFill (mesh), Gradient,
/// AnalyticShadow, ContentBlur (blur), ColorTransform (fused color effects),
/// AdvancedBlend (isolated destination-read blends), MaterialComposite
/// (frosted material surfaces), ScalableText (the MTSDF glyph lane), and
/// LineMesh (packed, shader-dashed lines), and Projected (layers seen in
/// perspective).
/// Reported as `FrameStats::shader_pipeline_creations` — a construction-time
/// constant, since no draw ever triggers a runtime shader compile.
const SHADER_PIPELINE_PREWARM_COUNT: u32 = 17;

/// How far past `rect`, on its plane, a projected layer's drawn box reaches so
/// the one-pixel ramp of its edge fits: a device pixel (`scale` to a unit)
/// where the plane is seen smallest, held to a few units for a plane seen
/// edge-on, and none where the grown box would reach past the eye.
fn edge_room(h: &viso_math::Homography, rect: Rect, scale: f32) -> f32 {
    let corners = |grow: f32| {
        [
            (rect.x - grow, rect.y - grow),
            (rect.x + rect.w + grow, rect.y - grow),
            (rect.x - grow, rect.y + rect.h + grow),
            (rect.x + rect.w + grow, rect.y + rect.h + grow),
        ]
    };
    let mut least = f32::INFINITY;
    for (x, y) in corners(0.0) {
        let [px, py, w] = h.homogeneous(viso_math::Vec2::new(x, y));
        let q = [px / w, py / w];
        // The two columns of the projection's derivative there, and the
        // smallest stretch they give a unit: their area over the longer.
        let d = |c: [f32; 3]| [(c[0] - q[0] * c[2]) / w, (c[1] - q[1] * c[2]) / w];
        let (a, b) = (d(h.cols[0]), d(h.cols[1]));
        let area = (a[0] * b[1] - a[1] * b[0]).abs();
        let long = (a[0] * a[0] + a[1] * a[1])
            .max(b[0] * b[0] + b[1] * b[1])
            .sqrt();
        least = least.min(area / long.max(1e-6));
    }
    let room = (1.0 / (least * scale).max(1e-3)).min(4.0);
    let behind = corners(room)
        .iter()
        .any(|&(x, y)| h.apply(viso_math::Vec2::new(x, y)).is_none());
    if behind { 0.0 } else { room }
}

/// Draw-call and instance counts for the frame the renderer has just lowered.
///
/// Read after [`Renderer::upload`] and before [`Renderer::submit`]: `upload`
/// has built the full segment list (one segment per draw command, across the
/// offscreen and main passes) but `submit` has not consumed it. Exposed for
/// tooling/tests/benches; the steady-state bench asserts these stay
/// constant across identical frames, guarding the dispatch contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FrameStats {
    /// Total draw commands this frame will encode, summed over every pass
    /// (offscreen passes plus the main surface pass, including composite draws).
    pub draw_calls: usize,
    /// Total geometry units across all segments: instances for
    /// quad/image/glyph/composite segments, indices for mesh segments. A stable
    /// scene keeps this fixed, so it doubles as a change detector for the bench.
    pub instances: usize,
    /// Retained primitives the ingest walk visited this frame. One per
    /// `ingest_*` call, composites excluded (they are per-frame derived draws).
    pub visible_primitives: u32,
    /// Retained primitives whose diff moved at least one revision plane this
    /// frame — the steady-state target is 0 for an unchanged scene.
    pub dirty_primitives: u32,
    /// Quad instances retained this frame.
    pub quad_instances: u32,
    /// Glyph instances retained this frame, summed across runs.
    pub glyph_instances: u32,
    /// User-program boxes retained this frame.
    pub shader_instances: u32,
    /// User-program boxes drawn this frame whose program reads `time`: while
    /// any is drawn, the next frame differs with nothing else changing.
    pub clock_instances: u32,
    /// User-program draws dropped this frame because their slot held no
    /// program for their parameters.
    pub program_draws_dropped: u32,
    /// User programs installed in the renderer.
    pub programs: u32,
    /// Pipelines of user programs the renderer holds, drawn with or kept
    /// idle for an edit that comes back to them.
    pub program_pipelines: u32,
    /// Paths (re-)tessellated this frame — a geometry/paint change or a cold
    /// append; a cache hit does not count.
    pub path_tessellations: u32,
    /// Jobs the frame forked onto the pool to tessellate its paths ahead.
    pub path_jobs: u32,
    /// Order-safe batches the planner emitted this frame: the count
    /// of contiguous draws after adjacent compatible primitives merged. One
    /// batch is one draw command today, so this equals `draw_calls`; the two
    /// stay separate counters because a later pass (indirect/multi-draw) can
    /// fold several batches into one call without changing the batch count.
    pub batches: usize,
    /// Render chunks encoded this frame: one per draw command across all
    /// passes. One chunk is one draw command today, so this tracks `draw_calls`;
    /// kept separate so a later chunking pass can group draws without moving the
    /// draw-call count.
    pub render_chunks: usize,
    /// Times the encoded pipeline changed between two adjacent draw commands in
    /// execution order. A run of same-family segments is one switch on
    /// entry; fewer switches means less state churn on the GPU.
    pub pipeline_switches: u32,
    /// Times the bound texture set changed between two adjacent draw commands in
    /// execution order. Untextured (solid-rect) draws carry no binding, so
    /// a pure-quad frame reports 0.
    pub texture_binding_switches: u32,
    /// Why each draw of a pass is not part of the draw before it.
    pub batch_breaks: BatchBreaks,
    /// Contiguous upload ranges written to GPU buffers this frame, summed over
    /// every pool: the number of `write_buffer` calls the dirty-range
    /// coalescer produced. Zero on a steady frame; a single local change is one
    /// range, not one per slot.
    pub uploaded_ranges: usize,
    /// Offscreen render-to-texture passes this frame: one per translucent
    /// layer. Zero for a flat scene with no group opacity.
    pub offscreen_passes: usize,
    /// Bytes this frame's offscreen layer passes *address*: summed
    /// `width * height * bytes_per_texel` over every offscreen pass's pooled
    /// target. Zero when there are no offscreen passes.
    ///
    /// This is a per-pass sum, not an occupancy figure: two passes whose
    /// lifetimes do not overlap can share one pooled texture, so the sum can
    /// exceed the memory actually held. Read `transient_peak_bytes` for the
    /// concurrently-live footprint and `transient_pool_bytes` for what the pool
    /// retains.
    pub transient_target_bytes: usize,
    /// Separable Gaussian blur passes this frame: the number of single-axis
    /// blur passes chained ahead of a layer composite. A blurred layer that fits
    /// the small-radius tier contributes two (one horizontal, one vertical); zero
    /// when no layer blurs its content.
    pub blur_passes: u32,
    /// Bytes this frame's blur rungs *address*: summed
    /// `width * height * bytes_per_texel` over every blur pass's pooled
    /// destination. Zero when there are no blur passes. A per-pass sum with the
    /// same aliasing caveat as `transient_target_bytes`.
    pub blur_target_bytes: usize,
    /// Fused color ops this frame: the number of `ColorOp`s the layers'
    /// color-effect chains compiled down to, *not* the number of effects authored.
    /// A chain of nine matrix-expressible effects reports `1`, because they all
    /// multiply into one matrix; a stage the matrix cannot express splits the run
    /// and adds one.
    pub color_effect_ops: u32,
    /// Extra render-target passes the frame's color ops cost: one per
    /// fused op beyond the first of each chain, since the last op of every chain
    /// rides that layer's composite draw. `0` for every chain that fused
    /// completely — the property "consecutive compatible effects do not each get a
    /// pass" is exactly `color_transform_passes == 0`.
    pub color_transform_passes: u32,
    /// Backdrop capture passes this frame: one per *group* of
    /// backdrop layers, not one per layer. `N` frosted panels sharing one
    /// background report `1`, and the blur ladder over that one capture is shared
    /// too (`blur_passes` does not scale with `N` either). Zero when no layer asks
    /// for a backdrop.
    pub backdrop_captures: u32,
    /// Pixels this frame's backdrop captures re-render: summed
    /// `used_width * used_height` over every capture. This is the ROI-only cost
    /// the "capture only the required region" rule bounds — a small panel over a
    /// 4K window captures its own padded rect, never the framebuffer.
    pub backdrop_capture_pixels: usize,
    /// Layers this frame isolated because their blend mode is not `SrcOver`:
    /// one per layer routed through the advanced-blend pipeline. Zero for
    /// every ordinary frame — this counter is precisely the "does the common
    /// `SrcOver` pipeline stay clean" gate, and each isolation costs one offscreen
    /// pass plus a share of one bounded destination snapshot (counted in
    /// `backdrop_captures`, which conflates both kinds of destination snapshot:
    /// the frosted-glass backdrop and the blend's bounded destination read).
    pub blend_isolations: u32,
    /// Frosted material surfaces composited this frame: one per
    /// [`FrostedMaterial`] whose backdrop resolved to a capture. The fused chain
    /// `backdrop → blur → color transform → noise → rounded mask → opacity` is a
    /// *single* draw, so this counter never adds a pass or a target of its own —
    /// `N` panels over one background still report one `backdrop_captures` and the
    /// blur ladder of that one capture.
    ///
    /// [`FrostedMaterial`]: crate::FrostedMaterial
    pub material_composites: u32,
    /// Regions reserved this frame for a [`MaterialLane::Native`] surface.
    ///
    /// These cost Viso nothing at all — no capture, no blur rung, no composite, no
    /// draw — because the platform's own material composites behind the Viso surface.
    /// A screen whose panels are all on the native lane therefore reports captures
    /// and blur passes of zero while still reporting its panels here.
    ///
    /// [`MaterialLane::Native`]: crate::MaterialLane::Native
    pub native_material_regions: u32,
    /// Potential layers the Effect Planner considered this frame: one per
    /// `Primitive::Layer` in the stream, whether or not it ended up costing a pass.
    /// The denominator for the two counters below.
    pub layers_planned: u32,
    /// Planned layers where at least one rung of the elimination ladder fired
    /// — the layer either vanished entirely or got cheaper. Counted per
    /// layer, not per rung.
    pub layers_eliminated: u32,
    /// Planned layers whose group opacity was pushed into provably-disjoint
    /// children instead of buying an isolation pass. Each one is an
    /// offscreen pass and its transient bytes that the frame did not pay for —
    /// the counter that makes "offscreen is an expensive mechanism, not a
    /// convenient default" measurable.
    pub opacity_folds: u32,
    /// Backdrop captures whose region-of-interest saw its content change since the
    /// previous frame. A frosted panel over static content reports 0 even
    /// while an unrelated panel elsewhere reports 1: the dependency is scoped to
    /// the ROI, not to the effect's own properties.
    pub backdrop_dirty_rois: u32,
    /// Peak concurrently-live transient render-target bytes this frame:
    /// the maximum, over every graph pass slot, of the pooled bytes whose
    /// `[first_write, last_read]` interval covers that slot. This is the real
    /// high-water footprint the frame's offscreen work demands — the figure a
    /// memory gate bounds, and always `<= transient_pool_bytes`.
    pub transient_peak_bytes: usize,
    /// Bytes the transient target pool currently retains: summed over
    /// every physical texture it holds, including ones this frame left idle (they
    /// are kept for a bounded number of frames so a steady scene stops
    /// allocating). The resident cost of the pool, not of one frame.
    pub transient_pool_bytes: usize,
    /// Physical transient textures created this frame. A steady scene
    /// whose layers keep their size classes reports 0 — every target is served
    /// from the pool, so no `create_texture` reaches the backend (exit criterion:
    /// never one texture per shadow / per clip / per material surface).
    pub transient_target_allocations: u32,
    /// Physical transient textures the pool holds after this frame.
    /// Bounded by the peak concurrent demand of any recent frame, not by the
    /// number of effects drawn.
    pub transient_targets: usize,
    /// Render passes the graph compiled for this frame: the passes
    /// handed to the backend, and therefore the frame's render-target switch
    /// count. At least 1 (the surface) after any upload. Lower than
    /// `offscreen_passes + blur_passes + color_transform_passes + 1` exactly when
    /// the graph merged or culled something.
    pub render_passes: usize,
    /// Passes the graph folded into a preceding pass because both write the same
    /// attachment: each merge is one render-target switch — and, on a tile
    /// GPU, one attachment store/load cycle — that the frame does not pay.
    pub render_pass_merges: u32,
    /// Passes the graph dropped because nothing samples what they write.
    /// Zero for a scene whose every offscreen layer is composited, which is the
    /// normal case; nonzero means work was planned and then found dead.
    pub culled_render_passes: u32,
    /// `1` when this frame rebuilt the pass plan, `0` when it reused the cached
    /// one. Topology alone drives a rebuild: a resize, a scroll, a
    /// recolor, or a blur sigma change that keeps the ladder's shape all reuse the
    /// plan, so a steady scene reports 0 from its second frame onward.
    pub render_graph_compiles: u32,
    /// GPU pipelines created since the renderer was built. The four
    /// builtins are prewarmed once at construction and never recompiled at
    /// steady state (no runtime first-use compile), so this is a fixed
    /// prewarm count, not a per-frame value.
    pub shader_pipeline_creations: u32,
    /// Retained primitives skipped this frame because they fell fully outside the
    /// visible/clip region. No culling stage exists yet, so this is 0;
    /// a later layer lights it up without changing the counter's meaning.
    pub culled_primitives: u32,
    /// Instance buffers rebuilt (grown, forcing a full re-upload) this frame.
    /// Amortized to 0 at steady state once buffers reach their high-water
    /// mark; a later layer wires the pool's grow signal in here.
    pub instance_rebuilds: u32,
    /// Hardware clip masks built this frame. Rectangular clips are axis-aligned
    /// scissors, never masks, so this is 0; the masked-clip layer lights it up.
    pub clip_mask_builds: u32,
    /// Bytes uploaded to GPU instance/vertex/index buffers this frame, summed
    /// over every pool. Zero on a steady frame that changed nothing — a
    /// local paint change uploads only its changed slots.
    pub gpu_upload_bytes: usize,
    /// Compute dispatches this frame.
    ///
    /// Zero for every scene this renderer can draw: the vector lane is CPU
    /// tessellation, and no backend exposes a dispatch encoder
    /// ([`Caps::compute_dispatch`](viso_gpu::Caps::compute_dispatch)). The counter
    /// exists ahead of the lane because the hard rule is a *bound*, not an
    /// implementation detail — ordinary UI must read `0` here forever, so the
    /// number a test can assert has to be reported whether or not a dispatch could
    /// happen. A compute lane that lit this up for twenty buttons would be a
    /// regression visible in this field.
    pub compute_dispatches: u32,
    /// Draws this frame whose vertex/instance counts came from a GPU-written buffer
    /// rather than from the CPU.
    ///
    /// Zero for every scene this renderer can draw: culling is the per-primitive
    /// bounds test, and no backend exposes indirect draw
    /// ([`Caps::indirect_draw`](viso_gpu::Caps::indirect_draw)). Reported for the
    /// same reason as [`compute_dispatches`](Self::compute_dispatches) — the hard
    /// rule that 50 UI nodes are never "GPU-driven" is a bound a test must be able
    /// to assert, and together the two fields say a frame decided its own visibility
    /// on the CPU, which is what makes that rule arithmetic rather than editorial.
    pub indirect_draws: u32,
}

/// Why adjacent draws of one pass stay two draws, one count per draw that
/// does not continue the draw before it. The first draw of each pass is not
/// counted, so the sum is the draws a pass could at best fold away.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BatchBreaks {
    /// One of the two draws is of a family that never grows
    /// ([`BatchFamily::mergeable`]): a composite, an advanced blend, a
    /// material.
    pub unmergeable: u32,
    /// Two analytic shape families: quad, rounded rect, ellipse, capsule,
    /// line.
    pub analytic: u32,
    /// Two families otherwise.
    pub family: u32,
    /// Two user programs.
    pub program: u32,
    /// One family, two textures.
    pub texture: u32,
    /// One family and texture, two clips.
    pub clip: u32,
    /// One family, texture and clip, two transform spaces.
    pub space: u32,
}

impl BatchBreaks {
    fn of(draws: &[Segment]) -> BatchBreaks {
        const fn analytic(family: BatchFamily) -> bool {
            matches!(
                family,
                BatchFamily::Quad
                    | BatchFamily::AnalyticRRect
                    | BatchFamily::AnalyticEllipse
                    | BatchFamily::AnalyticCapsule
                    | BatchFamily::AnalyticLine
            )
        }
        let mut breaks = BatchBreaks::default();
        for pair in draws.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            if a.target != b.target {
                continue;
            }
            let (fa, fb) = (a.kind.family(), b.kind.family());
            let count = if !fa.mergeable() || !fb.mergeable() {
                &mut breaks.unmergeable
            } else if fa != fb {
                if analytic(fa) && analytic(fb) {
                    &mut breaks.analytic
                } else {
                    &mut breaks.family
                }
            } else if a.kind.program() != b.kind.program() {
                &mut breaks.program
            } else if a.kind.resource() != b.kind.resource() {
                &mut breaks.texture
            } else if a.clip != b.clip {
                &mut breaks.clip
            } else if a.space != b.space {
                &mut breaks.space
            } else {
                continue;
            };
            *count += 1;
        }
        breaks
    }

    /// Every break counted.
    pub fn total(&self) -> u32 {
        self.unmergeable
            + self.analytic
            + self.family
            + self.program
            + self.texture
            + self.clip
            + self.space
    }
}

/// Turns per-frame primitives into GPU draw commands for one surface.
pub struct Renderer {
    /// The language the backend reads programs in.
    lang: viso_gpu::ShaderLang,
    /// The Quad built-in pipeline (registered once).
    quad_pipeline: PipelineId,
    /// The quad pipeline writing its color without blending: the clear of a
    /// partially redrawn frame's damaged rects.
    clear_pipeline: PipelineId,
    /// Where each 2D pass has a depth of its own (`Caps::depth_2d`): the
    /// opaque cores of a run of quads, then the run over them.
    quad_depth: Option<QuadDepth>,
    /// What the surface pass draws and what the last frame presented.
    present: present::Presenter,
    /// Reused surface commands of a partial redraw.
    partial_scratch: Vec<(DrawCommand, Option<Rect>, Option<present::Cull>)>,
    /// The AnalyticRRect built-in pipeline (registered once).
    analytic_rrect_pipeline: PipelineId,
    /// The AnalyticEllipse built-in pipeline (registered once).
    analytic_ellipse_pipeline: PipelineId,
    /// The AnalyticCapsule built-in pipeline (registered once).
    analytic_capsule_pipeline: PipelineId,
    /// The AnalyticLine built-in pipeline (registered once).
    analytic_line_pipeline: PipelineId,
    /// The Image built-in pipeline (registered once).
    image_pipeline: PipelineId,
    /// The image pipeline blending destination-out: an erasing layer's
    /// composite.
    erase_pipeline: PipelineId,
    /// The image pipeline blending destination-in: a layer keeping only what
    /// its content covers.
    keep_pipeline: PipelineId,
    /// The GlyphRun built-in pipeline (registered once).
    glyph_pipeline: PipelineId,
    /// The Mtsdf built-in pipeline — the scalable text lane (registered once).
    mtsdf_pipeline: PipelineId,
    /// The curve built-in pipeline — type past every distance field.
    curves_pipeline: PipelineId,
    /// The Gradient built-in pipeline (registered once).
    gradient_pipeline: PipelineId,
    /// The AnalyticShadow built-in pipeline (registered once).
    analytic_shadow_pipeline: PipelineId,
    /// The ContentBlur built-in pipeline (registered once): one separable
    /// Gaussian pass, chained horizontally then vertically to blur an offscreen
    /// layer's content before compositing it.
    blur_pipeline: PipelineId,
    /// The ColorTransform built-in pipeline (registered once): one fused color op
    /// — an affine color matrix plus an optional gamma — applied to a source
    /// texture.
    color_transform_pipeline: PipelineId,
    /// The AdvancedBlend built-in pipeline (registered once): one isolated blend
    /// composite that samples the layer and the bounded destination snapshot behind
    /// it, evaluates a mode the fixed-function blender cannot express, and writes
    /// with [`BlendMode::Replace`].
    advanced_blend_pipeline: PipelineId,
    /// The same shader drawing an ink layer over the target.
    ink_pipeline: PipelineId,
    /// The Projected built-in pipeline (registered once): an offscreen layer
    /// composited through a homography, its plane seen in perspective.
    projected_pipeline: PipelineId,
    /// The MaterialComposite built-in pipeline (registered once): one frosted
    /// material surface — the shared blurred backdrop, a fused color op,
    /// deterministic grain, and a per-corner rounded mask — in a single draw.
    material_pipeline: PipelineId,
    /// The LayerFilter built-in pipeline (registered once): one filter pass
    /// of a layer — a lookup, a morphology axis, turbulence, a displacement.
    layer_filter_pipeline: PipelineId,
    /// The default linear-filter clamp sampler, used by glyph runs, gradient
    /// LUT sampling, and offscreen-layer compositing (all of which want bilinear
    /// clamp). Image draws select their sampler via `sampler_cache` instead.
    sampler: SamplerId,
    /// Interns image draws' [`SamplerDesc`] to shared [`SamplerId`]s.
    sampler_cache: SamplerCache,
    /// Persistent quad instance pool: a long-lived device buffer uploaded per
    /// changed slot against a CPU shadow, so a local paint change costs a
    /// local upload rather than a full-buffer re-upload.
    quad_pool: FamilyPool<QuadInstance>,
    /// Persistent analytic rounded-rectangle instance pool (same slot-diff
    /// upload as `quad_pool`).
    analytic_rrect_pool: FamilyPool<AnalyticRRectInstance>,
    /// Persistent analytic ellipse instance pool (same slot-diff upload as
    /// `quad_pool`).
    analytic_ellipse_pool: FamilyPool<AnalyticEllipseInstance>,
    /// Persistent analytic capsule instance pool (same slot-diff upload as
    /// `quad_pool`).
    analytic_capsule_pool: FamilyPool<AnalyticCapsuleInstance>,
    /// Persistent analytic line instance pool (same slot-diff upload as
    /// `quad_pool`).
    analytic_line_pool: FamilyPool<AnalyticLineInstance>,
    /// Persistent image instance pool (same slot-diff upload as `quad_pool`).
    image_pool: FamilyPool<ImageInstance>,
    /// Persistent glyph instance pool (same slot-diff upload as `quad_pool`).
    glyph_pool: FamilyPool<GlyphInstance>,
    /// Persistent gradient instance pool (same slot-diff upload as `quad_pool`).
    gradient_pool: InstancePool<GradientInstance>,
    /// Persistent analytic soft-shadow instance pool (same slot-diff upload as
    /// `quad_pool`).
    analytic_shadow_pool: FamilyPool<ShadowInstance>,
    /// Persistent blur instance pool (same slot-diff upload as `quad_pool`): one
    /// [`BlurInstance`] per separable pass this frame, indexed by `BlurPass`.
    blur_pool: InstancePool<BlurInstance>,
    /// Persistent color-transform instance pool (same slot-diff upload as
    /// `quad_pool`): one [`ColorTransformInstance`] per fused color op this frame,
    /// whether the op rides a layer's composite draw or its own pass.
    color_transform_pool: InstancePool<ColorTransformInstance>,
    /// Persistent advanced-blend instance pool (same slot-diff upload as
    /// `quad_pool`): one [`AdvancedBlendInstance`] per isolated non-`SrcOver`
    /// layer composited this frame. Empty for every ordinary frame.
    advanced_blend_pool: InstancePool<AdvancedBlendInstance>,
    /// Persistent projected instance pool: one [`ProjectedInstance`] per layer
    /// seen in perspective this frame. Empty for every ordinary frame.
    projected_pool: InstancePool<ProjectedInstance>,
    /// Persistent material instance pool (same slot-diff upload as `quad_pool`):
    /// one [`MaterialInstance`] per frosted surface composited this frame.
    material_pool: InstancePool<MaterialInstance>,
    /// Persistent layer-filter instance pool: one [`LayerFilterInstance`] per
    /// filter pass this frame.
    layer_filter_pool: InstancePool<LayerFilterInstance>,
    /// The renderer-owned 1D gradient LUT atlas: 3+-stop and non-linear-space
    /// gradients bake one ramp row here and sample `(t, lut_v)`. Unlike the
    /// image/glyph atlases (caller-owned textures), this atlas is internal — its
    /// `TextureId` is created once in [`Renderer::new`] and its dirty rows are
    /// flushed to the device each frame after lowering.
    gradient_lut: GradientLutAtlas,
    /// The retained clip/mask coverage cache: keys a requested mask to a
    /// packed slot in one of its pages so a stable mask is rasterized once and
    /// reused. Cold-path policy; the physical textures live in `mask_pages`.
    mask_cache: MaskCache,
    /// The physical R8 mask pages — a texture per cache page and the coverage
    /// blitted since the last upload. Internal textures like `gradient_lut`,
    /// made as the cache adds pages and flushed each frame.
    mask_pages: MaskPages,
    /// Clip masks rasterized this frame. Reset at frame start, bumped
    /// each time a masked clip actually rasterizes coverage; surfaced as
    /// [`FrameStats::clip_mask_builds`]. Steady state evicts/rasterizes nothing,
    /// so this returns to 0.
    mask_builds_this_frame: u32,
    /// Where each gradient stroke's coverage the mask cache holds lies and the
    /// scale it was rasterized at, by its key: a held stroke draws again
    /// without its outline tessellated to find its bounds.
    painted_strokes: std::collections::HashMap<MaskKey, (Rect, f32)>,
    /// The general triangle-mesh pipeline (Path/Mesh), registered once.
    mesh_pipeline: PipelineId,
    /// The paths' and meshes' vertices and indices, resident across frames:
    /// a slot lowered as before draws from where it lies, writing nothing.
    meshes: ResidentMeshes,
    /// The packed-line pipeline, registered once.
    line_pipeline: PipelineId,
    /// The line meshes' vertices and indices, resident as the meshes' are:
    /// a line mesh lowered from the buffers it was lowered from before
    /// writes nothing, its place a uniform.
    line_meshes: ResidentMeshes<LineVertex>,
    /// The gradient-painted path pipeline, registered once.
    paint_pipeline: PipelineId,
    /// The gradient-painted paths' vertices and indices, resident as the
    /// meshes' are.
    paint_meshes: ResidentMeshes<PaintVertex>,
    /// The part of a gradient-painted path being lowered, its buffer kept.
    painted_part: crate::primitive::Path,
    /// Cached per-texture bind groups, reused across frames.
    texture_bindings: TextureBindings,
    /// Texture tables images draw through where the backend makes them.
    texture_tables: texture_table::TextureTables,
    /// Cached two-texture bind groups for isolated advanced-blend composites,
    /// reused across frames. Separate from `texture_bindings` because the key is a
    /// pair, not a (texture, sampler): folding both into one scanned `Vec` would
    /// make every ordinary image draw compare a field it never sets.
    blend_bindings: Vec<BlendBinding>,
    /// Layers isolated by a non-`SrcOver` blend this frame. Reset at frame
    /// start, surfaced as [`FrameStats::blend_isolations`].
    blend_isolations: u32,
    /// Every layer plan the Effect Planner produced this frame, in stream order.
    /// Cleared at frame start and retained afterwards so the inspector can
    /// answer "why did this group cost a pass?" from the same data the renderer
    /// decided on — no unsafe poking, no second decision path. Three bytes of
    /// bitset plus a float per layer, and a `Vec` whose capacity survives the frame.
    layer_plans: Vec<LayerPlan>,
    /// Every layer the last upload opened, in stream order, one per plan.
    layers: Vec<LayerRecord>,
    /// Every primitive of the last upload a splice cannot cross — anything but
    /// a leaf — by stream index, with the context the primitives after it are
    /// drawn under.
    marks: Vec<(u32, EmitContext)>,
    /// The context of the primitives before the first mark.
    root_context: EmitContext,
    /// The leaves a splice inserts, and their glyphs.
    spliced: Vec<crate::scene::splice::Inserted>,
    spliced_runs: Vec<crate::scene::store::GlyphRunEntry>,
    /// The meshes and line meshes a splice inserts, empty between splices.
    spliced_meshes: (Vec<crate::primitive::Mesh>, Vec<crate::primitive::LineMesh>),
    /// What lowering a spliced run reuses.
    lowering: splice::Lowering,
    /// Layers considered / partly eliminated / opacity-folded this frame. Reset at
    /// frame start, surfaced as the matching [`FrameStats`] fields.
    layers_planned: u32,
    layers_eliminated: u32,
    opacity_folds: u32,
    /// Backdrop captures whose ROI content moved since the previous frame.
    /// Reset at frame start, surfaced as [`FrameStats::backdrop_dirty_rois`].
    backdrop_dirty_rois: u32,
    /// One [`BackdropDependency`] per backdrop capture, **retained across frames**:
    /// it is the previous frame's value each capture's new revision is compared
    /// against, rewritten in place once the comparison is made.
    backdrop_dependencies: Vec<BackdropDependency>,
    /// Scratch for each offscreen pass's revision while the captures are
    /// realized.
    pass_revisions: Vec<Key>,
    /// What each backdrop capture's pinned texture was last drawn from, kept
    /// while the pool hands that texture back: a capture whose content key
    /// still matches samples it as it is, without drawing or blurring again.
    captures_drawn: Vec<Option<u64>>,
    /// Each capture's content key this encode, and whether its texture
    /// already holds it.
    capture_reuse: Vec<(u64, bool)>,
    /// What each offscreen layer's target last held, by pass index: a layer
    /// whose content held still keeps its target pinned, and one whose
    /// pinned target still holds its content draws and blurs nothing.
    layers_held: Vec<LayerHeld>,
    /// Each layer's content key this encode, and whether its target already
    /// holds it.
    layer_reuse: Vec<(u64, bool)>,
    /// The textures of the pinned layer targets, whose pixels the backend is
    /// told to keep.
    kept_textures: Vec<TextureId>,
    /// A layer's content held still since the last whole upload, which pins
    /// layers: see [`Renderer::upload_pins_layers`].
    repin: bool,
    /// The transient targets were assigned since the last encode. Until the
    /// next whole upload they are not, so a pinned target holds what the last
    /// encode drew into it.
    targets_assigned: bool,
    /// Scratch quad instance data, reused each frame.
    quad_scratch: LoweredArray<QuadInstance>,
    /// Scratch analytic rounded-rectangle instance data, reused each frame.
    analytic_rrect_scratch: LoweredArray<AnalyticRRectInstance>,
    /// Scratch analytic ellipse instance data, reused each frame.
    analytic_ellipse_scratch: LoweredArray<AnalyticEllipseInstance>,
    /// Scratch analytic capsule instance data, reused each frame.
    analytic_capsule_scratch: LoweredArray<AnalyticCapsuleInstance>,
    /// Scratch analytic line instance data, reused each frame.
    analytic_line_scratch: LoweredArray<AnalyticLineInstance>,
    /// Scratch image instance data, reused each frame.
    image_scratch: LoweredArray<ImageInstance>,
    /// Scratch glyph instance data, reused each frame.
    glyph_scratch: LoweredArray<GlyphInstance>,
    /// Scratch gradient instance data, reused each frame.
    gradient_scratch: Vec<GradientInstance>,
    /// The user programs installed, by slot, each with its own instance
    /// buffer and scratch.
    programs: ProgramTable,
    /// The backend fills paths as scanline coverage ([`viso_gpu::Caps::coverage_paths`]),
    /// so every solid fill takes the mask lane, convex or not.
    coverage_paths: bool,
    /// Jobs this frame forked to tessellate its paths ahead.
    path_jobs: u32,
    /// The programs this renderer compiled.
    program_compiles: u64,
    /// Scratch analytic soft-shadow instance data, reused each frame.
    analytic_shadow_scratch: LoweredArray<ShadowInstance>,
    /// Scratch blur instance data, reused each frame: one [`BlurInstance`] per
    /// separable pass, filled in `finalize_offscreen` and synced by `upload`.
    blur_scratch: Vec<BlurInstance>,
    /// Scratch color-transform instance data, reused each frame: one
    /// [`ColorTransformInstance`] per fused color op, filled in
    /// `finalize_offscreen` (extra rungs) and in lowering (the composite's op).
    color_transform_scratch: Vec<ColorTransformInstance>,
    /// Scratch advanced-blend instance data, reused each frame: one
    /// [`AdvancedBlendInstance`] per isolated non-`SrcOver` layer, filled where
    /// the layer's composite draw is lowered.
    advanced_blend_scratch: Vec<AdvancedBlendInstance>,
    /// Scratch projected instance data, reused each frame: one
    /// [`ProjectedInstance`] per layer seen in perspective, filled where its
    /// composite draw is lowered.
    projected_scratch: Vec<ProjectedInstance>,
    /// Scratch material instance data, reused each frame: one
    /// [`MaterialInstance`] per frosted surface, filled where its composite draw
    /// is lowered.
    material_scratch: Vec<MaterialInstance>,
    /// Scratch layer-filter instance data, reused each frame.
    layer_filter_scratch: Vec<LayerFilterInstance>,
    /// This frame's frosted-surface parameters, reused each frame. A
    /// [`StoreRef::MaterialComposite`] carries only the index into this list, so a
    /// paint-order entry stays small while the ~100 bytes of material parameters
    /// live once per surface here.
    material_records: Vec<MaterialRecord>,
    /// This frame's [`MaterialLane::Native`] regions, in paint order, reused each
    /// frame. These reserve space for the platform's own material rather than
    /// describing a draw, so they never reach the GPU — the platform layer reads them
    /// back with [`native_material_regions`](Self::native_material_regions) after
    /// [`upload`](Self::upload).
    native_material_regions: Vec<NativeMaterialRegion>,
    /// Draw segments in submission order, reused each frame.
    segments: Vec<Segment>,
    /// The segments folded into the draws the encoder issues, in order.
    draws: Vec<Segment>,
    /// The runs of segments planned on their own, in order.
    plan_chunks: Vec<PlanChunk>,
    plan_scratch: Vec<PlanChunk>,
    /// Some plan chunk is stale.
    plan_stale: bool,
    /// The paint-order entries a large patch rewrote without keying them for
    /// damage: their scene keys, and their draw keys and surface draws, are
    /// those of their last content until [`Self::refresh_keys`].
    stale_keys: Option<(u32, u32)>,
    /// A patch left keys stale since the last frame was submitted.
    lazy_frame: bool,
    replanned: Vec<Segment>,
    plan_of: Vec<u32>,
    /// Planner scratch, kept across frames.
    plan_runs: Vec<Run>,
    plan_out: Vec<Draw>,
    plan_covers: Covers,
    /// The mesh gradients' cuts, kept while their gradients stay.
    mesh_gradients: crate::mesh_gradient::MeshGradientCuts,
    /// The strips of the borders drawn, kept while they stay.
    borders: crate::border::BorderStrips,
    /// The paint-order entry each segment opens at, in step with `segments`:
    /// a segment draws the entries from its own up to the next one's. Empty
    /// when segments were added or dropped outside the paint-order walk — a
    /// backdrop capture's, a released program's — and a splice lowers whole.
    segment_entries: Vec<u32>,
    /// While the paint-order walk lowers a frame that captures a backdrop,
    /// the entry it lowers; its surface draws are kept apart in `pieces`.
    piece_entry: Option<u32>,
    /// Each surface entry's own draws, unmerged, as the walk lowered them:
    /// what a backdrop capture behind it draws again.
    pieces: Vec<(u32, Segment)>,
    /// Leaf-family scratch slots no segment draws since the last whole
    /// lowering: what splices replaced.
    holes: usize,
    /// Adjacent segments a whole lowering would draw as one, split by
    /// splices since the last whole lowering.
    fragments: u32,
    /// Each paint-order entry's first instance in its family's scratch, or
    /// [`patch::NOT_LOWERED`]: where a patch re-lowers it.
    lowered: Vec<u32>,
    /// How many primitives the last upload ingested.
    stream_len: usize,
    /// A patch's validated rewrites and the scratch slots they wrote, reused.
    edits: Vec<patch::Edit>,
    edit_slots: Vec<(patch::Family, u32, u32)>,
    /// The runs a patch that does not fit in place splices instead, reused.
    rewrites: Vec<Splice>,
    /// Layer stack used while lowering the flat primitive stream, reused each
    /// frame. The top carries the current effective clip (already intersected
    /// with its ancestors), the pass its segments are routed to, and the origin
    /// its geometry is translated by; empty means unclipped, main pass, no
    /// offset.
    layer_stack: Vec<LayerEntry>,
    /// The transform roots of the uploaded stream and how far each moved since.
    transforms: Transforms,
    /// The offscreen render-to-texture passes for this frame's translucent
    /// layers, in creation order. Reused each frame; emitted before the surface
    /// pass in [`Renderer::encode`].
    offscreen_passes: Vec<OffscreenPass>,
    /// This frame's layer programs, by [`OffscreenPass::program`].
    layer_programs: Vec<LayerProgramDraw>,
    /// The separable Gaussian blur passes for this frame's blurred layers, in
    /// execution order. Built during `finalize_offscreen` (one per `BlurStep` of
    /// each layer's [`BlurPlan`]); drained in [`Renderer::encode`] between the
    /// offscreen layer passes and the surface pass. Reused each frame.
    blur_passes: Vec<BlurPass>,
    /// The extra color-transform passes for this frame's layers whose effect chain
    /// did not fuse into a single op, in execution order. Built during
    /// `finalize_offscreen` (one per fused op *beyond the last*, which rides the
    /// layer's composite draw instead); drained in [`Renderer::encode`] alongside
    /// the blur rungs. Empty for every chain that fused completely. Reused each
    /// frame.
    color_passes: Vec<ColorPass>,
    /// This frame's fused color ops, in layer-open order: the arena
    /// [`LayerEntry::color_start`] / `color_len` index into, filled by
    /// [`fuse`](crate::color_effect::fuse) when a layer's effect chain is read.
    /// Cleared per frame, so a steady scene reuses the allocation.
    color_ops: Vec<ColorOp>,
    /// This frame's layer filter stages, in layer-open order: the arena
    /// [`LayerEntry::filter_start`] / `filter_len` index into. Cleared per
    /// frame.
    layer_filters: Vec<LayerFilter>,
    /// This frame's layer-filter passes, in the order they run.
    filter_passes: Vec<FilterPass>,
    /// This frame's backdrop captures, in creation order — one per *group* of
    /// backdrop layers that share a background, not one per layer. Each
    /// re-renders the content already recorded behind its group into a tight ROI
    /// target and blurs it; the group's members each composite that one blurred
    /// result under their own content. Reused each frame.
    backdrop_captures: Vec<BackdropCapture>,
    /// Scratch for folding one backdrop capture's read edges: the render graph
    /// does not deduplicate reads, and one producer can contribute many paint
    /// entries to a capture. Cleared per capture, retained across frames.
    backdrop_reads: Vec<TargetId>,
    /// The frame-local transient render-target pool: every offscreen
    /// layer and every blur rung declares a virtual target here, and one
    /// lifetime-aware assignment pass maps those virtuals onto reusable physical
    /// textures keyed by format / usage / size class / sample count. Replaces
    /// per-effect `create_texture`/`destroy_texture`.
    transient: TransientTargets,
    /// This frame's pass topology: every offscreen layer, every blur
    /// rung, and the surface records a node here with the target it writes and the
    /// targets it samples. The graph validates the dependency order, culls
    /// unread passes, merges adjacent passes sharing an attachment, derives every
    /// transient lifetime, and lowers each pass's load op — and reuses the
    /// compiled plan whenever the topology is unchanged, so a resize, a recolor,
    /// or a blur sigma tweak never rebuilds it. [`Renderer::encode`] walks the
    /// compiled plan; the passes' payloads stay in `offscreen_passes` /
    /// `blur_passes`.
    graph: RenderGraph,
    /// The frame's draw commands, flat across all passes in execution order,
    /// reused each frame. `passes` slices this by range. Borrow-free, so its
    /// backing allocation is retained across frames via `clear` (0 steady-state
    /// heap allocations in `encode`).
    commands: Vec<DrawCommand>,
    /// The frame's render passes (offscreen layers first, then surface), reused
    /// each frame. Each references its commands by range into `commands`.
    passes: Vec<RenderPass>,
    /// The frame's compute dispatches, each before the pass it names.
    dispatches: Vec<Dispatch>,
    /// The retained scene, diffed each frame from the ingested primitive
    /// stream and the single source of truth for the frame's GPU scratch: the
    /// stream walk only folds primitives into its stores and records paint order,
    /// then [`Renderer::lower_from_scene`] derives every instance buffer and
    /// [`Segment`] from the scene.
    scene: Scene,
    /// The 3D scenes the stream draws, their meshes and targets: made by
    /// the first scene, once [`scene3d::link_for`](crate::scene3d::link_for)
    /// linked them for the backend this renderer draws with.
    scene3d: Option<Box<dyn crate::scene3d::Lane>>,
    /// The backend this renderer draws with.
    backend: std::any::TypeId,
    /// The scene upload budget set before the lane was made, if one was.
    scene_budget: Option<usize>,
    /// Whether scene frames are drawn settled, set before the lane was made.
    scene_settled: bool,
    /// Bytes uploaded to instance/vertex/index buffers by the last
    /// [`upload`](Self::upload), summed over every pool (each pool's
    /// [`last_upload_bytes`](InstancePool::last_upload_bytes)). Zero on a steady
    /// frame that changed nothing. Read by [`frame_stats`](Self::frame_stats)
    /// into `FrameStats::gpu_upload_bytes`; a plain counter, no alloc.
    gpu_upload_bytes: usize,
    /// Whether the last upload drew a color past sRGB's range.
    extended: bool,
    /// The textures whose texels reach past sRGB, each with the brightest
    /// its straight channels reach relative to SDR white (`1` for one that
    /// is only wider). Few: a scan finds one.
    lights: Vec<(TextureId, f32)>,
    /// How far above SDR white the display shows, while the surface is
    /// extended: an HDR texture's highlights past it roll off, and a color's
    /// light past it is scaled down to it.
    headroom: f32,
    /// The brightest color the last upload drew into an extended surface,
    /// relative to SDR white; `1` where none passed it.
    color_peak: f32,
    /// Contiguous upload ranges the last [`upload`](Self::upload) wrote across
    /// every pool — the sum of each pool's [`sync`](InstancePool::sync) return,
    /// which is the number of `write_buffer` calls the dirty-range coalescer
    /// produced. Zero on a steady frame; a single local change is one
    /// range. Read into `FrameStats::uploaded_ranges`; a plain counter.
    uploaded_ranges: usize,
    /// The surface size in logical points `[width, height]`, the outer clamp
    /// for every offscreen ROI (`content ∩ clip ∩ surface`). Defaults to
    /// [`Rect::INFINITE`]'s extent (no surface clamp) until
    /// [`set_surface_size`](Self::set_surface_size) reports the real size.
    surface_size: [f32; 2],
    /// Physical pixels per logical point: what a scissor, a target's texels
    /// and a blur's reach in texels are scaled by.
    scale: f32,
    /// The surface's size, scale or headroom changed since the last whole
    /// upload, so what that upload clamped, sized and fitted into the
    /// headroom is stale: the next frame uploads whole.
    stream_stale: bool,
    /// Offscreen-pass children lowered this frame whose paint bounds fell fully
    /// outside their pass's tight ROI (the clip excluded them), so their draw
    /// was skipped. Read into `FrameStats::culled_primitives`.
    culled_this_frame: u32,
    /// Program draws this frame whose slot held no program for their
    /// parameters, so they painted nothing. Read into
    /// `FrameStats::program_draws_dropped`.
    program_draws_dropped: u32,
    /// The surface's own color-attachment format, what is presented.
    surface_format: TextureFormat,
    /// The format every prewarmed pipeline was built against, so it is also
    /// the only format an offscreen pass can legally use (a pipeline is bound
    /// to its attachment format): the surface's, or for a surface that cannot
    /// encode the working format [`output`] draws in.
    target_format: TextureFormat,
    /// The working target and last pass of a surface that cannot encode, or
    /// whose drawable keeps no frame.
    output: Option<output::OutputEncode>,
    /// Whether the frame being encoded draws into a kept frame's working
    /// target: set by [`submit`](Self::submit) around its encode, for a frame
    /// damaged in part on a surface whose drawable keeps nothing.
    keep_frame: bool,
    /// The color space the compositor reads the surface through, as the backend
    /// reported it. Orthogonal to the format: the same 8-bit texels mean
    /// different colors in sRGB and Display P3.
    color_space: ColorSpace,
    /// The pixel format every intermediate color target this frame is allocated
    /// with — backdrop captures, offscreen layers, blur scratch, color scratch.
    ///
    /// The planner's rule is that this *is* [`target_format`](Self::target_format),
    /// and that is a decision, not a shortcut. The surface's format is
    /// simultaneously the only one in the target's own domain, lossless for its
    /// precision, no wider than its precision needs, and compatible with the
    /// single prewarmed pipeline set — so both failure modes the rule exists to
    /// forbid are structurally impossible: an SDR target never pays for
    /// half-float intermediates, and an extended-range target never has its
    /// intermediates narrowed to 8 bits and then stretched back up. A format that
    /// differed from the surface's would need a second set of 14 pipelines and a
    /// per-target format on every draw, buying nothing at either end.
    ///
    /// The one exception is a surface without alpha (an `Rgb565Unorm` panel): a
    /// layer must hold coverage, so its intermediates are `Bgra8UnormSrgb`, the
    /// narrowest SDR format with alpha, encoded as the panel is. Only backends whose pipelines are not
    /// bound to an attachment format offer such a surface (the CPU raster, GL).
    ///
    /// Coverage planes are not color and are excluded by construction: the glyph
    /// atlas and mask pages stay `R8Unorm` at every domain (see
    /// [`TextureFormat::is_color`]).
    intermediate_format: TextureFormat,
}

/// Blur below this sigma (in physical pixels) is a visual no-op: the separable
/// ladder would resolve to a near-identity single-tap resample, so a sub-pixel
/// blur is skipped and the layer composites its unblurred content directly. An
/// opaque layer asking for one stays inline entirely — it pays no offscreen pass
/// for an effect that would not survive the round trip.
const BLUR_MIN_SIGMA: f32 = 1.0;

/// The Gaussian tail is negligible past three standard deviations, so a full-
/// quality pass samples `ceil(3 * sigma)` taps on each side of center.
const BLUR_RADIUS_SIGMAS: f32 = 3.0;

/// The most taps one separable pass samples on each side of center. A blur whose
/// full-resolution radius would exceed this downsamples first, so the reduced-
/// resolution blur stays within this bound (a fixed per-pixel tap budget).
const BLUR_MAX_TAPS: u32 = 32;

/// One separable blur pass in a [`BlurPlan`]: a full-target draw that reads the
/// previous stage's texture and writes the next, sized `width`×`height`.
///
/// The `axis`/`sigma`/`radius` are expressed against the *source* being sampled
/// (source texels for `sigma`, a unit direction for `axis`), matching the
/// [`BlurInstance`] the headless raster and Metal shader both read. A downsample
/// step shrinks the target below the source; a blur step keeps the extent and
/// walks one axis. The source is the base offscreen texture for the first step
/// and the previous step's target thereafter.
///
/// `width`/`height` are the *used* extent: the tight sub-rect this rung writes
/// and the next samples. The pooled texture backing it may be larger (its size
/// class), which is why `axis` is a plain unit direction — the per-tap uv
/// step needs the *physical* source extent, known only once the planner has
/// assigned a texture, so the normalization happens at instance-build time.
#[derive(Debug, Clone, Copy, PartialEq)]
struct BlurStep {
    /// Used target extent in physical pixels.
    width: u32,
    height: u32,
    /// Unit direction this pass walks: `[1, 0]` horizontal, `[0, 1]` vertical,
    /// `[0, 0]` for a plain single-tap resample.
    axis: [f32; 2],
    /// Gaussian standard deviation in source texels (`0` for a plain resample).
    sigma: f32,
    /// Tap count on each side of center.
    radius: f32,
}

/// The separable Gaussian ladder for one blurred layer.
///
/// A plan is a pure function of the requested sigma and the source ROI extent
/// ([`blur_plan`]); it owns no GPU resources. An empty plan means the blur is a
/// no-op (sub-pixel sigma) and the layer composites its base texture unchanged.
/// Otherwise the renderer claims one scratch target per step, chains the draws
/// base → step0 → step1 → …, and repoints the layer's composite to sample the
/// final step's texture.
#[derive(Debug, Clone, PartialEq)]
struct BlurPlan {
    steps: Vec<BlurStep>,
}

impl BlurPlan {
    /// A no-op plan: no passes, composite samples the base texture directly.
    fn skip() -> Self {
        BlurPlan { steps: Vec::new() }
    }

    /// Whether this plan inserts any blur passes.
    fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }
}

/// Plan the separable Gaussian ladder for a `sigma`-pixel blur of a `src_w`×
/// `src_h` offscreen ROI. Pure: no allocation of GPU targets, only
/// the step descriptors the renderer realizes.
///
/// The tiers, cheapest first:
///
/// 1. **Skip** — `sigma <= `[`BLUR_MIN_SIGMA`]: a sub-pixel blur is a visual
///    no-op, so the plan is empty and the layer composites unblurred.
/// 2. **Two separable passes** — the full-resolution radius `ceil(3 * sigma)`
///    fits [`BLUR_MAX_TAPS`]: one horizontal then one vertical pass at the source
///    extent, each `2 * radius + 1` taps.
/// 3. **Downsample pyramid** — a larger radius would blow the tap budget, so the
///    source is halved (bilinearly, one separable resample per axis) by an
///    integer factor `d` chosen so the reduced-resolution radius `ceil(3 * sigma
///    / d)` fits the budget, then blurred horizontally and vertically at the
///    reduced extent. The composite upsamples by sampling the smaller texture
///    over the full ROI (linear filter), so the wide blur costs a bounded tap
///    count per pixel rather than growing without limit.
fn blur_plan(sigma: f32, src_w: u32, src_h: u32) -> BlurPlan {
    // A blur is planned only for a super-pixel sigma over a non-empty source.
    // Phrasing the guard as the positive "plans a blur" condition (rather than a
    // negated `>`) also skips a NaN sigma, since `NaN > floor` is false.
    let blurs = sigma > BLUR_MIN_SIGMA && src_w != 0 && src_h != 0;
    if !blurs {
        return BlurPlan::skip();
    }

    let full_radius = (BLUR_RADIUS_SIGMAS * sigma).ceil().max(1.0);

    // Tier 2: the full-resolution radius fits one pass's tap budget.
    if full_radius as u32 <= BLUR_MAX_TAPS {
        let step_h = BlurStep {
            width: src_w,
            height: src_h,
            axis: [1.0, 0.0],
            sigma,
            radius: full_radius,
        };
        let step_v = BlurStep {
            width: src_w,
            height: src_h,
            axis: [0.0, 1.0],
            sigma,
            radius: full_radius,
        };
        return BlurPlan {
            steps: vec![step_h, step_v],
        };
    }

    // Tier 3: downsample so the reduced-resolution radius fits the budget. The
    // smallest integer `d` with `ceil(3 * sigma / d) <= MAX_TAPS`.
    let mut d = 2u32;
    loop {
        let reduced = (BLUR_RADIUS_SIGMAS * sigma / d as f32).ceil().max(1.0);
        if reduced as u32 <= BLUR_MAX_TAPS {
            break;
        }
        d += 1;
    }
    let dst_w = (src_w / d).max(1);
    let dst_h = (src_h / d).max(1);
    let reduced_sigma = sigma / d as f32;
    let reduced_radius = (BLUR_RADIUS_SIGMAS * reduced_sigma).ceil().max(1.0);

    // Downsample each axis (bilinear resample, sigma 0 = a straight box of one
    // linear tap) into the reduced extent, then blur horizontally and vertically
    // at that extent. The downsample reads the base at full extent; the blurs
    // read the already-reduced texture, so their per-tap step is one reduced
    // texel (the `axis` normalization happens against that texture's extent).
    let down_h = BlurStep {
        width: dst_w,
        height: src_h,
        axis: [0.0, 0.0],
        sigma: 0.0,
        radius: 0.0,
    };
    let down_v = BlurStep {
        width: dst_w,
        height: dst_h,
        axis: [0.0, 0.0],
        sigma: 0.0,
        radius: 0.0,
    };
    let blur_h = BlurStep {
        width: dst_w,
        height: dst_h,
        axis: [1.0, 0.0],
        sigma: reduced_sigma,
        radius: reduced_radius,
    };
    let blur_v = BlurStep {
        width: dst_w,
        height: dst_h,
        axis: [0.0, 1.0],
        sigma: reduced_sigma,
        radius: reduced_radius,
    };
    BlurPlan {
        steps: vec![down_h, down_v, blur_h, blur_v],
    }
}

/// `quad` reading `noise` over a target holding the points of `roi` from its
/// top-left, `scale` texels a point.
fn noise_instance(
    quad: LayerFilterInstance,
    noise: &crate::layer_filter::Turbulence,
    roi: Rect,
    scale: f32,
) -> LayerFilterInstance {
    let [a, b, c, d, e, f] = noise.to_noise;
    let (frequency, stitch) = noise.stitched();
    let flags =
        u32::from(noise.fractal) | u32::from(stitch.is_some()) << 1 | u32::from(noise.srgb) << 2;
    LayerFilterInstance {
        octaves: noise.octaves.min(24),
        flags,
        // A texel `t` is the point `roi.xy + t / scale`.
        noise_x: [a / scale, c / scale, a * roi.x + c * roi.y + e],
        noise_y: [b / scale, d / scale, b * roi.x + d * roi.y + f],
        frequency,
        stitch: stitch.unwrap_or([0.0; 4]),
        ..quad
    }
}

/// One realized blur pass this frame: the transient target it samples, its
/// viewport, and the slot of its single [`BlurInstance`] in
/// [`Renderer::blur_scratch`]. Transient — rebuilt every frame in
/// `finalize_offscreen`, encoded from the compiled plan in [`Renderer::encode`].
///
/// The target it *writes* lives on its graph node, not here: the graph is
/// what lowers attachments and load ops. `source` is a *virtual* id — the concrete
/// texture and bind group are resolved from [`Renderer::transient`] after the
/// frame's assignment pass, so a rung's scratch texture can be recycled from an
/// earlier rung whose lifetime has ended.
struct BlurPass {
    source: TargetId,
    /// The *physical* extent of `target` — what the shader maps pixels to NDC
    /// against, which is the pooled texture's size class, not the used sub-rect.
    viewport: [f32; 2],
    instance: u32,
}

/// One realized color-transform pass this frame — the same shape as [`BlurPass`],
/// for the same reason: the target it writes lives on its graph node, `source` is
/// a virtual id resolved after the assignment pass, and `instance` slots into
/// [`Renderer::color_transform_scratch`].
///
/// Only a chain whose ops could not all fuse mints these, one per op beyond the
/// last. A fully-fused chain mints none — its single op rides the layer's
/// composite draw.
struct ColorPass {
    source: TargetId,
    /// The *physical* extent of the written target (see [`BlurPass::viewport`]).
    viewport: [f32; 2],
    instance: u32,
}

/// One realized layer-filter pass this frame: a [`LayerFilter`] stage of a
/// layer, or a color op's lookup, reading `source` and the filter's own
/// `table` (the source itself for a morphology). Its bind group pairs the two
/// once the transient targets have their textures.
///
/// [`LayerFilter`]: crate::layer_filter::LayerFilter
struct FilterPass {
    source: TargetId,
    table: Option<TextureId>,
    /// The *physical* extent of the written target (see [`BlurPass::viewport`]).
    viewport: [f32; 2],
    instance: u32,
    bind_group: Option<BindGroupId>,
}

/// One frosted material surface's parameters, as resolved during the frame's
/// primitive walk. Held per frame on the renderer rather than inline in
/// [`StoreRef::MaterialComposite`]: the composite is a derived draw, and a
/// paint-order entry is visited for every primitive, so it carries an index.
#[derive(Debug, Clone, Copy, PartialEq)]
struct MaterialRecord {
    /// The surface rect in world space — both the composited quad and the
    /// rounded-mask geometry the fragment evaluates its SDF against.
    rect: Rect,
    /// Per-corner radii, already normalized against the rect
    /// (`[top_left, top_right, bottom_right, bottom_left]`).
    radius: [f32; 4],
    /// The [`CornerShape`](crate::CornerShape) parameter of its corners and
    /// of every shape melted into it.
    shape: f32,
    /// The fused color op applied to the blurred backdrop — the color chain's
    /// 4×5 matrix plus optional gamma, reused verbatim.
    op: ColorOp,
    /// Grain amplitude in unit color, `0.0` for none.
    noise: f32,
    /// Surface opacity, group-opacity fold already applied.
    opacity: f32,
    lens: crate::primitive::Lens,
    glint: crate::primitive::Glint,
    luminosity: crate::primitive::Luminosity,
    adaptive_tint: Option<crate::primitive::Rgba>,
    glow: Option<crate::primitive::Glow>,
    merged: Option<crate::primitive::GlassUnion>,
    /// The capture it samples.
    capture: u32,
    /// What of it shows: its rect cut by its clip.
    seen: Rect,
    /// The paint-order index past its composite and its ring: what is
    /// recorded from there on lies over it.
    after: u32,
}

impl MaterialRecord {
    /// Folds into `key` everything the surface draws by beyond its backdrop.
    fn key(&self, key: crate::damage::Key) -> crate::damage::Key {
        let mut key = key.rect(self.rect).f32s(&self.radius).f32s(&[
            self.shape,
            self.op.gamma,
            self.noise,
            self.opacity,
        ]);
        for row in &self.op.matrix.rows {
            key = key.f32s(row);
        }
        let (lens, glint, lum) = (self.lens, self.glint, self.luminosity);
        key = key.f32s(&[
            lens.refraction,
            lens.bevel,
            lens.dispersion,
            glint.strength,
            glint.light,
            glint.width,
            lum.amount,
            lum.luminance,
        ]);
        if let Some(t) = self.adaptive_tint {
            key = key.f32s(&[t.r, t.g, t.b, t.a]);
        }
        if let Some(g) = self.glow {
            key = key.f32s(&[g.at.x, g.at.y, g.radius, g.strength]);
        }
        if let Some(m) = self.merged {
            key = key.word(u64::from(m.count)).f32s(&[m.spacing]);
            for (rect, radius) in &m.shapes[..usize::from(m.count)] {
                key = key.rect(*rect).f32s(&[*radius]);
            }
        }
        key
    }
}

/// An ink layer's ink and where it reads what lies behind it: the capture
/// its pass's `blend` names, a snapshot of its own or the capture of the
/// glass it lies on.
#[derive(Debug, Clone, Copy, PartialEq)]
struct InkSource {
    ink: Ink,
    /// The [`MaterialRecord`] of the glass it lies on, whose capture holds
    /// the backdrop the glass shows; `None` for a snapshot of its own.
    glass: Option<u32>,
}

/// Lay a [`MaterialRecord`] out as GPU instance data over `rect` (target space)
/// sampling `uv` (normalized against the capture's physical extent).
///
/// The fused op's color rows ride as they are; its alpha row, the identity
/// every color effect keeps, gives only its scale, folded into the opacity.
fn material_instance(
    record: MaterialRecord,
    rect_pos: [f32; 2],
    rect_size: [f32; 2],
    uv_pos: [f32; 2],
    uv_size: [f32; 2],
) -> MaterialInstance {
    let r = record.op.matrix.rows;
    let row = |i: usize| [r[i][0], r[i][1], r[i][2], r[i][4]];
    // The bevel reaches at most a quarter of the shorter side in, and the
    // edge's shift never passes the middle.
    let half_minor = rect_size[0].min(rect_size[1]) * 0.5;
    let lens = record.lens;
    let bevel = lens.bevel.max(0.0).min(half_minor * 0.5);
    let refraction = lens.refraction.max(0.0).min(half_minor);
    let glint = record.glint;
    let (sin, cos) = glint.light.sin_cos();
    // From the surface's space to the instance's.
    let shift = [rect_pos[0] - record.rect.x, rect_pos[1] - record.rect.y];
    // A melted shape as 16-bit fractions of the rect, two to a word.
    let unit = |v: f32, of: f32| match of > 0.0 {
        true => ((v / of).clamp(0.0, 1.0) * 65535.0).round() as u32,
        false => 0,
    };
    let pair = |a: f32, b: f32, of: [f32; 2]| unit(a, of[0]) | unit(b, of[1]) << 16;
    let shape = |i: usize| match record.merged {
        Some(m) if i < usize::from(m.count) => {
            let s = m.shapes[i].0;
            let at = [s.x + shift[0] - rect_pos[0], s.y + shift[1] - rect_pos[1]];
            [pair(at[0], at[1], rect_size), pair(s.w, s.h, rect_size)]
        }
        _ => [0; 2],
    };
    let [s0, s1, s2, s3] = std::array::from_fn(shape);
    let radius = match record.merged {
        Some(m) => std::array::from_fn(|i| m.shapes[i].1.max(0.0)),
        None => record.radius,
    };
    MaterialInstance {
        rect: [rect_pos[0], rect_pos[1], rect_size[0], rect_size[1]],
        uv: [uv_pos[0], uv_pos[1], uv_size[0], uv_size[1]],
        red: row(0),
        green: row(1),
        blue: row(2),
        radius,
        lens: [
            refraction,
            bevel,
            lens.dispersion.clamp(0.0, 1.0),
            record.op.gamma,
        ],
        glint: [
            sin,
            -cos,
            glint.strength.clamp(0.0, 1.0),
            glint.width.max(0.0),
        ],
        tone: [
            record.luminosity.amount.clamp(0.0, 1.0),
            record.luminosity.luminance.clamp(0.0, 1.0),
            record.noise,
            record.opacity * r[3][3],
        ],
        adapt: record
            .adaptive_tint
            .map_or([0.0; 4], |t| [t.r, t.g, t.b, t.a.clamp(0.0, 1.0)]),
        glow: record.glow.map_or([0.0; 4], |g| {
            [
                g.at.x + shift[0],
                g.at.y + shift[1],
                g.radius.max(1.0),
                g.strength.clamp(0.0, 1.0),
            ]
        }),
        shapes01: [s0[0], s0[1], s1[0], s1[1]],
        shapes23: [s2[0], s2[1], s3[0], s3[1]],
        outline: [record.shape, record.merged.map_or(0.0, |m| m.spacing)],
    }
}

/// Lay a fused [`ColorOp`] out as GPU instance data over `rect` (target space)
/// sampling `uv` (normalized against the source's physical extent).
///
/// The op's 4×5 matrix splits into four row vectors and the fifth (offset) column,
/// because that is the shape the shader consumes: four dot products plus an add.
fn color_transform_instance(
    op: ColorOp,
    rect_pos: [f32; 2],
    rect_size: [f32; 2],
    uv_pos: [f32; 2],
    uv_size: [f32; 2],
) -> ColorTransformInstance {
    let r = op.matrix.rows;
    let row = |i: usize| [r[i][0], r[i][1], r[i][2], r[i][3]];
    ColorTransformInstance {
        rect_pos,
        rect_size,
        uv_pos,
        uv_size,
        row0: row(0),
        row1: row(1),
        row2: row(2),
        row3: row(3),
        offset: [r[0][4], r[1][4], r[2][4], r[3][4]],
        gamma: op.gamma,
    }
}

/// `entry`'s program in `lang`, the language the backend reads. Only the
/// languages `B` may read are printed here, so a build links the printers
/// of its backend's languages alone, and a software-raster build none.
pub(crate) fn builtin_code<B: GpuBackend>(
    entry: &PipelineEntry,
    lang: viso_gpu::ShaderLang,
) -> viso_gpu::ShaderCode {
    use viso_gpu::ShaderLang::{Glsl, Hlsl, Msl, SpirV, Wgsl};
    if const { Msl.among(B::SHADER_LANGS) } && lang == Msl {
        return entry.code(Msl);
    }
    if const { Wgsl.among(B::SHADER_LANGS) } && lang == Wgsl {
        return entry.code(Wgsl);
    }
    if const { Hlsl.among(B::SHADER_LANGS) } && lang == Hlsl {
        return entry.code(Hlsl);
    }
    if const { SpirV.among(B::SHADER_LANGS) } && lang == SpirV {
        return entry.code(SpirV);
    }
    if const { Glsl.among(B::SHADER_LANGS) } && lang == Glsl {
        return entry.code(Glsl);
    }
    viso_gpu::ShaderCode::None
}

impl Renderer {
    /// Create a renderer for a surface of `surface_format` in the ordinary SDR
    /// sRGB color space, registering the built-in pipelines and a shared
    /// linear-clamp sampler.
    ///
    /// `surface_format` is the color-attachment format the pipelines target. For
    /// a wide-gamut or HDR target use
    /// [`for_surface`](Self::for_surface), which asks the backend for both the
    /// format and the space rather than assuming either.
    pub fn new<B: GpuBackend>(backend: &mut B, surface_format: TextureFormat) -> Self {
        Self::for_target(backend, surface_format, ColorSpace::Srgb, None)
    }

    /// The edge of the first clip/mask page, in texels (128 unless set): each
    /// later page is twice the last, up to 2048. A larger first page keeps a
    /// mask-heavy scene on fewer textures; a smaller one costs a board less.
    pub fn set_first_mask_page(&mut self, edge: u32) {
        self.mask_cache.set_min_edge(edge);
    }

    /// Create a renderer for `surface`, taking both its color-attachment format
    /// and its color space from the backend.
    ///
    /// This is the constructor a real window uses: it cannot disagree with the
    /// surface it draws into, and it is the only way an extended-range target
    /// gets extended-range intermediates (see
    /// [`intermediate_format`](Self::intermediate_format)).
    ///
    /// A surface whose format cannot encode sRGB (a GLES window without an sRGB
    /// colorspace, a 16-bit panel a device draws) is drawn in its sRGB format
    /// and encoded into it by a last pass.
    pub fn for_surface<B: GpuBackend>(backend: &mut B, surface: SurfaceId) -> Self {
        let format = backend.surface_format(surface);
        let space = backend.surface_color_space(surface);
        let caps = backend.caps();
        let (packed, keeps) = (caps.encodes_packed, caps.keeps_frames);
        let white = backend.surface_white(surface);
        let working = output::Working::for_surface(format, space, packed, keeps, white);
        Self::for_target(backend, format, space, working)
    }

    /// The shared body of both constructors: build every pipeline against
    /// `working`, or `surface_format` without one, and plan the intermediates
    /// for `color_space`'s domain.
    fn for_target<B: GpuBackend>(
        backend: &mut B,
        surface_format: TextureFormat,
        color_space: ColorSpace,
        working: Option<output::Working>,
    ) -> Self {
        let target_format = working.map_or(surface_format, |w| w.format);
        // Every standard pipeline is created from its frozen manifest entry, not
        // from caller-assembled source. This is the device-init prewarm:
        // the fixed set is materialized once, so no draw ever triggers a runtime
        // shader compile.
        let manifest = standard_manifest();
        let lang = backend.shader_lang();
        let desc = |entry: &PipelineEntry, label: &'static str| PipelineDesc {
            label,
            builtin: entry.builtin,
            variant: entry.variant.packed(),
            code: builtin_code::<B>(entry, lang),
            vertex_entry: entry.vertex_entry,
            fragment_entry: entry.fragment_entry,
            color_format: target_format,
            depth: None,
            cull: viso_gpu::CullMode::None,
            // The blend state belongs to the family, not to this call site: every
            // family composites premultiplied source-over except the isolated
            // advanced blend, whose fragment returns the finished composite.
            blend: entry.blend,
            instance_schema: entry.schema,
        };
        let entry = |family| {
            manifest
                .entry(family)
                .expect("standard manifest populates every built-in family")
        };

        let quad_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::SolidRect), "quad"),
                &QuadInstance::LAYOUT,
            )
            .expect("QuadInstance layout matches the quad shader schema");
        let clear_pipeline = backend
            .create_pipeline(
                &PipelineDesc {
                    blend: viso_gpu::BlendMode::Replace,
                    ..desc(entry(PipelineFamily::SolidRect), "damage-clear")
                },
                &QuadInstance::LAYOUT,
            )
            .expect("QuadInstance layout matches the quad shader schema");
        let quad_depth =
            // Metal's alone: no other backend links its programs.
            (matches!(B::SHADER_LANG, viso_gpu::ShaderLang::Msl)
                && backend.caps().depth_2d
                && lang == viso_gpu::ShaderLang::Msl)
                .then(|| {
                let quad = entry(PipelineFamily::SolidRect);
                let mut make = |label, code, blend, write, variant| {
                    let desc = desc(quad, label);
                    backend
                        .create_pipeline(
                            &PipelineDesc {
                                variant: desc.variant | variant,
                                code: viso_gpu::ShaderCode::Msl(code),
                                blend,
                                depth: Some(viso_gpu::DepthState {
                                    format: TextureFormat::Depth32Float,
                                    compare: viso_gpu::CompareFunction::Less,
                                    write,
                                }),
                                ..desc
                            },
                            &QuadInstance::LAYOUT,
                        )
                        .expect("QuadInstance layout matches the quad shader schema")
                };
                QuadDepth {
                    core: make(
                        "quad-core",
                        viso_shader::msl::QUAD_CORE_MSL(),
                        viso_gpu::BlendMode::Replace,
                        true,
                        0,
                    ),
                    octagon: make(
                        "quad-octagon-core",
                        viso_shader::msl::QUAD_OCTAGON_CORE_MSL(),
                        viso_gpu::BlendMode::Replace,
                        true,
                        viso_gpu::OCTAGON_VARIANT,
                    ),
                    edge: make(
                        "quad-edge",
                        viso_shader::msl::QUAD_EDGE_MSL(),
                        quad.blend,
                        false,
                        0,
                    ),
                }
            });

        let analytic_rrect_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::AnalyticRRect), "analytic-rrect"),
                &AnalyticRRectInstance::LAYOUT,
            )
            .expect("AnalyticRRectInstance layout matches the analytic-rrect shader schema");

        let analytic_ellipse_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::AnalyticEllipse), "analytic-ellipse"),
                &AnalyticEllipseInstance::LAYOUT,
            )
            .expect("AnalyticEllipseInstance layout matches the analytic-ellipse shader schema");

        let analytic_capsule_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::AnalyticCapsule), "analytic-capsule"),
                &AnalyticCapsuleInstance::LAYOUT,
            )
            .expect("AnalyticCapsuleInstance layout matches the analytic-capsule shader schema");

        let analytic_line_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::AnalyticLine), "analytic-line"),
                &AnalyticLineInstance::LAYOUT,
            )
            .expect("AnalyticLineInstance layout matches the analytic-line shader schema");

        let image_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::Image), "image"),
                &ImageInstance::LAYOUT,
            )
            .expect("ImageInstance layout matches the image shader schema");
        // Where the backend makes texture tables, images draw through them:
        // the image program reading its texture out of one.
        let texture_tables = texture_table::TextureTables::new(
            (backend.caps().bindless_texture_slots > 0)
                .then(|| viso_shader::texture_table_image_code(lang))
                .flatten()
                .and_then(|code| {
                    backend
                        .create_pipeline(
                            &PipelineDesc {
                                code,
                                ..desc(entry(PipelineFamily::Image), "image-table")
                            },
                            &ImageInstance::LAYOUT,
                        )
                        .ok()
                }),
        );
        let erase_pipeline = backend
            .create_pipeline(
                &PipelineDesc {
                    blend: viso_gpu::BlendMode::DestinationOut,
                    ..desc(entry(PipelineFamily::Image), "erase")
                },
                &ImageInstance::LAYOUT,
            )
            .expect("ImageInstance layout matches the image shader schema");
        let keep_pipeline = backend
            .create_pipeline(
                &PipelineDesc {
                    blend: viso_gpu::BlendMode::DestinationIn,
                    ..desc(entry(PipelineFamily::Image), "keep")
                },
                &ImageInstance::LAYOUT,
            )
            .expect("ImageInstance layout matches the image shader schema");

        let glyph_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::MaskComposite), "glyph"),
                &GlyphInstance::LAYOUT,
            )
            .expect("GlyphInstance layout matches the glyph shader schema");

        let mesh_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::PathFill), "mesh"),
                &MeshVertex::LAYOUT,
            )
            .expect("MeshVertex layout matches the mesh shader schema");

        let line_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::LineMesh), "lines"),
                &LineVertex::LAYOUT,
            )
            .expect("LineVertex layout matches the line shader schema");

        let paint_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::PaintMesh), "paint-mesh"),
                &PaintVertex::LAYOUT,
            )
            .expect("PaintVertex layout matches the paint-mesh shader schema");

        let gradient_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::Gradient), "gradient"),
                &GradientInstance::LAYOUT,
            )
            .expect("GradientInstance layout matches the gradient shader schema");

        let analytic_shadow_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::AnalyticShadow), "analytic-shadow"),
                &ShadowInstance::LAYOUT,
            )
            .expect("ShadowInstance layout matches the analytic-shadow shader schema");

        let blur_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::ContentBlur), "blur"),
                &BlurInstance::LAYOUT,
            )
            .expect("BlurInstance layout matches the blur shader schema");

        let color_transform_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::ColorTransform), "color-transform"),
                &ColorTransformInstance::LAYOUT,
            )
            .expect("ColorTransformInstance layout matches the color-transform shader schema");

        let advanced_blend_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::AdvancedBlend), "advanced-blend"),
                &AdvancedBlendInstance::LAYOUT,
            )
            .expect("AdvancedBlendInstance layout matches the advanced-blend shader schema");
        // Ink reads what lies behind it from a capture and draws over it.
        let ink_pipeline = backend
            .create_pipeline(
                &PipelineDesc {
                    blend: viso_gpu::BlendMode::PremultipliedOver,
                    ..desc(entry(PipelineFamily::AdvancedBlend), "ink")
                },
                &AdvancedBlendInstance::LAYOUT,
            )
            .expect("AdvancedBlendInstance layout matches the advanced-blend shader schema");

        let projected_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::Projected), "projected"),
                &ProjectedInstance::LAYOUT,
            )
            .expect("ProjectedInstance layout matches the projected shader schema");

        let material_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::MaterialComposite), "material"),
                &MaterialInstance::LAYOUT,
            )
            .expect("MaterialInstance layout matches the material shader schema");

        // Created last on purpose: `PipelineId`s are handed out sequentially, and
        // the goldens pin the ids the earlier families already hold.
        let mtsdf_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::ScalableText), "mtsdf"),
                &GlyphInstance::LAYOUT,
            )
            .expect("GlyphInstance layout matches the mtsdf shader schema");
        let curves_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::CurveText), "glyph-curves"),
                &GlyphInstance::LAYOUT,
            )
            .expect("GlyphInstance layout matches the curve shader schema");
        let layer_filter_pipeline = backend
            .create_pipeline(
                &desc(entry(PipelineFamily::LayerFilter), "layer-filter"),
                &LayerFilterInstance::LAYOUT,
            )
            .expect("LayerFilterInstance layout matches the layer-filter shader schema");

        // The 1D gradient LUT atlas is renderer-internal: baked from stops at
        // lowering, uploaded into this texture before the pass. Unlike image and
        // glyph textures (caller-owned), the renderer creates and owns it here.
        let lut_texture = backend.create_texture(&TextureDesc {
            width: LUT_WIDTH,
            height: GRADIENT_LUT_ROWS,
            format: GradientLutAtlas::format_for(color_space.domain()),
            render_target: false,
            label: "gradient-lut",
        });

        let default_sampler_desc = SamplerDesc::LINEAR_CLAMP;
        let sampler = backend.create_sampler(&default_sampler_desc);
        // Seed the image sampler cache with the default so a default-sampler
        // image draw reuses this one device sampler instead of creating another.
        let sampler_cache = SamplerCache {
            entries: vec![(default_sampler_desc, sampler)],
        };

        Self {
            quad_pipeline,
            clear_pipeline,
            quad_depth,
            present: present::Presenter::default(),
            partial_scratch: Vec::new(),
            analytic_rrect_pipeline,
            analytic_ellipse_pipeline,
            analytic_capsule_pipeline,
            analytic_line_pipeline,
            image_pipeline,
            erase_pipeline,
            keep_pipeline,
            glyph_pipeline,
            mtsdf_pipeline,
            curves_pipeline,
            gradient_pipeline,
            analytic_shadow_pipeline,
            blur_pipeline,
            color_transform_pipeline,
            advanced_blend_pipeline,
            ink_pipeline,
            projected_pipeline,
            material_pipeline,
            layer_filter_pipeline,
            sampler,
            sampler_cache,
            quad_pool: FamilyPool::new(BufferUsage::INSTANCE, "quad-instances"),
            analytic_rrect_pool: FamilyPool::new(BufferUsage::INSTANCE, "analytic-rrect-instances"),
            analytic_ellipse_pool: FamilyPool::new(
                BufferUsage::INSTANCE,
                "analytic-ellipse-instances",
            ),
            analytic_capsule_pool: FamilyPool::new(
                BufferUsage::INSTANCE,
                "analytic-capsule-instances",
            ),
            analytic_line_pool: FamilyPool::new(BufferUsage::INSTANCE, "analytic-line-instances"),
            image_pool: FamilyPool::new(BufferUsage::INSTANCE, "image-instances"),
            glyph_pool: FamilyPool::new(BufferUsage::INSTANCE, "glyph-instances"),
            gradient_pool: InstancePool::new(BufferUsage::INSTANCE, "gradient-instances"),
            analytic_shadow_pool: FamilyPool::new(
                BufferUsage::INSTANCE,
                "analytic-shadow-instances",
            ),
            blur_pool: InstancePool::new(BufferUsage::INSTANCE, "blur-instances"),
            color_transform_pool: InstancePool::new(
                BufferUsage::INSTANCE,
                "color-transform-instances",
            ),
            advanced_blend_pool: InstancePool::new(
                BufferUsage::INSTANCE,
                "advanced-blend-instances",
            ),
            projected_pool: InstancePool::new(BufferUsage::INSTANCE, "projected-instances"),
            material_pool: InstancePool::new(BufferUsage::INSTANCE, "material-instances"),
            layer_filter_pool: InstancePool::new(BufferUsage::INSTANCE, "layer-filter-instances"),
            gradient_lut: GradientLutAtlas::new(
                GRADIENT_LUT_ROWS,
                lut_texture,
                GradientLutAtlas::format_for(color_space.domain()),
            ),
            mask_cache: MaskCache::new(MASK_PAGE_MIN, MASK_PAGE_MAX),
            mask_pages: MaskPages::default(),
            mask_builds_this_frame: 0,
            painted_strokes: std::collections::HashMap::new(),
            mesh_pipeline,
            meshes: ResidentMeshes::new(),
            line_pipeline,
            line_meshes: ResidentMeshes::lines(),
            paint_pipeline,
            paint_meshes: ResidentMeshes::painted(),
            painted_part: crate::primitive::Path {
                cmds: Vec::new(),
                fill: None,
                stroke: None,
                shadow: None,
                paint: crate::primitive::PathPaint::default(),
            },
            texture_bindings: TextureBindings::default(),
            texture_tables,
            blend_bindings: Vec::with_capacity(4),
            blend_isolations: 0,
            layer_plans: Vec::new(),
            layers: Vec::new(),
            marks: Vec::new(),
            root_context: EmitContext {
                clip: None,
                offscreen: None,
                origin: [0.0, 0.0],
                space: Space::STATIC,
                fold: 1.0,
            },
            spliced: Vec::new(),
            spliced_runs: Vec::new(),
            spliced_meshes: (Vec::new(), Vec::new()),
            lowering: splice::Lowering::default(),
            layers_planned: 0,
            layers_eliminated: 0,
            opacity_folds: 0,
            backdrop_dirty_rois: 0,
            backdrop_dependencies: Vec::new(),
            pass_revisions: Vec::new(),
            captures_drawn: Vec::new(),
            capture_reuse: Vec::new(),
            layers_held: Vec::new(),
            repin: false,
            targets_assigned: false,
            layer_reuse: Vec::new(),
            kept_textures: Vec::new(),
            quad_scratch: LoweredArray::with_capacity(256),
            analytic_rrect_scratch: LoweredArray::with_capacity(256),
            analytic_ellipse_scratch: LoweredArray::with_capacity(256),
            analytic_capsule_scratch: LoweredArray::with_capacity(256),
            analytic_line_scratch: LoweredArray::with_capacity(256),
            image_scratch: LoweredArray::with_capacity(64),
            glyph_scratch: LoweredArray::with_capacity(256),
            gradient_scratch: Vec::with_capacity(64),
            programs: ProgramTable::new(backend.caps().program_instance_align),
            coverage_paths: backend.caps().coverage_paths,
            path_jobs: 0,
            program_compiles: 0,
            lang,
            analytic_shadow_scratch: LoweredArray::with_capacity(256),
            blur_scratch: Vec::with_capacity(8),
            color_transform_scratch: Vec::with_capacity(8),
            advanced_blend_scratch: Vec::with_capacity(4),
            projected_scratch: Vec::new(),
            material_scratch: Vec::with_capacity(8),
            layer_filter_scratch: Vec::new(),
            material_records: Vec::with_capacity(8),
            native_material_regions: Vec::new(),
            segments: Vec::with_capacity(8),
            draws: Vec::with_capacity(8),
            plan_chunks: Vec::new(),
            plan_stale: false,
            stale_keys: None,
            lazy_frame: false,
            plan_scratch: Vec::new(),
            replanned: Vec::new(),
            plan_of: Vec::new(),
            plan_runs: Vec::new(),
            plan_out: Vec::new(),
            plan_covers: Covers::default(),
            mesh_gradients: Default::default(),
            borders: Default::default(),
            segment_entries: Vec::new(),
            piece_entry: None,
            pieces: Vec::new(),
            holes: 0,
            fragments: 0,
            lowered: Vec::new(),
            stream_len: 0,
            edits: Vec::new(),
            edit_slots: Vec::new(),
            rewrites: Vec::new(),
            layer_stack: Vec::with_capacity(8),
            transforms: Transforms::default(),
            offscreen_passes: Vec::with_capacity(4),
            layer_programs: Vec::new(),

            blur_passes: Vec::with_capacity(4),
            color_passes: Vec::with_capacity(2),
            color_ops: Vec::with_capacity(4),
            layer_filters: Vec::new(),
            filter_passes: Vec::new(),
            backdrop_captures: Vec::with_capacity(2),
            backdrop_reads: Vec::with_capacity(4),
            transient: TransientTargets::new(),
            graph: RenderGraph::new(),
            commands: Vec::with_capacity(8),
            passes: Vec::with_capacity(4),
            dispatches: Vec::new(),
            scene: Scene::new(),
            scene3d: None,
            backend: std::any::TypeId::of::<B>(),
            scene_budget: None,
            scene_settled: false,
            gpu_upload_bytes: 0,
            extended: false,
            lights: Vec::new(),
            headroom: 1.0,
            color_peak: 1.0,
            uploaded_ranges: 0,
            surface_size: [Rect::INFINITE.w, Rect::INFINITE.h],
            scale: 1.0,
            stream_stale: false,
            surface_format,
            target_format,
            output: working.map(|working| {
                output::OutputEncode::new(backend, surface_format, working, sampler)
            }),
            keep_frame: false,
            color_space,
            intermediate_format: if target_format.has_alpha() {
                target_format
            } else {
                TextureFormat::Bgra8UnormSrgb
            },
            culled_this_frame: 0,
            program_draws_dropped: 0,
        }
    }

    /// Report the surface size in physical pixels `[width, height]` and the
    /// device `scale`, physical pixels per logical point. Primitives, clips
    /// and the viewport handed to [`submit`](Self::submit) are in logical
    /// points; scissors and every offscreen target are physical. The logical
    /// surface is the outer clamp for every offscreen ROI. Call before
    /// [`upload`](Self::upload); until then ROIs clamp only to content and
    /// clip, at scale 1.
    pub fn set_surface_size(&mut self, size: [f32; 2], scale: f32) {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let logical = [size[0] / scale, size[1] / scale];
        if scale != self.scale || logical != self.surface_size {
            self.stream_stale = true;
        }
        self.scale = scale;
        self.surface_size = logical;
    }

    /// Installs `pipeline`, a brush-profile program laid out by `layout` and
    /// built for this renderer's [`target_format`](Self::target_format)
    /// with premultiplied source-over blending, in `slot`, where a
    /// [`ShaderDraw`](crate::ShaderDraw) names it. A program already in the
    /// slot is replaced and its pipeline destroyed once in-flight frames are
    /// done with it. Call between frames.
    ///
    /// # Errors
    ///
    /// A slot past [`BatchKey::PROGRAM_SLOTS`], or a layout a draw cannot
    /// carry; the slot is left as it was and `pipeline` stays the caller's.
    pub fn set_program<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        slot: ProgramSlot,
        pipeline: PipelineId,
        layout: BrushLayout,
    ) -> Result<(), ProgramError> {
        let samplers = self.program_samplers(backend, &layout);
        self.programs.set(backend, slot, pipeline, layout, samplers)
    }

    /// The samplers a program laid out by `layout` samples through,
    /// interned per descriptor.
    fn program_samplers<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        layout: &BrushLayout,
    ) -> Vec<SamplerId> {
        layout
            .samplers
            .iter()
            .map(|desc| self.sampler_cache.intern(backend, *desc))
            .collect()
    }

    /// Installs `code`, a brush-profile program laid out by `layout`, in
    /// `slot` as [`set_program`](Self::set_program) does, drawing with the
    /// pipeline of the same code when the renderer holds one and compiling it
    /// on the calling thread otherwise. A caller that compiles off the render
    /// thread hands the program over first with
    /// [`adopt_program`](Self::adopt_program).
    ///
    /// # Errors
    ///
    /// The compiler's or the driver's message, or what `set_program` refuses.
    pub fn install_program<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        slot: ProgramSlot,
        label: &str,
        code: &ProgramCode,
        layout: BrushLayout,
    ) -> Result<(), ProgramError> {
        let abi = layout.abi();
        let pipeline = match self.programs.cached(code, abi) {
            Some(pipeline) => pipeline,
            None => {
                let compiled = backend
                    .program_compiler()
                    .compile(&self.program_desc(label, code, &layout))
                    .map_err(ProgramError::Compile)?;
                self.program_compiles += 1;
                let pipeline = backend.install_program(compiled);
                self.programs.adopt(backend, pipeline, code, abi);
                pipeline
            }
        };
        let samplers = self.program_samplers(backend, &layout);
        self.programs.set(backend, slot, pipeline, layout, samplers)
    }

    /// Whether the renderer holds a pipeline of `program`'s code in the
    /// backend's language, which installing it draws with.
    pub fn holds_program(&self, program: &BrushProgram) -> bool {
        program
            .code_for(self.lang)
            .is_some_and(|code| self.programs.cached(code, program.layout.abi()).is_some())
    }

    /// Keeps `compiled`, `program` built off the render thread from its code
    /// in the backend's language with [`program_desc`](Self::program_desc),
    /// for the slots that install the program; when a pipeline of the same
    /// code is held already, `compiled` is dropped uninstalled. Call between
    /// frames.
    pub fn adopt_program<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        program: &BrushProgram,
        compiled: ProgramOf<B>,
    ) {
        let abi = program.layout.abi();
        if let Some(code) = program.code_for(backend.shader_lang())
            && self.programs.cached(code, abi).is_none()
        {
            let pipeline = backend.install_program(compiled);
            self.programs.adopt(backend, pipeline, code, abi);
        }
    }

    /// The programs this renderer compiled itself since it was created; one
    /// adopted or found by its code is not counted.
    pub fn program_compiles(&self) -> u64 {
        self.program_compiles
    }

    /// Installs `program` in `slot` from its code in the backend's language,
    /// as [`install_program`](Self::install_program) does.
    ///
    /// # Errors
    ///
    /// No code in the backend's language, or what `install_program` refuses.
    pub fn install_brush<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        slot: ProgramSlot,
        program: &BrushProgram,
    ) -> Result<(), ProgramError> {
        let lang = backend.shader_lang();
        let code = program.code_for(lang).ok_or(ProgramError::NoCode(lang))?;
        self.install_program(backend, slot, &program.name, code, program.layout.clone())
    }

    /// What a backend builds a program of this renderer from: `code` laid out
    /// by `layout`, drawn into the surface format, premultiplied source-over.
    pub fn program_desc<'a>(
        &self,
        label: &'a str,
        code: &'a ProgramCode,
        layout: &BrushLayout,
    ) -> ProgramDesc<'a> {
        crate::program::desc(label, code, layout, self.target_format)
    }

    /// Empties `slot`, destroying its program's pipeline and buffer once
    /// in-flight frames are done with them; a draw naming it then paints
    /// nothing. Whether it held a program. Call between frames.
    pub fn release_program<B: GpuBackend>(&mut self, backend: &mut B, slot: ProgramSlot) -> bool {
        let released = self.programs.release(backend, slot);
        if released {
            self.segments.retain(|seg| seg.kind.program() != Some(slot));
            self.segment_entries.clear();
            self.plan_draws();
        }
        released
    }

    /// Sets the clock user programs read, the seconds since the window
    /// opened, for the frames submitted from now on. A frame that only moves
    /// it uploads nothing and redraws what reads it.
    pub fn set_time(&mut self, seconds: f32) {
        if self.programs.set_time(seconds) && self.programs.clock_instances() > 0 {
            self.clock_moved();
        }
    }

    /// Whether the frame last uploaded draws a program reading `time`, so
    /// the next frame differs with nothing else changing: a box culled,
    /// clipped away or not painted does not count.
    pub fn reads_time(&self) -> bool {
        self.programs.clock_instances() > 0
    }

    /// The pipeline installed in `slot`.
    pub fn program_pipeline(&self, slot: ProgramSlot) -> Option<PipelineId> {
        self.programs.get(slot).map(|(pipeline, _)| pipeline)
    }

    /// The format of the surface this renderer presents to.
    pub fn surface_format(&self) -> TextureFormat {
        self.surface_format
    }

    /// The color-attachment format every pipeline is created against, a
    /// program's included: the surface's, or the sRGB format a surface that
    /// cannot encode is drawn in before its last pass encodes it.
    pub fn target_format(&self) -> TextureFormat {
        self.target_format
    }

    /// Whether the last upload drew a color an sRGB surface cannot show (see
    /// [`Primitive::extends_range`]): a window then asks its backend for an
    /// extended-range surface, and may let it go once its frames no longer
    /// do.
    pub fn wants_extended_range(&self) -> bool {
        self.extended
    }

    /// Records that `texture`'s texels reach past sRGB, `peak` the brightest
    /// its straight channels reach relative to SDR white (`1` for a wide
    /// gamut alone, above it for HDR highlights); `None` forgets it. An image
    /// drawing such a texture asks for an extended surface, and a peak past
    /// what the display shows is rolled off into it. Kept until the texture
    /// is released.
    pub fn set_texture_light(&mut self, texture: TextureId, peak: Option<f32>) {
        self.lights.retain(|(t, _)| *t != texture);
        if let Some(peak) = peak {
            self.lights.push((texture, peak.max(1.0)));
        }
    }

    /// The textures [`set_texture_light`](Self::set_texture_light) recorded,
    /// for a renderer built in this one's place to keep.
    pub fn texture_lights(&self) -> &[(TextureId, f32)] {
        &self.lights
    }

    /// The brightest the last upload drew, relative to SDR white: its
    /// colors and the textures it may draw; `1` where nothing passes SDR
    /// white. Past `1`, what it shows follows the display's headroom.
    pub fn light_peak(&self) -> f32 {
        self.lights
            .iter()
            .map(|&(_, p)| p)
            .fold(self.color_peak, f32::max)
    }

    /// Sets how far above SDR white the display shows (`1` for SDR, more on
    /// an HDR or EDR display), which an HDR texture's highlights are rolled
    /// off into, and a color's light past it scaled down to, while the
    /// surface is extended. Returns whether that changes what a drawn
    /// texture or color shows: the next frame then uploads its primitives
    /// whole again, and the caller draws one.
    pub fn set_headroom(&mut self, headroom: f32) -> bool {
        let headroom = headroom.max(1.0);
        if (headroom - self.headroom).abs() <= self.headroom * 0.01 {
            return false;
        }
        let shown = |h: f32| {
            self.lights
                .iter()
                .map(|&(_, p)| p.min(h))
                .fold(self.color_peak.min(h), f32::max)
        };
        let changes = shown(headroom) != shown(self.headroom)
            && self.color_domain().requires_extended_range();
        self.headroom = headroom;
        self.stream_stale |= changes;
        changes
    }

    /// The brightest `prim`'s texture reaches, where it draws one past sRGB.
    #[inline]
    pub(crate) fn light_of(&self, prim: &Primitive) -> Option<f32> {
        if self.lights.is_empty() {
            return None;
        }
        let Primitive::Image(image) = prim else {
            return None;
        };
        self.lights
            .iter()
            .find(|(t, _)| *t == image.texture)
            .map(|&(_, peak)| peak)
    }

    /// The tone an image of a texture reaching `peak` is drawn with: its
    /// peak and the light it is rolled off into, or none where it fits.
    pub(crate) fn tone(&self, peak: f32) -> [f32; 2] {
        let shown = if self.color_domain().requires_extended_range() {
            self.headroom
        } else {
            1.0
        };
        if peak > shown {
            [peak, shown]
        } else {
            [0.0; 2]
        }
    }

    /// The color space the compositor reads this renderer's surface through.
    pub fn color_space(&self) -> ColorSpace {
        self.color_space
    }

    /// Which of SDR / wide-gamut / HDR this renderer is drawing for — the
    /// classification its intermediate formats are planned against.
    pub fn color_domain(&self) -> ColorDomain {
        self.color_space.domain()
    }

    /// The pixel format allocated for every intermediate color target this frame
    /// (backdrop capture, offscreen layer, blur scratch, color scratch).
    ///
    /// Reported so a test — or an inspector — can state the contract directly:
    /// an extended-range target keeps extended-range intermediates, and an SDR
    /// one is never widened past what it can display. See the field docs for why
    /// this is the surface's own format.
    pub fn intermediate_format(&self) -> TextureFormat {
        self.intermediate_format
    }

    /// The format the gradient LUT bakes its ramps into, which follows the
    /// domain: an HDR target's ramps keep stops above 1.0 instead of clamping
    /// them at the bake.
    pub fn gradient_lut_format(&self) -> TextureFormat {
        self.gradient_lut.format()
    }

    /// Match the mask pages to the cache's, releasing each page it gave back
    /// together with every binding cached for it.
    fn sync_mask_pages<B: GpuBackend>(&mut self, backend: &mut B) {
        self.mask_pages.sync(backend, self.mask_cache.page_edges());
        for texture in self.mask_pages.take_released() {
            self.release_texture(backend, texture);
        }
    }

    /// Get (or lazily create) the bind group pairing `texture` with `sampler`.
    /// Cached across frames keyed by both, so a repeated (texture, sampler) pair
    /// reuses its bind group (no per-frame allocation in steady state); the same
    /// texture sampled two ways keeps two bind groups.
    fn bind_group_for<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        texture: TextureId,
        sampler: SamplerId,
    ) -> BindGroupId {
        if let Some(bind_group) = self.texture_bindings.get(texture, sampler) {
            return bind_group;
        }
        let bind_group = backend.create_bind_group(&BindGroupDesc {
            label: "image",
            bindings: vec![Binding::Texture(texture), Binding::Sampler(sampler)],
        });
        self.texture_bindings.insert(TextureBinding {
            texture,
            sampler,
            bind_group,
        });
        bind_group
    }

    /// Get (or lazily create) the two-texture bind group an isolated advanced-blend
    /// composite draws with: the isolated layer as `source`, the bounded snapshot of
    /// what is behind it as `destination`.
    ///
    /// Slot order is the contract — slot 0 is the source, slot 1 the destination —
    /// because the shader names its samplers by role (`tex`, `dst_tex`) and binds
    /// them by index. Both share the renderer's linear-clamp sampler, so one
    /// `Sampler` binding covers the pair.
    fn blend_bind_group_for<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        source: TextureId,
        destination: TextureId,
    ) -> BindGroupId {
        if let Some(bb) = self
            .blend_bindings
            .iter()
            .find(|bb| bb.source == source && bb.destination == destination)
        {
            return bb.bind_group;
        }
        let bind_group = backend.create_bind_group(&BindGroupDesc {
            label: "advanced-blend",
            bindings: vec![
                Binding::Texture(source),
                Binding::Texture(destination),
                Binding::Sampler(self.sampler),
            ],
        });
        self.blend_bindings.push(BlendBinding {
            source,
            destination,
            bind_group,
        });
        bind_group
    }

    /// Tessellate ahead, across the pool, the paths this walk will tessellate
    /// and the store does not hold, when there are enough of them to share.
    /// The walk takes each result where it would have tessellated, so what it
    /// builds is the same either way.
    fn prepare_paths(&mut self, primitives: &[Primitive]) {
        self.path_jobs = 0;
        if !crate::fork::parallel() {
            return;
        }
        let coverage = self.coverage_paths;
        // A painted path of one part tessellates as that part, the shape
        // its outline makes either way.
        fn tessellated(prim: &Primitive, coverage: bool) -> Option<&crate::Path> {
            match prim {
                Primitive::Path(path)
                    if path.paint.is_solid()
                        && !(coverage && path.fill.is_some() && path.stroke.is_none()) =>
                {
                    Some(&**path)
                }
                Primitive::Path(path)
                    if !coverage && path.fill.is_some() != path.stroke.is_some() =>
                {
                    Some(&**path)
                }
                _ => None,
            }
        }
        let commands: usize = primitives
            .iter()
            .filter_map(|p| match p {
                Primitive::Path(path) => Some(path.cmds.len()),
                _ => None,
            })
            .sum();
        if !self.scene.paths.worth_preparing(commands) {
            return;
        }
        self.path_jobs = self.scene.paths.prepare(
            primitives.iter().filter_map(|p| tessellated(p, coverage)),
            self.scale,
            crate::fork::join,
        );
    }

    /// Lower `path`'s fill and stroke in their colors.
    fn lower_solid_path<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        path: &crate::primitive::Path,
        ctx: EmitContext,
    ) {
        // A backend that fills by scanline rather than by triangle draws a
        // solid-fill-only path as a self-masked solid fill: its own coverage
        // is one R8 mask, and the fill color times that coverage is exactly
        // the glyph fragment, so it lowers as a single masked draw sampling
        // its mask-page slot. Every other solid path tessellates, whatever
        // its shape: a convex one fans, any other is cut into monotone
        // pieces, and its geometry is reused across pure translations.
        // Either way what it records still sizes the offscreen layer
        // around it.
        let masked = path.fill.is_some_and(|fill| {
            self.coverage_paths
                && path.stroke.is_none()
                && self.mask_solid_fill(backend, path, fill, ctx)
        });
        if !masked {
            self.scene.ingest_path(
                path,
                self.scale,
                ctx,
                crate::scene::bounds::Bounds::default(),
            );
        }
    }

    /// Lower a path a gradient paints, each part on its own, the fill under
    /// the stroke: a painted part tessellates and reads its gradient at each
    /// vertex ([`Self::paint_part`]), or on a backend that fills by scanline
    /// draws it through the part's coverage ([`Self::mask_gradient`]); any
    /// other part draws in its color. A painted part whose coverage the mask
    /// pages decline draws in its ramp's mean color.
    fn lower_painted_path<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        path: &crate::primitive::Path,
        ctx: EmitContext,
    ) {
        // A part drawn in its color: the ramp's mean when its gradient could
        // not draw, so a declined slot still draws near what was asked.
        let part = |fill: bool, paint: Option<&crate::primitive::GradientPaint>| {
            let solid = |color: crate::primitive::Rgba| match paint {
                Some(paint) => paint.mean(color.a),
                None => color,
            };
            crate::primitive::Path {
                cmds: path.cmds.clone(),
                fill: path.fill.filter(|_| fill).map(solid),
                stroke: path
                    .stroke
                    .filter(|_| !fill)
                    .map(|stroke| crate::primitive::Stroke {
                        color: solid(stroke.color),
                        ..stroke
                    }),
                shadow: None,
                paint: crate::primitive::PathPaint::default(),
            }
        };
        if let Some(color) = path.fill {
            let paint = path.paint.fill.as_deref();
            let painted = paint.is_some_and(|paint| match self.coverage_paths {
                false => self.paint_part(path, None, paint, color.a, ctx),
                true => self.mask_gradient(backend, path, None, paint, color.a, ctx),
            });
            if !painted {
                self.lower_solid_path(backend, &part(true, paint), ctx);
            }
        }
        if let Some(stroke) = path.stroke {
            let paint = path.paint.stroke.as_deref();
            let painted = paint.is_some_and(|paint| match self.coverage_paths {
                false => self.paint_part(path, Some(stroke), paint, stroke.color.a, ctx),
                true => self.mask_gradient(backend, path, Some(stroke), paint, stroke.color.a, ctx),
            });
            if !painted {
                self.lower_solid_path(backend, &part(false, paint), ctx);
            }
        }
    }

    /// Tessellate `path`'s fill, or its outline stroked by `stroke`, painted
    /// by `paint` with its ramp scaled by `alpha`: each vertex carries where
    /// it lies in the ramp, the fragment reading the gradient atlas there.
    /// Its tessellation is kept as a path in its colors keeps one.
    fn paint_part(
        &mut self,
        path: &crate::primitive::Path,
        stroke: Option<crate::primitive::Stroke>,
        paint: &crate::primitive::GradientPaint,
        alpha: f32,
        ctx: EmitContext,
    ) -> bool {
        let (lut_v, lut_epoch) = self.ramp_row(paint);
        let (map, conic) = paint.ramp_map();
        let ramp = PathRamp {
            map,
            conic,
            lut_v,
            lut_epoch,
            alpha,
            mode: paint.kind.as_u32()
                | crate::primitive::extend_as_u32(paint.extend) << 8
                | dither_store(self.target_format) << 16,
        };
        let mut part = std::mem::replace(
            &mut self.painted_part,
            crate::primitive::Path {
                cmds: Vec::new(),
                fill: None,
                stroke: None,
                shadow: None,
                paint: crate::primitive::PathPaint::default(),
            },
        );
        part.cmds.clear();
        part.cmds.extend_from_slice(&path.cmds);
        // The part's shape is all its tessellation reads; its color none.
        let opaque = crate::primitive::Rgba::new(1.0, 1.0, 1.0, 1.0);
        part.fill = stroke.is_none().then_some(opaque);
        part.stroke = stroke.map(|stroke| crate::primitive::Stroke {
            color: opaque,
            ..stroke
        });
        self.scene.ingest_painted_path(
            &part,
            ramp,
            self.scale,
            ctx,
            crate::scene::bounds::Bounds::default(),
        );
        self.painted_part = part;
        true
    }

    /// The row of the gradient atlas holding `paint`'s ramp, and the atlas
    /// generation it was baked in.
    fn ramp_row(&mut self, paint: &crate::primitive::GradientPaint) -> (f32, u32) {
        self.lut_row(&paint.stops, paint.interp, paint.extend)
            .unwrap_or((0.0, u32::MAX))
    }

    /// The gradient-atlas row baked with the ramp of `stops`, `interp` and
    /// `extend`, and the atlas generation: a full atlas first frees every
    /// row no retained gradient or path samples, so a ramp baked over is one
    /// nothing draws any more. `None` when every row is sampled.
    fn lut_row(
        &mut self,
        stops: &[crate::primitive::GradientStop],
        interp: InterpolationSpace,
        extend: viso_math::ExtendMode,
    ) -> Option<(f32, u32)> {
        if let LutAlloc::Row { v, epoch } = self.gradient_lut.alloc_ramp(stops, interp, extend) {
            return Some((v, epoch));
        }
        let live = self
            .scene
            .gradients
            .lut_rows()
            .chain(self.scene.paths.lut_rows());
        if self.gradient_lut.release(live) == 0 {
            return None;
        }
        match self.gradient_lut.alloc_ramp(stops, interp, extend) {
            LutAlloc::Row { v, epoch } => Some((v, epoch)),
            LutAlloc::Overflow => None,
        }
    }

    /// Draw `paint` through the coverage of `path`'s fill, or of its outline
    /// stroked by `stroke`: the shape rasterized into a mask-page slot once
    /// while it holds still (a fill shares the slot its solid fill would
    /// take), the gradient filling the slot's rect through it, `alpha`
    /// scaling the ramp. `false` for an empty shape or a slot the pages
    /// declined.
    fn mask_gradient<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        path: &crate::primitive::Path,
        stroke: Option<crate::primitive::Stroke>,
        paint: &crate::primitive::GradientPaint,
        alpha: f32,
        ctx: EmitContext,
    ) -> bool {
        let placed = match stroke {
            None => self.fill_coverage(backend, &path.cmds),
            Some(stroke) => self.stroke_coverage(backend, &path.cmds, stroke),
        };
        let Some((roi, slot)) = placed else {
            return false;
        };
        let mut inst = self.gradient_instance(&paint.over(roi, alpha));
        paint.shape(&mut inst);
        let (pos, size) = self.slot_uv(slot);
        inst.cover = [pos[0], pos[1], size[0], size[1]];
        let bounds = crate::scene::bounds::Bounds::from_world(roi, 0.0, 0.0);
        let lut = self.gradient_lut.texture();
        let page = self.mask_pages.texture(slot.page);
        self.scene.ingest_gradient(inst, lut, page, ctx, bounds);
        true
    }

    /// The coverage of the outline `cmds` fills: its bounds and the slot
    /// holding it, keyed on the commands. `None` for an empty outline or a
    /// slot the pages declined.
    fn fill_coverage<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        cmds: &[PathCmd],
    ) -> Option<(Rect, MaskSlot)> {
        let roi = self.snap(path_bounds(cmds.iter().copied()));
        if roi.w <= 0.0 || roi.h <= 0.0 {
            return None;
        }
        let scale = self.mask_scale(roi);
        let key = path_mask_key(hash_path_cmds(cmds), scale);
        let slot = self.coverage_slot(backend, key, roi, scale, || Cow::Borrowed(cmds))?;
        Some((roi, slot))
    }

    /// The coverage of `cmds` stroked by `stroke`: its bounds and the slot
    /// holding it, keyed on the outline and the stroke. A held stroke's bounds
    /// are remembered, so its outline is tessellated only when its coverage is
    /// rasterized. `None` for an empty stroke or a slot the pages declined.
    fn stroke_coverage<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        cmds: &[PathCmd],
        stroke: crate::primitive::Stroke,
    ) -> Option<(Rect, MaskSlot)> {
        let bucket = (self.scale.ceil() as u16).saturating_sub(1);
        let key = path_mask_key(stroke_revision(cmds, &stroke, bucket), self.scale);
        let shape = || crate::raster_mask::stroke_shape(cmds, stroke, bucket);
        let (roi, scale, outline) = match self.painted_strokes.get(&key) {
            Some(&(roi, scale)) => (roi, scale, None),
            None => {
                let outline = shape();
                let roi = self.snap(path_bounds(outline.iter().copied()));
                if roi.w <= 0.0 || roi.h <= 0.0 {
                    return None;
                }
                (roi, self.mask_scale(roi), Some(outline))
            }
        };
        let fresh = outline.is_some();
        let slot = self.coverage_slot(backend, key, roi, scale, || {
            Cow::Owned(outline.unwrap_or_else(shape))
        })?;
        if fresh {
            self.painted_strokes.insert(key, (roi, scale));
        }
        Some((roi, slot))
    }

    /// The scale a shape over `roi` masks at: the device's, or for a shape
    /// larger than the largest mask page the resolution one page holds,
    /// stretched over its bounds: softer, but its shape.
    fn mask_scale(&self, roi: Rect) -> f32 {
        let side = roi.w.max(roi.h) * self.scale;
        self.scale * ((MASK_PAGE_MAX - 1) as f32 / side).min(1.0)
    }

    /// The slot holding `shape`'s coverage over `roi` at `scale` under `key`,
    /// rasterized on a cold build or after a repack moved slot origins (the
    /// whole page is blitted again then, hit or not). `None` for an ROI the
    /// packer declined.
    fn coverage_slot<'a, B: GpuBackend>(
        &mut self,
        backend: &mut B,
        key: MaskKey,
        roi: Rect,
        scale: f32,
        shape: impl FnOnce() -> Cow<'a, [PathCmd]>,
    ) -> Option<MaskSlot> {
        let request = MaskRequest {
            kind: MaskKind::Path,
            needs_color: false,
            roi: Rect {
                x: roi.x * scale,
                y: roi.y * scale,
                w: roi.w * scale,
                h: roi.h * scale,
            },
            key,
        };
        let res = self.mask_cache.resolve(&request)?;
        self.sync_mask_pages(backend);
        if res.rasterized || self.mask_pages.needs_full_reblit() {
            let cov = rasterize_path_coverage(
                shape().iter().copied(),
                roi,
                scale,
                res.slot.w,
                res.slot.h,
            );
            self.mask_pages.blit(res.slot, cov);
            self.mask_builds_this_frame += 1;
        }
        Some(res.slot)
    }

    /// `slot`'s top-left and size in its page, as uv.
    fn slot_uv(&self, slot: MaskSlot) -> ([f32; 2], [f32; 2]) {
        let size = self.mask_pages.edge(slot.page) as f32;
        (
            [slot.x as f32 / size, slot.y as f32 / size],
            [slot.w as f32 / size, slot.h as f32 / size],
        )
    }

    /// `gradient`'s instance, its ramp resolved against the LUT atlas.
    fn gradient_instance(&mut self, gradient: &crate::primitive::Gradient) -> GradientInstance {
        // The LUT decision is a lowering-time property the renderer
        // owns: a 2-stop linear-RGB gradient interpolates exactly in
        // the shader (inline `color0`/`color1`), so it needs no LUT;
        // a 3+-stop or non-linear-space gradient bakes a 1D row into
        // the renderer-internal atlas and samples it.
        let use_lut = gradient.stops.len() >= 3 || gradient.interp != InterpolationSpace::LinearRgb;
        let lut_v = if use_lut {
            self.lut_row(&gradient.stops, gradient.interp, gradient.extend)
                .map_or(0.0, |(v, _)| v)
        } else {
            0.0
        };
        let mut instance = gradient.to_instance(lut_v, use_lut);
        instance.extend |= dither_store(self.target_format) << 8;
        instance
    }

    /// Lower a solid-fill-only [`Primitive::Path`] as a self-masked solid fill:
    /// rasterize its own coverage into an R8 mask-page slot and emit one
    /// masked draw — the ROI world rect as geometry, the slot as UV, the fill as
    /// the constant color — through the reused glyph coverage pipeline (a masked
    /// solid fill is one coverage texture times a constant color, exactly the
    /// glyph fragment, so no new pipeline or instance kind is needed).
    ///
    /// Returns `true` when the fill was lowered this way; `false` when it should
    /// fall through to the tessellated path lane — a degenerate ROI, or a mask the
    /// cache declined to allocate, in which case the tessellated fill (bounded by
    /// the active scissor) is the correct fallback.
    fn mask_solid_fill<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        path: &crate::primitive::Path,
        fill: crate::primitive::Rgba,
        ctx: EmitContext,
    ) -> bool {
        // The path's own bounds are the mask ROI; a degenerate path has no
        // coverage to mask, so it falls through to the (also-degenerate) lane.
        let roi = self.snap(path_bounds(path.cmds.iter().copied()));
        if roi.w <= 0.0 || roi.h <= 0.0 {
            return false;
        }

        // Plan the clip: a filled complex path plans a mask tier. The reject path
        // (EvenOdd, unreachable from `Primitive::Path` which is always NonZero)
        // would return a non-mask tier and fall through to the bounding scissor.
        let plan = plan_clip(ClipShape::Path { bounds: roi }, false);
        if !plan.tier.builds_mask() {
            return false;
        }

        // Key the mask on its geometry: the path's coverage is a function of its
        // command stream (NonZero at the primitive level), so a stable path builds
        // its mask once and reuses the slot every frame after. An ROI the packer
        // declined falls through to the tessellated fill within the active
        // scissor.
        let scale = self.mask_scale(roi);
        let key = path_mask_key(hash_path_cmds(&path.cmds), scale);
        let Some(slot) = self.coverage_slot(backend, key, roi, scale, || Cow::Borrowed(&path.cmds))
        else {
            return false;
        };
        // Through the gradient lane's cover, which weighs the color by the
        // coverage as it is, as a mesh's fringe does; text through the glyph
        // lane, which weighs it by its ink.
        let (uv_pos, uv_size) = self.slot_uv(slot);
        if path.paint.text {
            let glyph = crate::primitive::GlyphInstanceData {
                rect: roi,
                uv: Rect::new(uv_pos[0], uv_pos[1], uv_size[0], uv_size[1]),
                turn: 0.0,
                grow: 0.0,
            };
            let bounds = crate::scene::bounds::Bounds::from_world(roi, 0.0, 0.0);
            let page = self.mask_pages.texture(slot.page);
            self.scene
                .ingest_glyph(glyph, fill, page, crate::GlyphLane::CoverageA8, ctx, bounds);
            return true;
        }
        let mut inst = GradientInstance::flat(roi, fill);
        inst.cover = [uv_pos[0], uv_pos[1], uv_size[0], uv_size[1]];
        let bounds = crate::scene::bounds::Bounds::from_world(roi, 0.0, 0.0);
        let lut = self.gradient_lut.texture();
        let page = self.mask_pages.texture(slot.page);
        self.scene.ingest_gradient(inst, lut, page, ctx, bounds);
        true
    }

    /// Draw an arbitrary path's shadow through the mask lane: its coverage
    /// rasterized once while the shape, the blur and the spread hold still
    /// (a slot of its own, apart from the shape's fill mask), grown or shrunk
    /// by the spread, blurred by the sigma, and tinted by the color.
    ///
    /// A drop shadow's mask is the silhouette over the path's bounds padded
    /// by the blur's reach; it is drawn under the path displaced by the
    /// offset, so moving it re-rasterizes nothing. An inner shadow's mask is
    /// what of the shape lies outside its hole (the outline shrunk by the
    /// spread, displaced by the offset and blurred), drawn over the fill.
    ///
    /// Returns `false` (the shadow undrawn) for a degenerate path or a slot
    /// the pages declined.
    fn mask_path_shadow<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        path: &crate::primitive::Path,
        shadow: &crate::primitive::PathShadow,
        ctx: EmitContext,
    ) -> bool {
        let shape = path_bounds(path.cmds.iter().copied());
        if shape.w <= 0.0 || shape.h <= 0.0 {
            return false;
        }
        let sigma = shadow.sigma.max(0.0);
        let blur = 3.0 * sigma;
        let roi = if shadow.inner {
            self.snap(shape)
        } else {
            let reach = blur + shadow.spread.max(0.0) + 1.0 / self.scale;
            self.snap(Rect {
                x: shape.x - reach,
                y: shape.y - reach,
                w: shape.w + 2.0 * reach,
                h: shape.h + 2.0 * reach,
            })
        };
        if roi.w <= 0.0 || roi.h <= 0.0 {
            return false;
        }
        let plan = plan_clip(ClipShape::Path { bounds: roi }, false);
        if !plan.tier.builds_mask() {
            return false;
        }

        // The mask's own key: never the shape's fill mask (same commands, no
        // blur), and an inner shadow's holds its offset, which moves the hole
        // within it.
        let source_revision = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            hash_path_cmds(&path.cmds).hash(&mut h);
            sigma.to_bits().hash(&mut h);
            shadow.spread.to_bits().hash(&mut h);
            shadow.inner.hash(&mut h);
            if shadow.inner {
                shadow.offset.map(f32::to_bits).hash(&mut h);
            }
            h.finish()
        };
        let key = MaskKey {
            kind: MaskKind::Path,
            source_revision,
            transform_bucket: 0,
            device_scale_q: self.scale_q(),
            fill_rule: ClipFillRule::NonZero,
        };
        let request = MaskRequest {
            kind: MaskKind::Path,
            needs_color: false,
            roi: self.physical(roi),
            key,
        };
        let Some(res) = self.mask_cache.resolve(&request) else {
            return false;
        };
        self.sync_mask_pages(backend);

        if res.rasterized || self.mask_pages.needs_full_reblit() {
            let cov = shadow_coverage(
                &path.cmds,
                shadow,
                roi,
                self.scale,
                [res.slot.w, res.slot.h],
            );
            self.mask_pages.blit(res.slot, cov);
            self.mask_builds_this_frame += 1;
        }

        let at = if shadow.inner {
            roi
        } else {
            Rect {
                x: roi.x + shadow.offset[0],
                y: roi.y + shadow.offset[1],
                ..roi
            }
        };
        // Through the gradient lane's cover, one color at both ends: it
        // weighs the shade by the mask's coverage as it is, where the glyph
        // lane would reshape it as text ink. Dithered, as a soft ramp bands.
        let mut inst = GradientInstance::flat(at, shadow.color);
        inst.extend |= dither_store(self.target_format) << 8;
        let size = self.mask_pages.edge(res.slot.page) as f32;
        inst.cover = [
            res.slot.x as f32 / size,
            res.slot.y as f32 / size,
            res.slot.w as f32 / size,
            res.slot.h as f32 / size,
        ];
        let bounds = crate::scene::bounds::Bounds::from_world(at, 0.0, 0.0);
        let lut = self.gradient_lut.texture();
        let page = self.mask_pages.texture(res.slot.page);
        self.scene.ingest_gradient(inst, lut, page, ctx, bounds);
        true
    }

    /// Ingest this frame's primitive stream into the retained scene, then lower
    /// the retained stores to instance scratch + submission-ordered [`Segment`]s
    /// and upload the instance buffers.
    ///
    /// The stream walk is stateful — it resolves each primitive's lowering
    /// context `(clip, target, origin)` from the `Layer`/`LayerEnd` stack and
    /// opens/closes offscreen passes — but it no longer produces the GPU scratch
    /// directly: it only diffs each primitive into the stores (bumping the moved
    /// revision planes) and records its paint-order slot. The scratch and
    /// segments are then derived from the retained scene by [`lower_from_scene`],
    /// which is the single source of truth.
    ///
    /// Growing an instance buffer allocates a new one only when the frame needs
    /// more capacity than before; steady-state frames reuse the buffers.
    ///
    /// [`lower_from_scene`]: Self::lower_from_scene
    pub fn upload<B: GpuBackend>(&mut self, backend: &mut B, primitives: &[Primitive]) {
        self.upload_with_transforms(backend, primitives, &[]);
    }

    /// [`upload`](Self::upload) a stream whose transform roots draw at
    /// `places` — each root's affine from where its content was painted to
    /// where it draws, indexed by its [`TransformSlot`](crate::TransformSlot):
    /// the identity for a root drawn where it was painted, a scale or rotation
    /// for a turned one. A later [`set_transforms`](Self::set_transforms) moves
    /// each root's draws to its new place. A root past the end of `places`
    /// never moves.
    pub fn upload_with_transforms<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        primitives: &[Primitive],
        places: &[Affine2],
    ) {
        // An unchanged entry keeps its scene key.
        self.refresh_keys();
        self.transforms.begin_frame(places);
        self.stream_len = primitives.len();
        self.stream_stale = false;
        self.layer_stack.clear();
        self.offscreen_passes.clear();
        self.layer_programs.clear();
        self.blur_passes.clear();
        self.color_passes.clear();
        self.color_ops.clear();
        self.filter_passes.clear();
        self.layer_filters.clear();
        self.layer_filter_scratch.clear();
        self.backdrop_captures.clear();
        self.material_records.clear();
        self.native_material_regions.clear();
        self.blur_scratch.clear();
        self.color_transform_scratch.clear();
        self.advanced_blend_scratch.clear();
        self.projected_scratch.clear();
        self.graph.begin_frame();
        self.transient.begin_frame();
        self.scene.begin_frame();
        self.mesh_gradients.begin_upload();
        self.borders.begin_upload();
        self.prepare_paths(primitives);
        // Reclaim the masks the last walk left unreferenced before this one
        // resolves any: their texels go back to the pages and trailing pages
        // may be given back, while nothing is recorded yet that could still
        // sample them. The survivors stay put unless the pages were packed
        // anew, which has every mask this walk resolves blitted again where
        // it now lies.
        let repacked = self.mask_cache.end_frame();
        let cache = &self.mask_cache;
        self.painted_strokes.retain(|key, _| cache.holds(key));
        self.mask_pages.set_needs_full_reblit(repacked);
        self.sync_mask_pages(backend);
        self.mask_cache.begin_frame();
        self.mask_builds_this_frame = 0;
        self.culled_this_frame = 0;
        self.program_draws_dropped = 0;
        self.blend_isolations = 0;
        self.layer_plans.clear();
        self.layers.clear();
        self.layers_planned = 0;
        self.layers_eliminated = 0;
        self.opacity_folds = 0;
        self.backdrop_dirty_rois = 0;

        self.marks.clear();
        self.root_context = self.emit_context();
        self.extended = false;
        self.color_peak = 1.0;
        let narrow = !self.color_domain().requires_extended_range();
        let mut mapped;
        for (prim_index, prim) in primitives.iter().enumerate() {
            self.scene.source = prim_index as u32;
            // A color past sRGB drawn into an sRGB surface is mapped into it,
            // and one past the display's headroom into an extended surface is
            // scaled down to it, its hue kept, not clipped channel by channel.
            if self.light_of(prim).is_some() {
                self.extended = true;
            }
            let prim = if prim.extends_range() {
                self.extended = true;
                let peak = if narrow { 0.0 } else { prim.peak() };
                if peak > viso_math::PEAK_SLACK {
                    self.color_peak = self.color_peak.max(peak);
                }
                if narrow {
                    mapped = prim.gamut_mapped();
                    &mapped
                } else if peak > self.headroom * viso_math::PEAK_SLACK {
                    mapped = prim.light_mapped(self.headroom);
                    &mapped
                } else {
                    prim
                }
            } else {
                prim
            };
            let (clip, target, origin) = self.active();
            // The group opacity the Effect Planner pushed into this primitive's
            // ancestors. `1.0` — the steady state everywhere outside a
            // folded group — leaves every instance byte-identical.
            let fold = self.active_fold();
            let ctx = self.emit_context();
            // Paint-order slots this primitive records, so its paint bounds can
            // be folded into the innermost offscreen layer's content union after
            // the match (a nested layer's composite, recorded at its LayerEnd,
            // rolls up into the outer pass the same way). A backdrop layer moves
            // this cursor past its own backdrop composite, which belongs to the
            // *parent* target and must not be folded into the layer it opens.
            let mut record_start = self.scene.paint_order.len();
            match prim {
                Primitive::Quad(_)
                | Primitive::AnalyticRRect(_)
                | Primitive::AnalyticEllipse(_)
                | Primitive::AnalyticCapsule(_)
                | Primitive::AnalyticLine(_)
                | Primitive::AnalyticShadow(_)
                | Primitive::Image(_) => {
                    // Diff the world-space instance (origin not yet subtracted)
                    // into its retained store, bumping only the moved planes, and
                    // record its paint-order slot.
                    if let Some((inst, bounds)) = self.leaf_instance(prim, fold) {
                        self.scene.ingest_instance(inst, ctx, bounds);
                    }
                }
                Primitive::Scene(_) => {
                    // The scene renders into its own target ahead of the 2D
                    // passes; the stream draws that target as an image.
                    self.place_scenes(backend, std::slice::from_ref(prim));
                    if let Some((inst, bounds)) = self.leaf_instance(prim, fold) {
                        self.scene.ingest_instance(inst, ctx, bounds);
                    }
                }
                Primitive::Gradient(gradient) => {
                    let inst = self.gradient_instance(gradient);
                    let bounds = crate::scene::bounds::Bounds::from_world(
                        Rect {
                            x: inst.rect[0],
                            y: inst.rect[1],
                            w: inst.rect[2],
                            h: inst.rect[3],
                        },
                        0.0,
                        0.0,
                    );
                    let lut = self.gradient_lut.texture();
                    self.scene.ingest_gradient(inst, lut, lut, ctx, bounds);
                }
                Primitive::Path(path) => {
                    // A drop shadow lies under the fill, an inner one over it.
                    let shadow = path.shadow.as_ref();
                    if let Some(shadow) = shadow.filter(|s| !s.inner) {
                        self.mask_path_shadow(backend, path, shadow, ctx);
                    }
                    if path.paint.is_solid() {
                        self.lower_solid_path(backend, path, ctx);
                    } else {
                        self.lower_painted_path(backend, path, ctx);
                    }
                    if let Some(shadow) = shadow.filter(|s| s.inner) {
                        self.mask_path_shadow(backend, path, shadow, ctx);
                    }
                }
                Primitive::Shader(draw) => {
                    // A slot holding no program for these parameters paints
                    // nothing. The layer planner never folds a group opacity
                    // into a program's output, so `fold` is 1 here.
                    debug_assert!(fold >= 1.0, "a program draw is never folded");
                    if !self
                        .programs
                        .draws(draw.program, &draw.params, &draw.textures)
                    {
                        self.program_draws_dropped += 1;
                        continue;
                    }
                    // A program writes its own uniforms, so a shift cannot move
                    // it.
                    self.transforms.taint();
                    let bounds = crate::scene::bounds::Bounds::from_world(draw.rect, 0.0, 0.0);
                    self.scene.ingest_shader(draw, ctx, bounds);
                }
                Primitive::Mesh(mesh) => {
                    self.scene
                        .ingest_mesh(mesh, ctx, crate::scene::bounds::Bounds::default());
                }
                Primitive::MeshGradient(gradient) => {
                    let mesh = self.mesh_gradients.mesh(gradient, self.scale);
                    self.scene
                        .ingest_mesh(&mesh, ctx, crate::scene::bounds::Bounds::default());
                }
                Primitive::Lines(lines) => {
                    self.scene
                        .ingest_lines(lines, ctx, crate::scene::bounds::Bounds::default());
                }
                Primitive::Border(border) => match border.plain() {
                    Some(rrect) => {
                        let prim = Primitive::AnalyticRRect(rrect);
                        if let Some((inst, bounds)) = Instance::of(&prim, fold) {
                            self.scene.ingest_instance(inst, ctx, bounds);
                        }
                    }
                    None => {
                        let lines = self.borders.lines(border, self.scale);
                        self.scene.ingest_lines(
                            &lines,
                            ctx,
                            crate::scene::bounds::Bounds::default(),
                        );
                    }
                },
                Primitive::Quads(batch) => {
                    if let Some(world) = batch.bounds() {
                        let bounds = crate::scene::bounds::Bounds::from_world(world, 0.0, 0.0);
                        self.scene.ingest_quad_batch(batch, ctx, bounds);
                    }
                }
                Primitive::GlyphRun(run) => {
                    if run.glyphs.is_empty() {
                        continue;
                    }
                    self.scene
                        .ingest_glyph_run(run, ctx, crate::scene::bounds::Bounds::default());
                }
                Primitive::Frosted(material) => {
                    // It samples what is behind it.
                    self.transforms.taint();
                    // A frosted surface is a leaf, not a container: it declares a
                    // backdrop dependency, joins (or opens) the capture group for
                    // it exactly the way a backdrop layer does — so `N` panels at
                    // one sigma still cost one capture and one blur ladder — and
                    // then composites the whole material chain in a single draw.
                    let world_clip = match clip {
                        Some(c) => material.rect.intersect(c),
                        None => material.rect,
                    };
                    // Below `BLUR_MIN_SIGMA` there is nothing to capture (a
                    // sub-pixel blur of the backdrop is the backdrop), and a
                    // surface inside an offscreen layer has no surface-pass
                    // backdrop to read — see `backdrop_roi`. Either way the
                    // surface contributes only its border ring.
                    if material.lane == MaterialLane::Native && matches!(target, PassTarget::Main) {
                        // The native lane reserves the region and draws nothing: the
                        // platform's own material composites behind the Viso surface,
                        // so capturing and blurring a backdrop here would pay for a
                        // frosted panel twice and then hide one of them. The region is
                        // reported with its generic parameters only — the platform
                        // layer owns the mapping to its material vocabulary.
                        //
                        // Only on the surface pass: a material composited *behind* the
                        // Viso surface cannot be scaled, blurred, or blended by an
                        // offscreen layer's own composite, so inside one the lane
                        // falls back to whatever the GPU lane can do there rather
                        // than reserving a region the enclosing layer would then
                        // fail to honour.
                        if world_clip.w > 0.0 && world_clip.h > 0.0 {
                            // A platform's material only rounds: a shaped
                            // corner takes the round one as near the box's
                            // corner.
                            let round = material.radius.rounded();
                            self.native_material_regions.push(NativeMaterialRegion {
                                rect: world_clip,
                                radius: round
                                    .normalized(material.rect.w, material.rect.h)
                                    .to_array(),
                                sigma: material.backdrop_sigma,
                                color: material.color,
                                noise: material.noise,
                                opacity: material.opacity * fold,
                            });
                        }
                    } else if let sigma = material.backdrop_sigma(BLUR_MIN_SIGMA)
                        && sigma > BLUR_MIN_SIGMA
                        && matches!(target, PassTarget::Main)
                        && let Some(roi) = self.backdrop_roi(world_clip, sigma)
                    {
                        let capture = self.join_or_open_backdrop(roi, sigma);
                        let index = self.material_records.len();
                        self.material_records.push(MaterialRecord {
                            rect: material.rect,
                            radius: material.radii(),
                            shape: material.radius.shape.k(),
                            op: material.color,
                            noise: material.noise,
                            opacity: material.opacity * fold,
                            lens: material.lens,
                            glint: material.glint,
                            luminosity: material.luminosity,
                            adaptive_tint: material.adaptive_tint,
                            glow: material.glow,
                            merged: material.merged,
                            capture: capture as u32,
                            seen: world_clip,
                            after: 0,
                        });
                        let bounds =
                            crate::scene::bounds::Bounds::from_world(material.rect, 0.0, 0.0);
                        self.scene
                            .ingest_material_composite(capture, index, ctx, bounds);
                    }
                    // The border/highlight ring is an ordinary analytic rrect:
                    // a transparent fill with a stroke, so it batches with
                    // every other rrect on screen and needs no shader of its own.
                    if let Some(border) = material.border_rrect() {
                        let mut inst = border.to_instance();
                        if fold < 1.0 {
                            inst.border_color[3] *= fold;
                        }
                        let bounds =
                            crate::scene::bounds::Bounds::from_world(material.rect, 0.0, 0.0);
                        self.scene.ingest_analytic_rrect(inst, ctx, bounds);
                    }
                    // The surface just recorded learns where what lies over
                    // it starts.
                    if let Some(record) = self.material_records.last_mut()
                        && record.after == 0
                    {
                        record.after = self.scene.paint_order.len() as u32;
                    }
                }
                Primitive::Layer(layer) => {
                    // The layer clip, intersected with the parent's effective
                    // clip, in world space as this root paints it.
                    let world_clip = match self.layer_stack.last() {
                        Some(parent) => self
                            .transforms
                            .in_open_root(parent.chain, parent.clip)
                            .intersect(layer.clip),
                        None => layer.clip,
                    };
                    let chain = self.transforms.open_clip(
                        self.active_chain(),
                        self.layer_stack.last().map(|parent| parent.clip),
                        layer.clip,
                    );
                    // A backdrop is an explicit dependency on the content already
                    // recorded behind this layer: join (or open) the
                    // capture group for it and record the composite *now*, before
                    // the layer's own content, so the blurred backdrop lands
                    // under it. Only layers drawing straight into the surface
                    // pass qualify — see `backdrop_roi`.
                    let mut shared_backdrop = false;
                    if layer.backdrop_sigma > BLUR_MIN_SIGMA
                        && matches!(target, PassTarget::Main)
                        && let Some(roi) = self.backdrop_roi(world_clip, layer.backdrop_sigma)
                    {
                        shared_backdrop = true;
                        self.transforms.taint();
                        let capture = self.join_or_open_backdrop(roi, layer.backdrop_sigma);
                        let dest = world_clip.intersect(self.surface_rect());
                        let bounds = crate::scene::bounds::Bounds::from_world(dest, 0.0, 0.0);
                        self.scene.ingest_backdrop_composite(
                            capture,
                            dest,
                            layer.opacity,
                            ctx,
                            bounds,
                        );
                        // The composite belongs to the parent target, not to the
                        // layer this primitive opens.
                        record_start = self.scene.paint_order.len();
                    }
                    // The layer's marker run is everything between this
                    // primitive and the layer's first real content: color
                    // effects and blend modes, in any order.
                    // Both kinds are pure annotations on this layer, so the run
                    // is scanned once here and the two markers read out of it
                    // independently — a `Blend` between two `ColorEffect`s ends
                    // neither chain.
                    let markers = primitives[prim_index + 1..]
                        .iter()
                        .take_while(|p| p.is_layer_marker());
                    // Its filter stages, in order: they run over what its
                    // content draws, which only an offscreen pass holds.
                    let filter_start = self.layer_filters.len() as u32;
                    self.layer_filters
                        .extend(markers.clone().filter_map(|p| match p {
                            Primitive::LayerFilter(filter) => Some(**filter),
                            _ => None,
                        }));
                    let filter_len = self.layer_filters.len() as u32 - filter_start;
                    // The last program marker the layer composites through,
                    // where its program samples a texture left for the
                    // layer's content.
                    let program = markers
                        .clone()
                        .filter_map(|p| match p {
                            Primitive::LayerProgram(draw) => Some(draw),
                            _ => None,
                        })
                        .last()
                        .and_then(|draw| {
                            let input = self.programs.layer_input(
                                draw.program,
                                &draw.params,
                                &draw.textures,
                            )?;
                            Some(LayerProgramDraw {
                                draw: crate::ShaderDraw::clone(draw),
                                input,
                            })
                        });
                    // The last projection marker sees the layer's plane in
                    // perspective; it composites only through one.
                    let projection = markers
                        .clone()
                        .filter_map(|p| match p {
                            Primitive::Project(projection) => Some(*projection),
                            _ => None,
                        })
                        .last();
                    let isolated = program.is_some()
                        || projection.is_some()
                        || filter_len > 0
                        || markers.clone().any(|p| matches!(p, Primitive::Isolate));
                    let snapshot = markers.clone().any(|p| matches!(p, Primitive::Snapshot));
                    // The last corners marker rounds the clip; sharp corners
                    // leave it to the scissor.
                    let mask = markers
                        .clone()
                        .filter_map(|p| match p {
                            Primitive::ClipCorners(corners) => Some(*corners),
                            _ => None,
                        })
                        .last()
                        .filter(|corners| !corners.is_sharp())
                        .map(|radius| RoundMask {
                            rect: layer.clip,
                            radius,
                        });
                    // The *last* blend marker in the run wins; a run with none
                    // composites `SrcOver`, the one mode the fixed-function
                    // stage expresses on the common pipeline.
                    let blend = markers
                        .clone()
                        .filter_map(|p| match p {
                            Primitive::Blend(mode) => Some(*mode),
                            _ => None,
                        })
                        .last()
                        .unwrap_or_default();
                    // The last ink marker draws the layer as ink reading what
                    // lies behind it, through the same isolation a blend takes.
                    let ink = markers
                        .clone()
                        .filter_map(|p| match p {
                            Primitive::Ink(ink) => Some(*ink),
                            _ => None,
                        })
                        .last();
                    // How many effects the author wrote, before fusion — the
                    // denominator the planner compares the fused op count against
                    // to know whether fusing actually removed anything.
                    let color_effects = markers
                        .clone()
                        .filter(|p| matches!(p, Primitive::ColorEffect(_)))
                        .count();
                    // Fusing the color chain here — straight off the stream,
                    // into the shared arena — is what makes a run of mergeable
                    // effects one op instead of one pass each.
                    let color_start = self.color_ops.len() as u32;
                    fuse(
                        markers.filter_map(|p| match p {
                            Primitive::ColorEffect(effect) => Some(**effect),
                            _ => None,
                        }),
                        &mut self.color_ops,
                    );
                    let color_len = self.color_ops.len() as u32 - color_start;
                    // Every reason this layer might exist, and every rung of the
                    // elimination ladder that can retire one. The subtree
                    // scan that proves the children disjoint is the one part of
                    // this that is not free, so it runs only for the layer that
                    // could use the answer — a translucent one.
                    let facts = if layer.opacity < 1.0 {
                        scan_layer_subtree(primitives, prim_index)
                    } else {
                        SubtreeFacts {
                            overlap: ChildOverlap::Unknown,
                            analytic_shadow: false,
                        }
                    };
                    // A rounded clip that asks for nothing else keeps to its
                    // pass: every draw under it covers only what its box
                    // keeps, so it needs no layer of its own and moves with
                    // its root. Two rounded clips deep in a pass, and only
                    // over draws whose shaders apply it.
                    let round = mask.filter(|_| {
                        layer.opacity >= 1.0
                            && layer.blur_sigma <= BLUR_MIN_SIGMA
                            && !shared_backdrop
                            && blend == Blend::SrcOver
                            && ink.is_none()
                            && color_effects == 0
                            && !isolated
                            && !snapshot
                            && !self.transforms.turned()
                            && self.transforms.can_open_round(self.active_round())
                            && mask.is_some_and(|mask| {
                                keeps_to_a_round_clip(primitives, prim_index, mask)
                            })
                    });
                    let request = LayerRequest {
                        opacity: layer.opacity,
                        overlap: facts.overlap,
                        blurs_content: layer.blur_sigma > BLUR_MIN_SIGMA,
                        // A backdrop request that could not be captured (nested, or
                        // off the surface pass) raises nothing: there is no filter
                        // to eliminate because there is no filter.
                        filters_backdrop: shared_backdrop,
                        advanced_blend: blend != Blend::SrcOver || ink.is_some(),
                        color_effects: color_effects as u32,
                        fused_color_ops: color_len,
                        analytic_shadow: facts.analytic_shadow,
                        shared_backdrop,
                        // A clip in a turned root is no scissor.
                        complex_mask: (mask.is_some() && round.is_none())
                            || self.transforms.turned(),
                        isolated,
                        snapshot_cached: snapshot,
                        ..LayerRequest::default()
                    };
                    let plan = plan_layer(&request);
                    self.layers_planned += 1;
                    if !plan.eliminated.is_empty() {
                        self.layers_eliminated += 1;
                    }
                    if plan.folds_opacity() {
                        self.opacity_folds += 1;
                    }
                    // The factor the planner retired the group opacity with, times
                    // whatever an ancestor already folded.
                    let child_fold = fold * plan.fold_opacity;
                    self.layer_plans.push(plan);
                    let record = self.layers.len() as u32;
                    self.layers.push(LayerRecord {
                        source: prim_index as u32,
                        end: prim_index as u32,
                        layer: *layer,
                        parent_fold: fold,
                        request,
                        drawn: if plan.folds_opacity() {
                            LayerDrawn::Folded
                        } else {
                            LayerDrawn::InPass
                        },
                    });
                    if !plan.needs_offscreen() {
                        // Nothing survived the ladder: whatever this layer asked
                        // for is either the identity or was pushed into its
                        // children, so the offscreen texture would be rendered only
                        // to be composited back unchanged. A plain in-pass scissor
                        // clip instead, inheriting the parent's target and origin.
                        self.transforms.scissor();
                        let round = match round {
                            Some(mask) => {
                                let rect = Rect {
                                    x: mask.rect.x - origin[0],
                                    y: mask.rect.y - origin[1],
                                    ..mask.rect
                                };
                                let radii = mask.radius.normalized(rect.w, rect.h).to_array();
                                let shape = mask.radius.shape.k();
                                self.transforms
                                    .open_round(self.active_round(), rect, radii, shape)
                            }
                            None => self.active_round(),
                        };
                        self.layer_stack.push(LayerEntry {
                            clip: world_clip,
                            target,
                            origin,
                            content_union: Rect::ZERO,
                            paint_order_start: self.scene.paint_order.len(),
                            blur_sigma: 0.0,
                            color_start,
                            color_len: 0,
                            filter_start,
                            filter_len: 0,
                            fold_opacity: child_fold,
                            chain,
                            round,
                            record,
                        });
                    } else {
                        // Translucent or blurred: open an offscreen pass. Its
                        // geometry is translated so the layer's top-left maps to
                        // the texture's (0, 0). The tight content ROI is not known
                        // until the subtree is walked, so the texture is claimed
                        // and the pass sized/composited at LayerEnd; the origin
                        // recorded here is provisional (the clip top-left) and
                        // repatched to the ROI top-left then. A blur forces the
                        // offscreen path even at full opacity, and so
                        // does a color chain that computes anything
                        // and a blend the fixed-function stage cannot express.
                        let pass_origin = [world_clip.x, world_clip.y];
                        let paint_order_start = self.scene.paint_order.len();
                        // An advanced blend needs to read the destination. The
                        // bounded snapshot it reads is the same capture pass a
                        // backdrop blur uses, taken at sigma 0 — so the two share
                        // one mechanism, and `capture_sigma == 0` is what keeps a
                        // blend capture from joining a frosted-glass group whose
                        // pixels are blurred. Only layers drawing straight into
                        // the surface pass can capture (see `backdrop_roi`); a
                        // nested one still isolates, but composites `SrcOver`.
                        // Ink on glass takes no snapshot: the capture the glass
                        // already holds is what lies behind it.
                        let mut isolate = None;
                        let mut inked = None;
                        let erase = match blend {
                            _ if projection.is_some() || ink.is_some() => None,
                            Blend::DstOut => Some(Erase::Out),
                            Blend::DstIn => Some(Erase::In),
                            _ => None,
                        };
                        if (blend != Blend::SrcOver || ink.is_some())
                            && erase.is_none()
                            && program.is_none()
                            && projection.is_none()
                            && matches!(target, PassTarget::Main)
                        {
                            let glass = ink.and_then(|_| self.glass_under(world_clip));
                            let capture = match glass {
                                Some(glass) => Some(self.material_records[glass].capture as usize),
                                None => self.backdrop_roi(world_clip, 0.0).map(|roi| {
                                    self.blend_isolations += 1;
                                    self.join_or_open_backdrop(roi, 0.0)
                                }),
                            };
                            if let Some(capture) = capture {
                                isolate = Some((blend, capture));
                                inked = ink.map(|ink| InkSource {
                                    ink,
                                    glass: glass.map(|g| g as u32),
                                });
                            }
                        }
                        let idx =
                            self.open_offscreen(world_clip, layer.opacity, isolate, erase, mask);
                        self.offscreen_passes[idx].projection = projection;
                        self.offscreen_passes[idx].ink = inked;
                        // Its region of interest is cut against the surface
                        // where its root is: a place moves it while that cut
                        // holds. A mask, an erase, a capture, a projection or
                        // a program composites by more than the place moves.
                        if mask.is_none()
                            && erase.is_none()
                            && isolate.is_none()
                            && projection.is_none()
                            && program.is_none()
                        {
                            self.transforms.hold_layer();
                        } else {
                            self.transforms.taint();
                        }
                        if let Some(program) = program {
                            self.offscreen_passes[idx].program =
                                Some(self.layer_programs.len() as u32);
                            self.offscreen_passes[idx].erase = None;
                            self.layer_programs.push(program);
                        }
                        self.layers[record as usize].drawn = LayerDrawn::Offscreen(idx);
                        self.layer_stack.push(LayerEntry {
                            clip: world_clip,
                            target: PassTarget::Offscreen(idx),
                            origin: pass_origin,
                            content_union: Rect::ZERO,
                            paint_order_start,
                            blur_sigma: layer.blur_sigma,
                            color_start,
                            color_len,
                            filter_start,
                            filter_len,
                            // An isolated layer pays its own opacity on the
                            // composite draw, so there is nothing to push down;
                            // `child_fold` is what an ancestor folded, which is
                            // `1.0` whenever a layer is reached at all.
                            fold_opacity: child_fold,
                            chain,
                            // Its own pass, which no rounded clip of the
                            // parent's reaches: its composite keeps to that.
                            round: NO_ROUND,
                            record,
                        });
                    }
                }
                // Already consumed: the `Primitive::Layer` arm reads the whole run
                // of markers that follows it and fuses them in one pass. Walking
                // over them again here is the no-op that keeps the chain a pure
                // annotation on the layer — and makes a marker anywhere else in
                // the stream harmless rather than an error.
                Primitive::ColorEffect(_)
                | Primitive::Blend(_)
                | Primitive::Ink(_)
                | Primitive::ClipCorners(_)
                | Primitive::Isolate
                | Primitive::Snapshot
                | Primitive::Project(_)
                | Primitive::LayerProgram(_)
                | Primitive::LayerFilter(_) => {}
                Primitive::Transform(slot) => {
                    self.transforms
                        .push(slot.0, !matches!(target, PassTarget::Main));
                }
                Primitive::TransformEnd => self.transforms.pop(),
                Primitive::LayerEnd => {
                    if let Some(entry) = self.layer_stack.last() {
                        self.layers[entry.record as usize].end = prim_index as u32;
                    }
                    if let Some(entry) = self.layer_stack.pop() {
                        match self.layers[entry.record as usize].drawn {
                            LayerDrawn::Offscreen(idx) => {
                                // Sizing the pass to its tight content ROI, claim
                                // the texture, and repatch its children's origin
                                // to the ROI top-left — all deferred to here
                                // because the content union isn't known until the
                                // subtree is walked.
                                let surface = self.surface_rect();
                                self.finalize_offscreen(idx, &entry, surface);
                                // Composite the finished offscreen texture back
                                // into the parent target as a textured quad at the
                                // ROI world rect, tinted by the layer opacity.
                                self.close_offscreen(idx);
                            }
                            // A clip drawn in its parent's pass owns no target:
                            // what it drew, as far as its clip lets it, is the
                            // content of the offscreen layer around it.
                            LayerDrawn::InPass | LayerDrawn::Folded => {
                                if let Some(parent) = self.layer_stack.last_mut() {
                                    parent.content_union = parent
                                        .content_union
                                        .accumulate(entry.content_union.intersect(entry.clip));
                                }
                            }
                        }
                    }
                }
            }

            // Fold every paint bound this primitive recorded into the innermost
            // offscreen layer's running content union (world space), the source
            // for its tight ROI at `finalize_offscreen`. Only the innermost
            // offscreen accumulates; the composite a nested LayerEnd records
            // carries the inner pass's own paint bounds and rolls up here.
            if let Some(top) = self.layer_stack.last()
                && let PassTarget::Offscreen(pass) = top.target
            {
                // Bounds are recorded where their own root paints; a root
                // placed apart from the pass's (one zoomed or turned inside
                // it) carries them into the pass's space.
                let here = self.transforms.place(self.transforms.slot());
                let base = self.transforms.place(self.offscreen_passes[pass].slot);
                let into_pass = (here != base).then(|| here.then(&base.inverse()));
                // A path, mesh or glyph run records no bounds; its retained
                // extent stands in, as it does for damage.
                let mut union = top.content_union;
                for i in record_start..self.scene.paint_order.len() {
                    let paint = self.entry_content(i);
                    let paint = match &into_pass {
                        Some(m) if paint.has_area() => paint.transform_bounds(m),
                        _ => paint,
                    };
                    union = union.accumulate(paint);
                }
                if let Some(top) = self.layer_stack.last_mut() {
                    top.content_union = union;
                }
            }
            if !self.is_leaf(prim) {
                self.marks.push((prim_index as u32, self.emit_context()));
            }
        }

        // Trim any store tail the walk did not revisit (the scene shrank) so the
        // retained stores hold exactly this frame's primitives.
        self.scene.finish_frame();

        // Every mask the walk drew was blitted where it lies; a patch until the
        // next walk re-blits only what it builds.
        self.mask_pages.set_needs_full_reblit(false);

        // Realize this frame's backdrop captures ahead of the
        // surface pass that consumes them. They can only be recorded here: a
        // group's ROI is not final until the walk ends, since a later layer can
        // still join it and grow the union.
        self.realize_backdrop_captures();
        self.transforms.finish_frame();

        // Close the graph with the surface pass. It reads every layer's final
        // sampled target (what `close_offscreen` composites), and it can only be
        // recorded here: during the walk the surface node does not exist yet, and
        // the graph's read arena requires a node's reads to be contiguous.
        let surface = self.graph.open(PassWork::Surface, None);
        for i in 0..self.offscreen_passes.len() {
            if let Some(sample) = self.offscreen_passes[i].sample {
                self.graph.read(surface, sample);
            }
        }
        for i in 0..self.backdrop_captures.len() {
            if let Some(sample) = self.backdrop_captures[i].sample {
                self.graph.read(surface, sample);
            }
        }

        // Compile the frame's pass plan — validate, cull, merge — or reuse the
        // cached one when the topology is unchanged.
        self.graph.compile();

        // Map this frame's virtual transient targets onto physical textures.
        // Each was declared during the walk at the slot of the pass that
        // writes it; the graph's recorded reads are what close their lifetimes, so
        // it drives the interval analysis. `assign` then walks the virtuals in
        // write order and hands each the first pooled texture of a compatible key
        // whose previous tenant's interval has ended, minting a texture only when
        // none is free. Both must run before lowering, since the composites
        // resolve their sampled bind groups from the assignment.
        self.graph.apply_lifetimes(&mut self.transient);
        self.pin_still_layers();
        self.repin = false;
        self.targets_assigned = true;
        self.transient
            .assign(backend, self.sampler, self.graph.surface_slot());
        // A layer program's bind groups name the pooled textures they read:
        // those the pool let go take them along.
        for texture in self.transient.take_retired() {
            self.programs.release_texture(backend, texture);
            self.blend_bindings.retain(|bb| {
                if bb.source != texture && bb.destination != texture {
                    return true;
                }
                backend.destroy_bind_group(bb.bind_group);
                false
            });
        }
        // A capture given a texture other than last frame's draws again.
        self.captures_drawn
            .resize(self.backdrop_captures.len(), None);
        for (cap, drawn) in self.backdrop_captures.iter().zip(&mut self.captures_drawn) {
            if !cap.sample.is_some_and(|s| self.transient.kept(s)) {
                *drawn = None;
            }
        }

        // Derive the frame's scratch + segments from the retained scene.
        self.lower_from_scene(backend);

        // Flush any gradient LUT rows baked this frame into the atlas texture
        // (bake once, upload once). The atlas coalesces the frame's newly
        // baked rows into one contiguous dirty span; a frame that baked no new
        // gradient uploads nothing.
        if let Some((x, y, w, h, bytes)) = self.gradient_lut.take_dirty() {
            backend.write_texture(self.gradient_lut.texture(), x, y, w, h, &bytes);
            self.present.atlas_written(Atlas::GradientLut);
        }

        // Write the frame's baked mask coverage into its pages, one upload per
        // mask built; a frame that built no masks uploads nothing.
        if self.mask_pages.flush(backend) {
            self.present.atlas_written(Atlas::MaskPage);
        }

        self.sync_pools(backend);
        self.collect_surface_draws();
    }

    /// Ready each leaf family's array to be lowered into this frame
    /// ([`FamilyPool::begin`]); `whole` when the frame lowers them whole.
    pub(super) fn begin_leaf_lowering<B: GpuBackend>(&mut self, backend: &mut B, whole: bool) {
        self.quad_pool.begin(backend, &mut self.quad_scratch, whole);
        self.analytic_rrect_pool
            .begin(backend, &mut self.analytic_rrect_scratch, whole);
        self.analytic_ellipse_pool
            .begin(backend, &mut self.analytic_ellipse_scratch, whole);
        self.analytic_capsule_pool
            .begin(backend, &mut self.analytic_capsule_scratch, whole);
        self.analytic_line_pool
            .begin(backend, &mut self.analytic_line_scratch, whole);
        self.analytic_shadow_pool
            .begin(backend, &mut self.analytic_shadow_scratch, whole);
        self.image_pool
            .begin(backend, &mut self.image_scratch, whole);
        self.glyph_pool
            .begin(backend, &mut self.glyph_scratch, whole);
    }

    /// Finish each leaf family begun this frame that lowered nothing
    /// ([`FamilyPool::finish_unchanged`]).
    pub(super) fn finish_leaf_lowering(&mut self) {
        self.quad_pool.finish_unchanged(&mut self.quad_scratch);
        self.analytic_rrect_pool
            .finish_unchanged(&mut self.analytic_rrect_scratch);
        self.analytic_ellipse_pool
            .finish_unchanged(&mut self.analytic_ellipse_scratch);
        self.analytic_capsule_pool
            .finish_unchanged(&mut self.analytic_capsule_scratch);
        self.analytic_line_pool
            .finish_unchanged(&mut self.analytic_line_scratch);
        self.analytic_shadow_pool
            .finish_unchanged(&mut self.analytic_shadow_scratch);
        self.image_pool.finish_unchanged(&mut self.image_scratch);
        self.glyph_pool.finish_unchanged(&mut self.glyph_scratch);
    }

    /// Reconcile each family's persistent device buffer with the freshly
    /// lowered draw-order scratch, uploading only the slots that changed since
    /// last frame — a local paint change is a local upload, an
    /// unchanged frame uploads nothing.
    fn sync_pools<B: GpuBackend>(&mut self, backend: &mut B) {
        // The frame lowered every family whole.
        self.present.cull_boxes.forget_all();
        // Each `sync` returns the number of `write_buffer` calls it issued (the
        // coalesced dirty-range count); summed, that is this frame's
        // `uploaded_ranges` counter. A steady frame syncs zero ranges.
        self.uploaded_ranges = self.quad_pool.sync(backend, &mut self.quad_scratch)
            + self
                .analytic_rrect_pool.sync(backend, &mut self.analytic_rrect_scratch)
            + self
                .analytic_ellipse_pool.sync(backend, &mut self.analytic_ellipse_scratch)
            + self
                .analytic_capsule_pool.sync(backend, &mut self.analytic_capsule_scratch)
            + self
                .analytic_line_pool.sync(backend, &mut self.analytic_line_scratch)
            + self.image_pool.sync(backend, &mut self.image_scratch)
            + self.glyph_pool.sync(backend, &mut self.glyph_scratch)
            + self.gradient_pool.sync(backend, &self.gradient_scratch)
            + self
                .analytic_shadow_pool.sync(backend, &mut self.analytic_shadow_scratch)
            + self.blur_pool.sync(backend, &self.blur_scratch)
            + self
                .color_transform_pool
                .sync(backend, &self.color_transform_scratch)
            + self
                .advanced_blend_pool
                .sync(backend, &self.advanced_blend_scratch)
            + self.projected_pool.sync(backend, &self.projected_scratch)
            + self.material_pool.sync(backend, &self.material_scratch)
            + self
                .layer_filter_pool
                .sync(backend, &self.layer_filter_scratch)
            // The paths, meshes and lines write only the ranges they rewrote.
            + self
                .meshes
                .finish(backend, self.scene.paths.len(), self.scene.meshes.len())
            + self.line_meshes.finish(backend, 0, self.scene.lines.len())
            + self.paint_meshes.finish(backend, self.scene.paths.len(), 0);
        let (program_ranges, program_bytes) = self.programs.sync(backend);
        self.uploaded_ranges += program_ranges;

        // Sum the bytes each pool actually handed to the backend this frame into
        // the frame-scoped upload counter. A steady frame that changed no
        // slot uploaded nothing, so this is 0 — the same signal the steady-state
        // bench uses to prove a local change stays a local upload.
        self.gpu_upload_bytes = self.quad_pool.last_upload_bytes()
            + self.analytic_rrect_pool.last_upload_bytes()
            + self.analytic_ellipse_pool.last_upload_bytes()
            + self.analytic_capsule_pool.last_upload_bytes()
            + self.analytic_line_pool.last_upload_bytes()
            + self.image_pool.last_upload_bytes()
            + self.glyph_pool.last_upload_bytes()
            + self.gradient_pool.last_upload_bytes()
            + self.analytic_shadow_pool.last_upload_bytes()
            + self.blur_pool.last_upload_bytes()
            + self.color_transform_pool.last_upload_bytes()
            + self.advanced_blend_pool.last_upload_bytes()
            + self.projected_pool.last_upload_bytes()
            + self.material_pool.last_upload_bytes()
            + self.layer_filter_pool.last_upload_bytes()
            + self.meshes.last_upload_bytes()
            + self.line_meshes.last_upload_bytes()
            + self.paint_meshes.last_upload_bytes()
            + program_bytes;
    }

    /// Whether a whole upload now would pin an offscreen layer: its content
    /// held still for a few frames since the last one, and the frames that
    /// patched, spliced or moved transforms since drew it every frame. The
    /// layer asks once per stretch of stillness; once pinned, a frame draws
    /// and blurs nothing of it.
    pub fn upload_pins_layers(&self) -> bool {
        self.repin
    }

    /// Take each transform root's place now, indexed by its
    /// [`TransformSlot`](crate::TransformSlot), for the next encode.
    ///
    /// The uploaded draws of a root that moved since it was painted are mapped
    /// to its new place and their moving clips follow: no instance changes and
    /// nothing is uploaded, so a scroll, slide, zoom or spin costs per draw, not
    /// per primitive. An offscreen layer moves with its root while the surface
    /// cuts its region where it did and the root turns no more or less. When a
    /// moved root holds content its place cannot move (a layer whose region
    /// the surface cuts elsewhere, or one masked, erasing, projected or drawn
    /// through a program; a backdrop or material, a user program, a scissored
    /// clip that would turn) or the frame captures a backdrop, nothing moves
    /// and the answer is [`TransformUpdate::NeedsUpload`]: repaint at these
    /// places and upload them with
    /// [`upload_with_transforms`](Self::upload_with_transforms).
    pub fn set_transforms(&mut self, current: &[Affine2]) -> TransformUpdate {
        // A layer's region was cut against the surface where its root was:
        // it moves with the root while what the surface shows of it there
        // lies within that region, a blurred or filtered one while the cut
        // lands where it did (past it, its spread reads what the edge cut off).
        let (surface, scale) = (self.surface_rect(), self.scale);
        let passes = &self.offscreen_passes;
        let epoch = self.transforms.epoch();
        let update = self.transforms.set_following(current, |slot, now| {
            let seen = seen_from(surface, now);
            passes
                .iter()
                .filter(|p| p.slot == slot && p.base.is_some())
                .all(|p| {
                    let shown = snap(p.covers.intersect(p.clip).intersect(seen), scale);
                    match p.blurs[0] == p.blurs[1] && p.filters[0] == p.filters[1] {
                        true => splice::within(shown, p.rect),
                        false => shown == p.rect,
                    }
                })
        });
        // A capture draws what lies behind it where the roots are now.
        if self.transforms.epoch() != epoch && !self.backdrop_captures.is_empty() {
            self.recapture_moved();
        }
        update
    }

    /// Lower the retained scene to this frame's instance scratch + submission-
    /// ordered [`Segment`]s. The paint-order record is the frozen spine: for
    /// each entry, pull the retained store slot, subtract the emit's origin, push
    /// the instance(s), and open or extend the covering segment. Same-kind runs
    /// under the same clip and target merge into one draw; images, glyph runs, and
    /// composites are their own draws (each binds a texture).
    ///
    /// This replaces the old immediate walk as the single source of truth: the
    /// stores hold exactly this frame's primitives (after `finish_frame`), and the
    /// context each was emitted under (`clip`, `target`, `origin`) is on its
    /// paint-order entry, so the derived scratch is identical to what a direct
    /// walk of the stream would produce.
    fn lower_from_scene<B: GpuBackend>(&mut self, backend: &mut B) {
        // Each filter pass reads its source beside its table, both resident
        // now the transient targets have their textures.
        for i in 0..self.filter_passes.len() {
            let source = self.transient.texture(self.filter_passes[i].source);
            let table = self.filter_passes[i].table.unwrap_or(source);
            self.filter_passes[i].bind_group =
                Some(self.blend_bind_group_for(backend, source, table));
        }
        self.begin_leaf_lowering(backend, true);
        self.quad_scratch.clear();
        self.analytic_rrect_scratch.clear();
        self.analytic_ellipse_scratch.clear();
        self.analytic_capsule_scratch.clear();
        self.analytic_line_scratch.clear();
        self.image_scratch.clear();
        self.glyph_scratch.clear();
        self.gradient_scratch.clear();
        self.analytic_shadow_scratch.clear();
        self.material_scratch.clear();
        self.meshes.begin();
        self.line_meshes.begin();
        self.paint_meshes.begin();
        self.programs.begin_lowering();
        self.segments.clear();
        self.segment_entries.clear();
        self.pieces.clear();
        self.holes = 0;
        self.fragments = 0;
        self.lowered.clear();

        // Take the paint-order record so the store/backend borrows below do not
        // overlap the record borrow. It is swapped back before returning, so the
        // record's `Vec` allocation is reused across frames (kept flat).
        let record = std::mem::take(&mut self.scene.paint_order);
        for (i, entry) in record.iter().enumerate() {
            let clip = entry.context.clip;
            let target = match entry.context.offscreen {
                None => PassTarget::Main,
                Some(idx) => PassTarget::Offscreen(idx as usize),
            };
            let origin = entry.context.origin;
            if self.outside_its_pass(entry) {
                self.culled_this_frame += 1;
                self.lowered.push(patch::NOT_LOWERED);
                continue;
            }
            if self.program_draw_unseen(entry) {
                self.culled_this_frame += 1;
                self.lowered.push(patch::NOT_LOWERED);
                continue;
            }
            self.lowered.push(self.lowering_cursor(entry.store));
            let opened = self.segments.len();
            if !self.backdrop_captures.is_empty() {
                self.piece_entry = Some(i as u32);
            }
            if let Some(at) = self.lower_entry(backend, entry, clip, target, origin, i) {
                *self.lowered.last_mut().expect("pushed above") = at;
            }
            for _ in opened..self.segments.len() {
                self.segment_entries.push(i as u32);
            }
        }
        self.piece_entry = None;
        // Each backdrop capture draws again what the surface pass draws
        // behind it: every surface entry's own draws recorded before it, over
        // the same instances, so nothing is lowered or uploaded twice. Each
        // stays a draw of its own, so the pass finds, as it is encoded with
        // the roots where they are then, the ones that reach its region and
        // the run of a large one's instances that does: a root moving under a
        // capture moves its draws in the capture as on the surface. A shared
        // capture copies once for its whole group, which is what makes N
        // frosted panels over one background cost one re-render, not N.
        let pieces = std::mem::take(&mut self.pieces);
        for i in 0..self.backdrop_captures.len() {
            let (roi, under) = (
                self.backdrop_captures[i].roi,
                self.backdrop_captures[i].under,
            );
            let behind = pieces
                .iter()
                .take_while(|(entry, _)| (*entry as usize) < under);
            for &(index, seg) in behind {
                if !lowered_in_capture(seg.kind) {
                    self.segments.push(Segment {
                        target: PassTarget::Capture(i),
                        ..seg
                    });
                    continue;
                }
                // A program writes its own uniforms, so no place shifts it
                // into the capture: it is lowered again at the capture's
                // origin, its scissor rebased from its own target's space.
                let index = index as usize;
                let entry = &record[index];
                if !present::reaches_capture(&self.scene, &self.transforms, entry, index, roi) {
                    continue;
                }
                let origin = [roi.x, roi.y];
                let clip = entry.context.clip.map(|c| Rect {
                    x: c.x + entry.context.origin[0] - origin[0],
                    y: c.y + entry.context.origin[1] - origin[1],
                    w: c.w,
                    h: c.h,
                });
                self.lower_entry(backend, entry, clip, PassTarget::Capture(i), origin, index);
            }
        }
        self.pieces = pieces;
        if !self.backdrop_captures.is_empty() {
            self.segment_entries.clear();
        }

        self.scene.paint_order = record;
        self.plan_draws();
    }

    /// Whether `entry`, drawn into an offscreen pass, lies outside the
    /// pass's tight ROI — only possible when the clip excluded it, so its
    /// scissor would draw nothing. A composite has no offscreen target, so
    /// it is never outside here.
    /// What paint-order entry `i` covers in its root's space, as an offscreen
    /// pass's region gathers it: its recorded paint bounds, or for a path, mesh
    /// or glyph run, which records none, its retained extent.
    pub(super) fn entry_content(&self, i: usize) -> Rect {
        let entry = &self.scene.paint_order[i];
        match self.scene.key(i).1 {
            Some(extent) if !entry.bounds.paint.has_area() => extent.inflate(self.scene.reach(i)),
            _ => entry.bounds.paint,
        }
    }

    pub(super) fn outside_its_pass(&self, entry: &PaintEntry) -> bool {
        let Some(idx) = entry.context.offscreen else {
            return false;
        };
        let paint = entry.bounds.paint;
        // A zero-area paint bound means "bounds not computed" (path / mesh /
        // glyph carry a default), not "outside the ROI".
        if paint.w <= 0.0 || paint.h <= 0.0 {
            return false;
        }
        let pass = &self.offscreen_passes[idx as usize];
        // The bounds lie where the child's own root paints; one placed apart
        // from the pass's carries them into its space.
        let here = self.transforms.place(entry.context.space.slot);
        let base = self.transforms.place(pass.slot);
        let paint = if here == base {
            paint
        } else {
            paint.transform_bounds(&here.then(&base.inverse()))
        };
        let hit = paint.intersect(pass.rect);
        hit.w <= 0.0 || hit.h <= 0.0
    }

    /// Whether `entry` is a user-program draw on the surface showing none of
    /// its box, outside its clip or the surface: it is not lowered, so it
    /// costs no draw and keeps no clock it reads running.
    pub(crate) fn program_draw_unseen(&self, entry: &PaintEntry) -> bool {
        if !matches!(entry.store, StoreRef::Shader(_)) || entry.context.offscreen.is_some() {
            return false;
        }
        let surface = Rect {
            x: 0.0,
            y: 0.0,
            w: self.surface_size[0],
            h: self.surface_size[1],
        };
        let seen = entry.bounds.clipped(entry.context.clip).intersect(surface);
        seen.w <= 0.0 || seen.h <= 0.0
    }

    /// Lower one paint-order entry into the instance scratch of its family and
    /// the covering segment, under the clip, target and origin of the pass
    /// it draws into. A backdrop capture behind it draws its surface draws
    /// again rather than lowering it once more.
    ///
    /// Returns where a path's, mesh's or line mesh's indices start in its
    /// resident buffer; `None` for any other entry.
    fn lower_entry<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        entry: &PaintEntry,
        clip: Option<Rect>,
        target: PassTarget,
        origin: [f32; 2],
        index: usize,
    ) -> Option<u32> {
        let space = entry.context.space;
        let region = self.entry_cover(entry, index, origin);
        let mut placed = None;
        match entry.store {
            StoreRef::QuadBatch(id) => {
                let start = self.quad_scratch.len() as u32;
                let e = self.scene.quad_batches.get(id).expect("quad batch slot");
                push_batch(&mut self.quad_scratch, e, entry.context.fold, origin);
                let count = self.quad_scratch.len() as u32 - start;
                self.merge_or_push(Segment {
                    kind: SegmentKind::Quad,
                    start,
                    count,
                    clip,
                    target,
                    space,
                    cover: region,
                });
            }
            StoreRef::Quad(id) => {
                let mut inst = self.scene.quads.get(id).expect("quad slot").instance;
                inst.rect_pos[0] -= origin[0];
                inst.rect_pos[1] -= origin[1];
                let start = self.quad_scratch.len() as u32;
                self.quad_scratch.push(inst);
                // Extend the current segment only if the planner says this
                // quad joins the previous draw; otherwise open a new one.
                self.merge_or_push(Segment {
                    kind: SegmentKind::Quad,
                    start,
                    count: 1,
                    clip,
                    target,
                    space,
                    cover: region,
                });
            }
            StoreRef::AnalyticRRect(id) => {
                let mut inst = self
                    .scene
                    .analytic_rrects
                    .get(id)
                    .expect("analytic-rrect slot")
                    .instance;
                inst.rect_pos[0] -= origin[0];
                inst.rect_pos[1] -= origin[1];
                let start = self.analytic_rrect_scratch.len() as u32;
                self.analytic_rrect_scratch.push(inst);
                self.merge_or_push(Segment {
                    kind: SegmentKind::AnalyticRRect,
                    start,
                    count: 1,
                    clip,
                    target,
                    space,
                    cover: region,
                });
            }
            StoreRef::AnalyticEllipse(id) => {
                let mut inst = self
                    .scene
                    .analytic_ellipses
                    .get(id)
                    .expect("analytic-ellipse slot")
                    .instance;
                inst.rect_pos[0] -= origin[0];
                inst.rect_pos[1] -= origin[1];
                let start = self.analytic_ellipse_scratch.len() as u32;
                self.analytic_ellipse_scratch.push(inst);
                self.merge_or_push(Segment {
                    kind: SegmentKind::AnalyticEllipse,
                    start,
                    count: 1,
                    clip,
                    target,
                    space,
                    cover: region,
                });
            }
            StoreRef::AnalyticCapsule(id) => {
                let mut inst = self
                    .scene
                    .analytic_capsules
                    .get(id)
                    .expect("analytic-capsule slot")
                    .instance;
                inst.rect_pos[0] -= origin[0];
                inst.rect_pos[1] -= origin[1];
                let start = self.analytic_capsule_scratch.len() as u32;
                self.analytic_capsule_scratch.push(inst);
                self.merge_or_push(Segment {
                    kind: SegmentKind::AnalyticCapsule,
                    start,
                    count: 1,
                    clip,
                    target,
                    space,
                    cover: region,
                });
            }
            StoreRef::AnalyticLine(id) => {
                let mut inst = self
                    .scene
                    .analytic_lines
                    .get(id)
                    .expect("analytic-line slot")
                    .instance;
                // Both endpoints are world-space; shift by the emit origin.
                inst.p0[0] -= origin[0];
                inst.p0[1] -= origin[1];
                inst.p1[0] -= origin[0];
                inst.p1[1] -= origin[1];
                let start = self.analytic_line_scratch.len() as u32;
                self.analytic_line_scratch.push(inst);
                self.merge_or_push(Segment {
                    kind: SegmentKind::AnalyticLine,
                    start,
                    count: 1,
                    clip,
                    target,
                    space,
                    cover: region,
                });
            }
            StoreRef::Image(id) => {
                let e = self.scene.images.get(id).expect("image slot");
                let inst = e.instance.rebased(origin);
                let texture = e.texture;
                let sampler_desc = e.sampler;
                let sampler = self.sampler_cache.intern(backend, sampler_desc);
                let mut inst = inst;
                // Through a table, images of different textures join one draw.
                let bind_group = match self.texture_tables.entry(backend, texture, sampler) {
                    Some((table, entry)) => {
                        inst.slot = entry as f32;
                        table
                    }
                    None => self.bind_group_for(backend, texture, sampler),
                };
                let start = self.image_scratch.len() as u32;
                self.image_scratch.push(inst);
                // Adjacent images sampling the same texture join one instanced
                // draw: the bind group is part of the key, so an equal key is an
                // equal resource (bind-group batching).
                self.merge_or_push(Segment {
                    kind: SegmentKind::Image { bind_group },
                    start,
                    count: 1,
                    clip,
                    target,
                    space,
                    cover: region,
                });
            }
            StoreRef::Gradient(id) => {
                let e = self.scene.gradients.get(id).expect("gradient slot");
                let inst = e.instance.rebased(origin);
                let (texture, cover) = (e.texture, e.cover);
                let bind_group = self.blend_bind_group_for(backend, texture, cover);
                let start = self.gradient_scratch.len() as u32;
                self.gradient_scratch.push(inst);
                // Gradients sharing a baked LUT page join one draw, so a screen
                // of gradient fills costs a draw per page.
                self.merge_or_push(Segment {
                    kind: SegmentKind::Gradient { bind_group },
                    start,
                    count: 1,
                    clip,
                    target,
                    space,
                    cover: region,
                });
            }
            StoreRef::Shader(id) => {
                let e = self.scene.shaders.get(id).expect("shader slot");
                let bind_group = self.programs.bind_group(backend, e.program, &e.textures);
                let segment = Segment {
                    kind: SegmentKind::Program {
                        slot: e.program,
                        bind_group,
                    },
                    start: 0,
                    count: 1,
                    clip,
                    target,
                    space,
                    cover: region,
                };
                // A draw that joins the previous one extends its run; any other
                // opens an aligned run of its own.
                let extends = self
                    .segments
                    .last()
                    .is_some_and(|prev| joins(&prev.batch_item(), &segment.batch_item()));
                let pos = [e.rect_pos[0] - origin[0], e.rect_pos[1] - origin[1]];
                let start = self
                    .programs
                    .push(e.program, extends, &e.params, pos, e.rect_size)?;
                self.merge_or_push(Segment { start, ..segment });
            }
            StoreRef::AnalyticShadow(id) => {
                let mut inst = self
                    .scene
                    .analytic_shadows
                    .get(id)
                    .expect("analytic-shadow slot")
                    .instance;
                inst.rect_pos[0] -= origin[0];
                inst.rect_pos[1] -= origin[1];
                let start = self.analytic_shadow_scratch.len() as u32;
                self.analytic_shadow_scratch.push(inst);
                self.merge_or_push(Segment {
                    kind: SegmentKind::AnalyticShadow,
                    start,
                    count: 1,
                    clip,
                    target,
                    space,
                    cover: region,
                });
            }
            StoreRef::Composite { pass, slot } => {
                let pass = pass as usize;
                let mut instance = self.scene.composites[slot as usize];
                // A composite draws into the parent target (main / unclipped /
                // zero-origin) sampling offscreen pass `pass`; its bind group
                // is the pooled texture the planner assigned to that pass's
                // sampled target (the base, or the last blur rung).
                let sample = self.offscreen_passes[pass]
                    .sample
                    .expect("offscreen pass finalized before its composite lowers");
                let bind_group = self.transient.bind_group(sample);
                instance = instance.rebased(origin);
                // A layer seen in perspective: its box through the homography,
                // the pass's place applied after it, so each corner keeps its
                // homogeneous w and what it samples interpolates
                // perspective-correct.
                if let Some(projection) = self.scene.projections[slot as usize] {
                    let rect = Rect::new(
                        instance.rect_pos[0],
                        instance.rect_pos[1],
                        instance.rect_size[0],
                        instance.rect_size[1],
                    );
                    let h = projection
                        .homography
                        .rebased(viso_math::Vec2::new(origin[0], origin[1]));
                    let shows = crate::primitive::Projection {
                        homography: h,
                        ..projection
                    }
                    .shows(rect);
                    // A plane that shows nothing draws a box of no extent.
                    let cols = if shows { h.cols } else { [[0.0; 3]; 3] };
                    let masked = instance.mask_radius.iter().any(|&r| r > 0.0);
                    let (mask_pos, mask_size) = if masked {
                        (instance.mask_pos, instance.mask_size)
                    } else {
                        (instance.rect_pos, instance.rect_size)
                    };
                    let start = self.projected_scratch.len() as u32;
                    self.projected_scratch.push(ProjectedInstance {
                        rect_pos: instance.rect_pos,
                        rect_size: instance.rect_size,
                        uv_pos: instance.uv_pos,
                        uv_size: instance.uv_size,
                        hx: cols[0],
                        hy: cols[1],
                        ho: cols[2],
                        mask_pos,
                        mask_size,
                        mask_radius: instance.mask_radius,
                        mask_shape: instance.mask_shape,
                        opacity: instance.color[3],
                        pad: if shows {
                            edge_room(&h, rect, self.scale)
                        } else {
                            0.0
                        },
                    });
                    self.merge_or_push(Segment {
                        kind: SegmentKind::Projected { bind_group },
                        start,
                        count: 1,
                        clip,
                        target,
                        space,
                        cover: region,
                    });
                    return None;
                }
                // A layer through a program: its brush paints the content box
                // over the whole pooled target, so the `uv` it is handed reads
                // the target as it lies, and is cut to the box.
                if let Some(p) = self.offscreen_passes[pass].program {
                    let p = &self.layer_programs[p as usize];
                    let mut textures = p.draw.textures;
                    textures[p.input] = Some(self.transient.texture(sample));
                    let program = p.draw.program;
                    let used = self.transient.used_extent(sample);
                    let phys = self.transient.phys_extent(sample);
                    let rect = self.offscreen_passes[pass].rect;
                    let size = [
                        rect.w * phys[0] as f32 / used[0].max(1) as f32,
                        rect.h * phys[1] as f32 / used[1].max(1) as f32,
                    ];
                    let pos = [rect.x - origin[0], rect.y - origin[1]];
                    let box_clip = Rect {
                        x: pos[0],
                        y: pos[1],
                        w: rect.w,
                        h: rect.h,
                    };
                    let clip = Some(clip.map_or(box_clip, |c| c.intersect(box_clip)));
                    let bind_group = self.programs.bind_group(backend, program, &textures);
                    let segment = Segment {
                        kind: SegmentKind::Program {
                            slot: program,
                            bind_group,
                        },
                        start: 0,
                        count: 1,
                        clip,
                        target,
                        space,
                        cover: region,
                    };
                    let extends = self
                        .segments
                        .last()
                        .is_some_and(|prev| joins(&prev.batch_item(), &segment.batch_item()));
                    let params = &self.layer_programs
                        [self.offscreen_passes[pass].program.unwrap() as usize]
                        .draw
                        .params;
                    let start = self.programs.push(program, extends, params, pos, size)?;
                    self.merge_or_push(Segment { start, ..segment });
                    return None;
                }
                // An advanced blend cannot ride the fixed-function stage, so this
                // layer's composite becomes one `AdvancedBlend` draw: it samples
                // both the layer and the bounded destination snapshot its capture
                // holds, evaluates the blend per fragment, and writes the result
                // with `Replace` — the destination is already in the fragment, so
                // the blend state must not mix it in twice. One draw, two textures,
                // no pass added, and the common `SrcOver` pipeline is left exactly
                // as it was.
                if let Some((mode, capture)) = self.offscreen_passes[pass].blend {
                    let cap = &self.backdrop_captures[capture];
                    let (roi, cap_used) = (cap.roi, cap.used);
                    let snapshot = cap
                        .sample
                        .expect("backdrop capture is realized before a blend composite lowers");
                    // The capture ROI can be shared with other isolated layers and
                    // is padded to a pooled size class, so the destination UVs are
                    // derived from where this layer's rect sits inside that ROI —
                    // the same derivation a blurred backdrop composite uses.
                    let sampled = self.transient.used_extent(snapshot);
                    let phys = self.transient.phys_extent(snapshot);
                    let cover = [
                        sampled[0] as f32 / phys[0] as f32,
                        sampled[1] as f32 / phys[1] as f32,
                    ];
                    let (bw, bh) = (
                        cap_used[0] as f32 / self.scale,
                        cap_used[1] as f32 / self.scale,
                    );
                    let rect = self.offscreen_passes[pass].rect;
                    // The layer opacity rides the blend instance rather than a
                    // composite tint: the fragment folds it into the source before
                    // evaluating the blend, which is where compositing math wants
                    // it (a blend of a half-transparent layer is not a half-faded
                    // blend of an opaque one).
                    let opacity = self.offscreen_passes[pass].opacity;
                    let ink = self.offscreen_passes[pass].ink;
                    let src_texture = self.transient.texture(sample);
                    let dst_texture = self.transient.texture(snapshot);
                    let bind_group = self.blend_bind_group_for(backend, src_texture, dst_texture);
                    let window = |r: Rect| {
                        [
                            (r.x - roi.x) / bw * cover[0],
                            (r.y - roi.y) / bh * cover[1],
                            r.w / bw * cover[0],
                            r.h / bh * cover[1],
                        ]
                    };
                    let mut instance = AdvancedBlendInstance {
                        rect_pos: instance.rect_pos,
                        rect_size: instance.rect_size,
                        uv_rect: [
                            instance.uv_pos[0],
                            instance.uv_pos[1],
                            instance.uv_size[0],
                            instance.uv_size[1],
                        ],
                        dst_rect: window(rect),
                        mode: mode.mode(),
                        opacity,
                        ..AdvancedBlendInstance::default()
                    };
                    if let Some(ink) = ink {
                        instance.mode = INK_MODE;
                        instance.light = rgba_array(ink.ink.light);
                        instance.dark = rgba_array(ink.ink.dark);
                        if let Some(glass) = ink.glass {
                            let glass = &self.material_records[glass as usize];
                            let r = glass.op.matrix.rows;
                            let row = |i: usize| [r[i][0], r[i][1], r[i][2], r[i][4]];
                            [instance.red, instance.green, instance.blue] =
                                [row(0), row(1), row(2)];
                            instance.adapt = glass
                                .adaptive_tint
                                .map_or([0.0; 4], |t| [t.r, t.g, t.b, t.a.clamp(0.0, 1.0)]);
                            instance.glass = window(glass.rect.intersect(roi));
                            instance.tone = [
                                glass.op.gamma,
                                glass.luminosity.amount.clamp(0.0, 1.0),
                                glass.luminosity.luminance.clamp(0.0, 1.0),
                                (glass.opacity * r[3][3]).clamp(0.0, 1.0),
                            ];
                        }
                    }
                    let start = self.advanced_blend_scratch.len() as u32;
                    self.advanced_blend_scratch.push(instance);
                    self.merge_or_push(Segment {
                        kind: SegmentKind::AdvancedBlend {
                            bind_group,
                            ink: ink.is_some(),
                        },
                        start,
                        count: 1,
                        clip,
                        target,
                        space,
                        cover: region,
                    });
                    return None;
                }
                // A layer whose color chain fused to a final op composites through
                // the color-transform pipeline instead of the plain image one: same
                // quad, same source texture, one extra matrix multiply in the
                // fragment shader — which is how an N-effect fusable chain costs
                // zero extra render-target passes. The op already
                // carries the layer opacity in its alpha row, so the composite's
                // tint has nothing left to say and is dropped.
                if let Some(op) = self.offscreen_passes[pass].color {
                    let start = self.color_transform_scratch.len() as u32;
                    self.color_transform_scratch.push(color_transform_instance(
                        op,
                        instance.rect_pos,
                        instance.rect_size,
                        instance.uv_pos,
                        instance.uv_size,
                    ));
                    self.merge_or_push(Segment {
                        kind: SegmentKind::ColorTransform { bind_group },
                        start,
                        count: 1,
                        clip,
                        target,
                        space,
                        cover: region,
                    });
                    return None;
                }
                let start = self.image_scratch.len() as u32;
                self.image_scratch.push(instance);
                self.merge_or_push(Segment {
                    kind: match self.offscreen_passes[pass].erase {
                        Some(by) => SegmentKind::Erase { bind_group, by },
                        None => SegmentKind::Image { bind_group },
                    },
                    start,
                    count: 1,
                    clip,
                    target,
                    space,
                    cover: region,
                });
            }
            StoreRef::GlyphRun(run) => {
                let e = self.scene.glyph_runs.run(run).expect("glyph run slot");
                let (atlas, lane) = (e.atlas, e.lane);
                let bind_group = self.bind_group_for(backend, atlas, self.sampler);
                let start = self.glyph_scratch.len() as u32;
                let e = self.scene.glyph_runs.run(run).expect("glyph run slot");
                for mut inst in e.instances() {
                    inst.rect_pos[0] -= origin[0];
                    inst.rect_pos[1] -= origin[1];
                    self.glyph_scratch.push(inst);
                }
                let count = self.glyph_scratch.len() as u32 - start;
                // A run is one instanced draw, and adjacent runs on the same
                // atlas join it — which is what collapses a page of text, and the
                // masked path fills that share the mask page, to a draw per atlas.
                self.merge_or_push(Segment {
                    kind: match lane {
                        crate::GlyphLane::CoverageA8 => SegmentKind::GlyphRun { bind_group },
                        crate::GlyphLane::Mtsdf => SegmentKind::MtsdfRun { bind_group },
                        crate::GlyphLane::Curves => SegmentKind::CurveRun { bind_group },
                    },
                    start,
                    count,
                    clip,
                    target,
                    space,
                    cover: region,
                });
            }
            StoreRef::Path(id) => {
                let (start, count) = self.place_path(backend, id, origin);
                placed = Some(start);
                match self.painted_bind_group(backend, id) {
                    None => self.push_mesh_segment(start, count, clip, target, space, region),
                    Some(bind_group) if count > 0 => self.merge_or_push(Segment {
                        kind: SegmentKind::PaintMesh { bind_group },
                        start,
                        count,
                        clip,
                        target,
                        space,
                        cover: region,
                    }),
                    Some(_) => {}
                }
            }
            StoreRef::Mesh(id) => {
                let (start, count) = self.place_mesh(backend, id, origin);
                placed = Some(start);
                self.push_mesh_segment(start, count, clip, target, space, region);
            }
            StoreRef::Lines(id) => {
                let (start, count, place) = self.place_lines(backend, id, origin);
                placed = Some(start);
                if count > 0 {
                    self.merge_or_push(Segment {
                        kind: SegmentKind::Lines { place },
                        start,
                        count,
                        clip,
                        target,
                        space,
                        cover: region,
                    });
                }
            }
            StoreRef::BackdropComposite { capture, slot } => {
                let capture = capture as usize;
                let (rect, opacity) = self.scene.backdrops[slot as usize];
                // The blurred backdrop, composited under the layer that asked
                // for it. Unlike a layer composite (whose texture *is* the
                // layer's ROI), a backdrop samples a sub-rect of a capture that
                // may be shared with other layers and padded by the blur reach,
                // so the UVs are derived here from the destination rect's
                // position inside the capture ROI.
                let cap = &self.backdrop_captures[capture];
                let (roi, used) = (cap.roi, cap.used);
                let sample = cap
                    .sample
                    .expect("backdrop capture is realized before its composite lowers");
                let bind_group = self.transient.bind_group(sample);
                // The sampled target's written sub-rect within its physical
                // (size-class rounded) extent: the capture ROI covers exactly
                // this fraction of the texture.
                let sampled = self.transient.used_extent(sample);
                let phys = self.transient.phys_extent(sample);
                let cover = [
                    sampled[0] as f32 / phys[0] as f32,
                    sampled[1] as f32 / phys[1] as f32,
                ];
                let (bw, bh) = (used[0] as f32 / self.scale, used[1] as f32 / self.scale);
                let instance = ImageInstance {
                    rect_pos: [rect.x - origin[0], rect.y - origin[1]],
                    rect_size: [rect.w, rect.h],
                    uv_pos: [
                        (rect.x - roi.x) / bw * cover[0],
                        (rect.y - roi.y) / bh * cover[1],
                    ],
                    uv_size: [rect.w / bw * cover[0], rect.h / bh * cover[1]],
                    color: [1.0, 1.0, 1.0, opacity],
                    ..ImageInstance::UNMASKED
                };
                let start = self.image_scratch.len() as u32;
                self.image_scratch.push(instance);
                self.merge_or_push(Segment {
                    kind: SegmentKind::Image { bind_group },
                    start,
                    count: 1,
                    clip,
                    target,
                    space,
                    cover: region,
                });
            }
            StoreRef::MaterialComposite { capture, material } => {
                let (capture, material) = (capture as usize, material as usize);
                // A frosted surface: the same shared capture a backdrop layer
                // samples, but composited through the material pipeline, which
                // folds the color transform, the grain, the rounded mask, and the
                // opacity into that one draw. No extra pass, no extra
                // target, and no capture of its own.
                let record = self.material_records[material];
                let cap = &self.backdrop_captures[capture];
                let (roi, used) = (cap.roi, cap.used);
                let sample = cap
                    .sample
                    .expect("backdrop capture is realized before its material composite lowers");
                let bind_group = self.transient.bind_group(sample);
                let sampled = self.transient.used_extent(sample);
                let phys = self.transient.phys_extent(sample);
                let cover = [
                    sampled[0] as f32 / phys[0] as f32,
                    sampled[1] as f32 / phys[1] as f32,
                ];
                let (bw, bh) = (used[0] as f32 / self.scale, used[1] as f32 / self.scale);
                let rect = record.rect;
                let instance = material_instance(
                    record,
                    [rect.x - origin[0], rect.y - origin[1]],
                    [rect.w, rect.h],
                    [
                        (rect.x - roi.x) / bw * cover[0],
                        (rect.y - roi.y) / bh * cover[1],
                    ],
                    [rect.w / bw * cover[0], rect.h / bh * cover[1]],
                );
                let start = self.material_scratch.len() as u32;
                self.material_scratch.push(instance);
                self.merge_or_push(Segment {
                    kind: SegmentKind::Material { bind_group },
                    start,
                    count: 1,
                    clip,
                    target,
                    space,
                    cover: region,
                });
            }
        }
        placed
    }

    /// Lay path `id`'s tessellation, colored and placed, in the resident
    /// buffers for pass `target` drawn from `origin`, as
    /// [`place_mesh`](Self::place_mesh) lays a mesh.
    pub(super) fn place_path<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        id: crate::scene::ids::PathId,
        origin: [f32; 2],
    ) -> (u32, u32) {
        let e = self.scene.paths.get(id).expect("path slot");
        let owner = Owner::Path(id.index());
        if let Some(ramp) = e.paint.ramp {
            self.meshes.forget(owner);
            return self.place_painted_path(backend, id, ramp, origin);
        }
        self.paint_meshes.forget(owner);
        // Color and place the retained colorless geometry here at
        // lowering: apply the per-primitive transform to position and
        // the per-primitive paint to color, producing the frozen
        // `MeshVertex` layout. The cached geometry stays colorless and
        // in its own local space, so a recolor/transform-only change
        // reuses it without re-tessellating, and a path lowered as
        // before draws from the vertices it left resident.
        let geo = &e.geometry;
        let [ox, oy] = e.xform.offset;
        let scale = e.xform.scale;
        let fill_col = e.paint.fill.map(rgba_array).unwrap_or([0.0; 4]);
        let stroke_col = e.paint.stroke_color.map(rgba_array).unwrap_or([0.0; 4]);
        let opacity = e.paint.opacity;
        // A fill's fringe moves its vertices by device pixels, so the
        // ramp is a pixel wide at this scale whatever bucket built it.
        let px = 1.0 / self.scale.max(1e-6);
        // Text's fill weights run below zero, one less their weight,
        // for the fragment to weigh its coverage by its ink.
        let text = e.paint.text;
        let lowered = Lowered::new(
            e.revision,
            fill_col.into_iter().chain(stroke_col).chain([
                opacity,
                ox,
                oy,
                scale,
                origin[0],
                origin[1],
                px,
                f32::from(u8::from(text)),
            ]),
        );
        self.meshes.place(
            backend,
            Owner::Path(id.index()),
            lowered,
            (geo.verts.len(), geo.indices.len()),
            |out| {
                // The fill's vertices, then the stroke's.
                let split = (geo.fill_vert_end as usize).min(geo.verts.len());
                for (range, mut col, ink) in [
                    (0..split, fill_col, text),
                    (split..geo.verts.len(), stroke_col, false),
                ] {
                    col[3] *= opacity;
                    for (o, v) in out[range.clone()].iter_mut().zip(&geo.verts[range]) {
                        *o = MeshVertex {
                            extrude: [v.dir[0] * px, v.dir[1] * px],
                            ..MeshVertex::new(
                                [
                                    (v.pos[0] * scale + ox) - origin[0],
                                    (v.pos[1] * scale + oy) - origin[1],
                                ],
                                col,
                                if ink { -1.0 - v.edge } else { v.edge },
                            )
                        };
                    }
                }
            },
            |indices, base| geo.indices.write_offset(indices, base),
        )
    }

    /// Lay path `id`'s tessellation, placed, in the paint buffers for pass
    /// `target` drawn from `origin`, each vertex's place in `ramp` taken
    /// where it lands, as [`place_path`](Self::place_path) lays one in its
    /// colors.
    fn place_painted_path<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        id: crate::scene::ids::PathId,
        ramp: PathRamp,
        origin: [f32; 2],
    ) -> (u32, u32) {
        let e = self.scene.paths.get(id).expect("path slot");
        let geo = &e.geometry;
        let [ox, oy] = e.xform.offset;
        let scale = e.xform.scale;
        let px = 1.0 / self.scale.max(1e-6);
        let alpha = ramp.alpha * e.paint.opacity;
        let lowered = Lowered::new(
            e.revision,
            ramp.map.into_iter().chain(ramp.conic).chain([
                ramp.lut_v,
                alpha,
                f32::from_bits(ramp.mode),
                ox,
                oy,
                scale,
                origin[0],
                origin[1],
                px,
            ]),
        );
        self.paint_meshes.place(
            backend,
            Owner::Path(id.index()),
            lowered,
            (geo.verts.len(), geo.indices.len()),
            |out| {
                for (o, v) in out.iter_mut().zip(&geo.verts) {
                    let at = [v.pos[0] * scale + ox, v.pos[1] * scale + oy];
                    let extrude = [v.dir[0] * px, v.dir[1] * px];
                    // The ramp is affine in position, so its place at each
                    // corner, where the fringe moves it, interpolates exactly.
                    *o = PaintVertex {
                        pos: [at[0] - origin[0], at[1] - origin[1]],
                        edge: v.edge,
                        extrude,
                        ramp: ramp.at([at[0] + extrude[0], at[1] + extrude[1]]),
                        conic: ramp.conic,
                        lut_v: ramp.lut_v,
                        alpha,
                        mode: ramp.mode,
                    };
                }
            },
            |indices, base| geo.indices.write_offset(indices, base),
        )
    }

    /// The gradient atlas's bind group, for a path a gradient paints.
    fn painted_bind_group<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        id: crate::scene::ids::PathId,
    ) -> Option<BindGroupId> {
        self.scene.paths.get(id)?.paint.ramp?;
        let lut = self.gradient_lut.texture();
        Some(self.bind_group_for(backend, lut, self.sampler))
    }

    /// Lay mesh `id`'s vertices and indices in their resident buffers for
    /// pass `target` drawn from `origin`: where its indices start, and how
    /// many it draws.
    pub(super) fn place_mesh<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        id: crate::scene::ids::MeshId,
        origin: [f32; 2],
    ) -> (u32, u32) {
        let e = self.scene.meshes.get(id).expect("mesh slot");
        let place = e.place;
        // A dithered mesh's straight alphas carry how the target
        // stores color in their whole part, two per code, the alpha
        // the fraction above: no valid alpha is past one.
        let lift = if e.dither {
            2.0 * dither_store(self.target_format) as f32
        } else {
            0.0
        };
        let lowered = Lowered::new(
            e.revision,
            place
                .scale
                .into_iter()
                .chain(place.offset)
                .chain(origin)
                .chain([lift]),
        );
        self.meshes.place(
            backend,
            Owner::Mesh(id.index()),
            lowered,
            (e.vertices.len(), e.indices.len()),
            |out| {
                let identity = place.is_identity();
                for (o, v) in out.iter_mut().zip(e.vertices.iter()) {
                    let pos = if identity { v.pos } else { place.apply(v.pos) };
                    let mut color = v.color;
                    if lift > 0.0 {
                        color[3] = color[3].clamp(0.0, 1.0) + lift;
                    }
                    *o = MeshVertex {
                        pos: [pos[0] - origin[0], pos[1] - origin[1]],
                        color,
                        ..*v
                    };
                }
            },
            |indices, base| {
                for (o, &i) in indices.iter_mut().zip(e.indices.iter()) {
                    *o = base + i;
                }
            },
        )
    }

    /// Lay line mesh `id` in the line buffers, as [`place_mesh`] lays a
    /// mesh: where its indices start, how many it draws, and where its draw
    /// puts its positions.
    ///
    /// [`place_mesh`]: Self::place_mesh
    pub(super) fn place_lines<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        id: crate::scene::ids::MeshId,
        origin: [f32; 2],
    ) -> (u32, u32, MeshPlace) {
        let e = self.scene.lines.get(id).expect("line slot");
        let (start, count) = self.line_meshes.place(
            backend,
            Owner::Mesh(id.index()),
            Lowered::new(e.revision, []),
            (e.vertices.len(), e.indices.len()),
            |out| out.copy_from_slice(&e.vertices),
            |indices, base| {
                for (o, &i) in indices.iter_mut().zip(e.indices.iter()) {
                    *o = base + i;
                }
            },
        );
        // The pass's origin moves the positions as the place does.
        let place = e.mapping().then(MeshPlace {
            scale: [1.0, 1.0],
            offset: [-origin[0], -origin[1]],
        });
        (start, count, place)
    }

    /// The frame's counters, as they stand after the last
    /// [`upload`](Self::upload).
    ///
    /// Every [`Segment`] maps 1:1 to a draw command across all passes
    /// (composites included), so `draw_calls`, `batches`, and `render_chunks`
    /// all equal the segment count today; a scene whose nodes did not change
    /// lowers to the same segments and keeps them fixed. `instances` sums each
    /// segment's `count`. `pipeline_switches` and `texture_binding_switches`
    /// walk the segments in submission order and count the transitions between
    /// adjacent draws. `uploaded_ranges` and `gpu_upload_bytes` come from the
    /// pool syncs. `offscreen_passes` and `transient_target_bytes` come from
    /// this frame's translucent-layer passes. `render_passes`,
    /// `render_pass_merges`, `culled_render_passes`, and `render_graph_compiles`
    /// come from the compiled pass plan. `shader_pipeline_creations` is the
    /// fixed prewarm count (no runtime compile). The counters with no
    /// source in this layer stay 0 with their meaning fixed (see [`FrameStats`]).
    /// Every layer plan this frame's walk produced, in stream order.
    /// A plan names the reasons the layer was requested for, the ladder rungs that
    /// fired, and the reasons that survived — so an inspector or a test can show
    /// *why* a group cost an offscreen pass, reading exactly the values the
    /// renderer decided on.
    pub fn layer_plans(&self) -> &[LayerPlan] {
        &self.layer_plans
    }

    /// One entry per backdrop capture this frame, in capture order:
    /// the ROI its dependency is scoped to, that dependency's revision, and whether
    /// it moved since the previous frame. This is how "only that effect's ROI is
    /// dirty" is observed — two frosted panels over unrelated content report
    /// independent `dirty` flags.
    pub fn backdrop_dependencies(&self) -> &[BackdropDependency] {
        &self.backdrop_dependencies
    }

    /// Release rebuildable GPU memory the current scene does not use: pooled
    /// offscreen targets the last frame left unclaimed, and the frame kept
    /// for a drawable that keeps none. Called on an OS memory warning; the
    /// next frame recreates whatever it needs. Returns the bytes released.
    pub fn trim_caches<B: GpuBackend>(&mut self, backend: &mut B) -> usize {
        let kept = self
            .output
            .as_mut()
            .map_or(0, |output| output.release(backend));
        self.transient.trim_idle(backend) + kept
    }

    /// Destroy a texture the caller owns together with every bind group this
    /// renderer cached for it, so a retired atlas plane leaves no binding that
    /// still names it. The next paint that samples a replacement texture binds
    /// it afresh.
    pub fn release_texture<B: GpuBackend>(&mut self, backend: &mut B, texture: TextureId) {
        self.set_texture_light(texture, None);
        self.present.forget_texture(texture);
        self.programs.release_texture(backend, texture);
        self.texture_bindings
            .release(texture, |bind_group| backend.destroy_bind_group(bind_group));
        self.texture_tables.release(backend, texture);
        self.blend_bindings.retain(|bb| {
            if bb.source != texture && bb.destination != texture {
                return true;
            }
            backend.destroy_bind_group(bb.bind_group);
            false
        });
        backend.destroy_texture(texture);
    }

    /// What the renderer holds on the device. Cold path: it reads its own
    /// pools and caches.
    pub fn resources(&self) -> crate::RenderResources {
        let pools = [
            self.quad_pool.bytes(),
            self.analytic_rrect_pool.bytes(),
            self.analytic_ellipse_pool.bytes(),
            self.analytic_capsule_pool.bytes(),
            self.analytic_line_pool.bytes(),
            self.image_pool.bytes(),
            self.glyph_pool.bytes(),
            self.gradient_pool.bytes(),
            self.analytic_shadow_pool.bytes(),
            self.blur_pool.bytes(),
            self.color_transform_pool.bytes(),
            self.advanced_blend_pool.bytes(),
            self.projected_pool.bytes(),
            self.material_pool.bytes(),
            self.layer_filter_pool.bytes(),
            self.meshes.bytes(),
            self.line_meshes.bytes(),
            self.paint_meshes.bytes(),
        ];
        let programs = self.programs.buffer_bytes();
        let transient = self.transient.stats();
        let texel = |format: viso_gpu::TextureFormat| format.bytes_per_texel() as u64;
        crate::RenderResources {
            pipelines: SHADER_PIPELINE_PREWARM_COUNT,
            programs: self.programs.installed() as u32,
            program_pipelines: self.programs.pipelines() as u32,
            buffers: pools.iter().filter(|&&b| b > 0).count() as u32
                + self.programs.installed() as u32,
            buffer_bytes: pools.iter().sum::<u64>() + programs,
            gradient_lut_bytes: u64::from(crate::gradient_lut::LUT_WIDTH)
                * u64::from(self.gradient_lut.rows())
                * texel(self.gradient_lut.format()),
            mask_page_bytes: self.mask_pages.bytes(),
            masks: self.mask_cache.len() as u32,
            transient_targets: transient.targets as u32,
            transient_bytes: transient.pool_bytes as u64,
            transient_peak_bytes: transient.peak_bytes as u64,
        }
    }

    pub fn frame_stats(&self) -> FrameStats {
        let ingest = self.scene.ingest_stats;

        // Walk the draw segments in submission order, counting a pipeline switch
        // whenever the pipeline family changes between adjacent draws and a
        // texture-binding switch whenever the bound texture set changes. The
        // first draw is a switch on entry from the cleared state.
        let mut pipeline_switches = 0u32;
        let mut texture_binding_switches = 0u32;
        // A program draw's pipeline is its program's, so two programs side by
        // side switch pipelines though they share a family.
        type Pipeline = (BatchFamily, Option<ProgramSlot>);
        let mut prev: Option<(Pipeline, Option<BindGroupId>)> = None;
        for seg in &self.draws {
            let family = (seg.kind.family(), seg.kind.program());
            let binding = seg.kind.resource();
            match prev {
                None => {
                    pipeline_switches += 1;
                    if binding.is_some() {
                        texture_binding_switches += 1;
                    }
                }
                Some((prev_family, prev_binding)) => {
                    if prev_family != family {
                        pipeline_switches += 1;
                    }
                    if prev_binding != binding {
                        texture_binding_switches += 1;
                    }
                }
            }
            prev = Some((family, binding));
        }
        let batch_breaks = BatchBreaks::of(&self.draws);

        // Bytes each kind of pass addresses: the pooled target's physical extent
        // (its size class), summed per pass. Aliasing means these sums are not an
        // occupancy figure — `transient` reports that separately.
        let transient_target_bytes = self
            .offscreen_passes
            .iter()
            .filter_map(|p| p.base)
            .map(|base| {
                let [w, h] = self.transient.phys_extent(base);
                w as usize * h as usize * 4
            })
            .sum();
        let blur_target_bytes = self
            .blur_passes
            .iter()
            .map(|p| (p.viewport[0] as usize) * (p.viewport[1] as usize) * 4)
            .sum();
        let transient = self.transient.stats();
        let graph = self.graph.stats();

        FrameStats {
            // Each blur rung and each non-final color op is one full-target draw
            // beyond the segment-derived draws, so both add to the draw and
            // instance totals. The *final* color op is not counted here: it rides
            // the composite, which is already a segment.
            draw_calls: self.draws.len() + self.blur_passes.len() + self.color_passes.len(),
            instances: self.draws.iter().map(|s| s.count as usize).sum::<usize>()
                + self.blur_passes.len()
                + self.color_passes.len(),
            visible_primitives: ingest.visible_primitives,
            dirty_primitives: ingest.dirty_primitives,
            quad_instances: ingest.quad_instances,
            glyph_instances: ingest.glyph_instances,
            path_tessellations: ingest.path_tessellations,
            path_jobs: self.path_jobs,
            batches: self.draws.len(),
            render_chunks: self.draws.len(),
            pipeline_switches,
            texture_binding_switches,
            batch_breaks,
            uploaded_ranges: self.uploaded_ranges,
            offscreen_passes: self.offscreen_passes.len(),
            transient_target_bytes,
            blur_passes: self.blur_passes.len() as u32,
            blur_target_bytes,
            color_effect_ops: self.color_ops.len() as u32,
            color_transform_passes: self.color_passes.len() as u32,
            backdrop_captures: self.backdrop_captures.len() as u32,
            backdrop_capture_pixels: self
                .backdrop_captures
                .iter()
                .map(|c| (c.used[0] as usize) * (c.used[1] as usize))
                .sum(),
            blend_isolations: self.blend_isolations,
            material_composites: self.material_records.len() as u32,
            native_material_regions: self.native_material_regions.len() as u32,
            layers_planned: self.layers_planned,
            layers_eliminated: self.layers_eliminated,
            opacity_folds: self.opacity_folds,
            backdrop_dirty_rois: self.backdrop_dirty_rois,
            transient_peak_bytes: transient.peak_bytes,
            transient_pool_bytes: transient.pool_bytes,
            transient_target_allocations: transient.allocations,
            transient_targets: transient.targets,
            render_passes: graph.passes as usize,
            render_pass_merges: graph.merges,
            culled_render_passes: graph.culled,
            render_graph_compiles: graph.compiles,
            shader_pipeline_creations: SHADER_PIPELINE_PREWARM_COUNT,
            // Masks rasterized into the page this frame: cold builds,
            // re-rasters after a key change, and re-blits after a repack.
            clip_mask_builds: self.mask_builds_this_frame,
            // Offscreen children the tight ROI excluded this frame.
            culled_primitives: self.culled_this_frame,
            shader_instances: ingest.shader_instances,
            clock_instances: self.programs.clock_instances(),
            program_draws_dropped: self.program_draws_dropped,
            programs: self.programs.installed() as u32,
            program_pipelines: self.programs.pipelines() as u32,
            // Counters no stage lights up yet; meaning fixed, value 0.
            instance_rebuilds: 0,
            gpu_upload_bytes: self.gpu_upload_bytes,
            // The vector lane is CPU tessellation for every scene this renderer
            // draws, and no backend offers a dispatch encoder.
            compute_dispatches: 0,
            // Every draw carries its own counts: culling is the per-primitive bounds
            // test above, and no backend reads draw arguments from memory.
            indirect_draws: 0,
        }
    }

    /// A snapshot of the retained scene's revision planes, as they
    /// stand after the last [`upload`](Self::upload).
    ///
    /// Each plane is an independent monotone counter the ingest diff bumps only
    /// when the change it names actually moved — a recolor advances `paint` and
    /// leaves `geometry` where it was. Comparing two snapshots across frames
    /// tells a consumer (or a test, or Studio) exactly which dimension of the
    /// scene changed. Cold-path introspection only; not read on the hot path.
    pub fn scene_revisions(&self) -> crate::scene::revision::Revisions {
        self.scene.revisions
    }

    /// The frame's draw segments, for the cold-path batch introspection surface
    /// ([`inspect_batches`](Self::inspect_batches)). Read in the same window as
    /// [`frame_stats`](Self::frame_stats).
    pub(crate) fn segments_snapshot(&self) -> &[Segment] {
        &self.segments
    }

    /// The draws the segments fold into, in the order the encoder issues
    /// them.
    pub(crate) fn draws_snapshot(&self) -> &[Segment] {
        &self.draws
    }

    /// Where the paths' and meshes' vertices and indices lie resident.
    pub(crate) fn resident_meshes(&self) -> &ResidentMeshes {
        &self.meshes
    }

    /// The gradient-painted paths' resident buffers, for introspection.
    pub(crate) fn resident_paint_meshes(&self) -> &ResidentMeshes<PaintVertex> {
        &self.paint_meshes
    }

    /// Whether `store` is a path a gradient paints, drawn from the paint
    /// buffers.
    pub(crate) fn is_painted_path(&self, store: StoreRef) -> bool {
        match store {
            StoreRef::Path(id) => self
                .scene
                .paths
                .get(id)
                .is_some_and(|e| e.paint.ramp.is_some()),
            _ => false,
        }
    }

    /// The retained scene, for the cold-path primitive introspection surface
    /// ([`inspect_primitives`](Self::inspect_primitives)). Read in the same
    /// window as [`frame_stats`](Self::frame_stats): the paint-order record
    /// holds the frame just lowered.
    pub(crate) fn scene_snapshot(&self) -> &Scene {
        &self.scene
    }

    /// The user programs, for the introspection walks that replay where their
    /// instances land.
    pub(crate) fn program_table(&self) -> &ProgramTable {
        &self.programs
    }

    /// The program a recorded entry draws and its instance stride, for a
    /// user-program draw whose program is installed.
    pub(crate) fn entry_program(&self, store: StoreRef) -> Option<(ProgramSlot, u32)> {
        let StoreRef::Shader(id) = store else {
            return None;
        };
        let slot = self.scene.shaders.get(id)?.program;
        let (_, layout) = self.programs.get(slot)?;
        Some((slot, layout.stride))
    }

    /// The batch key of a recorded entry of `family` drawing into `target`
    /// and binding `resource`: the program's slot folded in for a program
    /// draw, as [`Segment::batch_item`] folds it.
    pub(crate) fn entry_key(
        &self,
        family: BatchFamily,
        target: BatchTarget,
        store: StoreRef,
        resource: Option<BindGroupId>,
    ) -> BatchKey {
        let key = BatchKey::pack(family, target, resource);
        match self.entry_program(store) {
            Some((slot, _)) => key.with_program(slot.0),
            None => key,
        }
    }

    /// The resource a recorded paint-order entry samples, or `None` for the
    /// families that bind none (quads, analytics, meshes).
    ///
    /// For the cold-path introspection walks: the bind group is part
    /// of the batch key, so a walk that ignored the resource would merge
    /// two adjacent images of *different* textures and drift from the segment
    /// list. Read-only, so it cannot intern a real `BindGroupId` — it reports the
    /// inputs a bind group is built from instead, which is enough because equality
    /// is all a merge decision asks.
    pub(crate) fn sampled_source(&self, store: StoreRef) -> Option<SampledSource> {
        match store {
            StoreRef::Image(id) => {
                let e = self.scene.images.get(id).expect("image slot");
                Some(SampledSource::Texture(e.texture, e.sampler))
            }
            StoreRef::Gradient(id) => {
                let e = self.scene.gradients.get(id).expect("gradient slot");
                Some(SampledSource::Covered(e.texture, e.cover))
            }
            StoreRef::Path(_) if self.is_painted_path(store) => Some(SampledSource::Texture(
                self.gradient_lut.texture(),
                SamplerDesc::LINEAR_CLAMP,
            )),
            StoreRef::GlyphRun(run) => {
                let e = self.scene.glyph_runs.run(run).expect("glyph run slot");
                Some(SampledSource::Texture(e.atlas, SamplerDesc::LINEAR_CLAMP))
            }
            StoreRef::Shader(id) => {
                let e = self.scene.shaders.get(id).expect("shader slot");
                let (_, layout) = self.programs.get(e.program)?;
                (!layout.textures.is_empty() || !layout.samplers.is_empty())
                    .then_some(SampledSource::Program(e.program, e.textures))
            }
            StoreRef::Composite { pass, .. } => self.offscreen_passes[pass as usize]
                .sample
                .map(SampledSource::Transient),
            StoreRef::BackdropComposite { capture, .. }
            | StoreRef::MaterialComposite { capture, .. } => self.backdrop_captures
                [capture as usize]
                .sample
                .map(SampledSource::Transient),
            _ => None,
        }
    }

    /// Which pipeline offscreen pass `pass`'s closing composite lowers through.
    ///
    /// The same three-way choice [`lower_entry`](Self::lower_entry) makes,
    /// exposed for the introspection walks: the family drives the merge decision,
    /// and the pipelines spend different instance scratch, so a walk that assumed
    /// every composite is a plain image draw would misattribute both.
    pub(crate) fn composite_lowering(&self, pass: usize) -> CompositeLowering {
        let p = &self.offscreen_passes[pass];
        if p.projection.is_some() {
            CompositeLowering::Projected
        } else if p.program.is_some() {
            CompositeLowering::Program
        } else if p.blend.is_some() {
            CompositeLowering::AdvancedBlend
        } else if p.erase.is_some() {
            CompositeLowering::Erase
        } else if p.color.is_some() {
            CompositeLowering::ColorTransform
        } else {
            CompositeLowering::Image
        }
    }

    /// The Quad pipeline handle, for batch introspection.
    pub(crate) fn quad_pipeline_id(&self) -> PipelineId {
        self.quad_pipeline
    }

    /// The AnalyticRRect pipeline handle, for batch introspection.
    pub(crate) fn analytic_rrect_pipeline_id(&self) -> PipelineId {
        self.analytic_rrect_pipeline
    }

    /// The AnalyticEllipse pipeline handle, for batch introspection.
    pub(crate) fn analytic_ellipse_pipeline_id(&self) -> PipelineId {
        self.analytic_ellipse_pipeline
    }

    /// The AnalyticCapsule pipeline handle, for batch introspection.
    pub(crate) fn analytic_capsule_pipeline_id(&self) -> PipelineId {
        self.analytic_capsule_pipeline
    }

    /// The AnalyticLine pipeline handle, for batch introspection.
    pub(crate) fn analytic_line_pipeline_id(&self) -> PipelineId {
        self.analytic_line_pipeline
    }

    /// The pipeline an image draw binding `bind_group` runs: the table
    /// program where it is a texture table.
    pub(crate) fn image_pipeline_for(&self, bind_group: BindGroupId) -> PipelineId {
        self.texture_tables
            .pipeline_for(bind_group)
            .unwrap_or(self.image_pipeline)
    }

    /// The erasing image pipeline handle, for batch introspection.
    pub(crate) fn erase_pipeline_id(&self) -> PipelineId {
        self.erase_pipeline
    }

    /// The destination-in image pipeline handle, for batch introspection.
    pub(crate) fn keep_pipeline_id(&self) -> PipelineId {
        self.keep_pipeline
    }

    /// The GlyphRun pipeline handle, for batch introspection.
    pub(crate) fn glyph_pipeline_id(&self) -> PipelineId {
        self.glyph_pipeline
    }

    /// The Mtsdf pipeline handle, for batch introspection.
    pub(crate) fn mtsdf_pipeline_id(&self) -> PipelineId {
        self.mtsdf_pipeline
    }

    /// The curve pipeline handle, for batch introspection.
    pub(crate) fn curves_pipeline_id(&self) -> PipelineId {
        self.curves_pipeline
    }

    /// The Mesh pipeline handle, for batch introspection.
    pub(crate) fn mesh_pipeline_id(&self) -> PipelineId {
        self.mesh_pipeline
    }

    /// The packed-line pipeline's id.
    pub(crate) fn line_pipeline_id(&self) -> PipelineId {
        self.line_pipeline
    }

    /// The gradient-painted path pipeline's id.
    pub(crate) fn paint_pipeline_id(&self) -> PipelineId {
        self.paint_pipeline
    }

    /// The Gradient pipeline handle, for batch introspection.
    pub(crate) fn gradient_pipeline_id(&self) -> PipelineId {
        self.gradient_pipeline
    }

    /// The AnalyticShadow pipeline handle, for batch introspection.
    pub(crate) fn analytic_shadow_pipeline_id(&self) -> PipelineId {
        self.analytic_shadow_pipeline
    }

    /// The ColorTransform pipeline handle, for batch introspection.
    pub(crate) fn color_transform_pipeline_id(&self) -> PipelineId {
        self.color_transform_pipeline
    }

    /// The AdvancedBlend pipeline handle, for batch introspection.
    pub(crate) fn advanced_blend_pipeline_id(&self) -> PipelineId {
        self.advanced_blend_pipeline
    }

    /// The ink pipeline handle, for batch introspection.
    pub(crate) fn ink_pipeline_id(&self) -> PipelineId {
        self.ink_pipeline
    }

    /// The Projected pipeline handle, for batch introspection.
    pub(crate) fn projected_pipeline_id(&self) -> PipelineId {
        self.projected_pipeline
    }

    /// The MaterialComposite pipeline handle, for batch introspection.
    pub(crate) fn material_pipeline_id(&self) -> PipelineId {
        self.material_pipeline
    }

    /// The regions this frame reserved for the platform's own material, in
    /// paint order, valid until the next [`upload`](Self::upload).
    ///
    /// The platform layer reads this to place, size and round its native material
    /// views. Each region carries geometry plus the *generic* parameters the surface
    /// authored — the mapping to a platform material name lives above this crate, so
    /// no platform-private material API reaches the render IR.
    pub fn native_material_regions(&self) -> &[NativeMaterialRegion] {
        &self.native_material_regions
    }

    /// Add `segment` to the batch list, merging it into the previous segment
    /// when the planner says the two [`joins`], otherwise opening a new draw.
    ///
    /// This is the one merge site: the quad run in [`Self::lower_from_scene`],
    /// the mesh run in [`Self::push_mesh_segment`], and the batch dump in
    /// `inspect_primitives` all route their adjacency decision through the same
    /// [`joins`] predicate over [`BatchItem`]s, so the emitted segment
    /// boundaries can never drift from what introspection reports. A merge grows
    /// the previous segment's `count` by the incoming one's; the two always
    /// share a family buffer, so their geometry is already contiguous.
    ///
    /// A segment of the open one's kind and target packs the same key, so the
    /// common run — quad after quad — compares the fields alone, to the same
    /// answer.
    fn merge_or_push(&mut self, segment: Segment) {
        if let Some(entry) = self.piece_entry
            && segment.target == PassTarget::Main
        {
            self.pieces.push((entry, segment));
        }
        let joined = self.segments.last().is_some_and(|prev| {
            // Segments join only over consecutive instances or indices: a path
            // or mesh draws from where it lies resident, which need not follow
            // the last.
            if matches!(
                segment.kind,
                SegmentKind::Mesh | SegmentKind::Lines { .. } | SegmentKind::PaintMesh { .. }
            ) && prev.start + prev.count != segment.start
            {
                return false;
            }
            if prev.kind == segment.kind && prev.target == segment.target {
                let joined = segment.kind.family().mergeable()
                    && prev.clip == segment.clip
                    && prev.space == segment.space;
                debug_assert_eq!(joined, joins(&prev.batch_item(), &segment.batch_item()));
                joined
            } else {
                joins(&prev.batch_item(), &segment.batch_item())
            }
        });
        match self.segments.last_mut() {
            Some(prev) if joined => {
                prev.count += segment.count;
                prev.cover = match (prev.cover, segment.cover) {
                    (Some(a), Some(b)) => Some(a.union(b)),
                    _ => None,
                };
            }
            _ => self.segments.push(segment),
        }
    }

    /// The region paint-order entry `index` may touch in the space of a pass
    /// drawn from `origin`: its paint bounds, or the extent of its content
    /// when it records none, grown by how far its vertices extrude and by a
    /// pixel of antialiasing. `None` when neither is known.
    fn entry_cover(&self, entry: &PaintEntry, index: usize, origin: [f32; 2]) -> Option<Rect> {
        let paint = entry.bounds.paint;
        let rect = match paint.has_area() {
            true => paint,
            false => self.scene.key(index).1?,
        };
        let fringe = 1.0 / self.scale.min(1.0);
        let rect = rect.inflate(self.scene.reach(index) + fringe);
        Some(Rect::new(
            rect.x - origin[0],
            rect.y - origin[1],
            rect.w,
            rect.h,
        ))
    }

    /// Fold the segments into the draws the encoder issues, [`PLAN_CHUNK`]
    /// segments at a time: a segment joins an earlier draw of its chunk past
    /// others it does not overlap ([`plan`]).
    fn plan_draws(&mut self) {
        let mut draws = std::mem::take(&mut self.draws);
        draws.clear();
        self.plan_chunks.clear();
        let mut at = 0;
        while at < self.segments.len() {
            let end = (at + PLAN_CHUNK).min(self.segments.len());
            let made = self.plan_range(at..end, &mut draws);
            self.plan_chunks.push(PlanChunk {
                segments: (end - at) as u32,
                draws: made,
                stale: false,
            });
            at = end;
        }
        self.draws = draws;
        self.plan_stale = false;
    }

    /// Note that segments `x..y` became `len` new ones: the chunks they fell
    /// in become one stale chunk, planned again by [`Self::plan_stale_chunks`].
    /// A splice of many runs plans each chunk once, however many runs it held.
    fn replan(&mut self, x: usize, y: usize, len: usize) {
        // The chunks the old segments `x..y` lie in, or the one an insertion
        // lands in.
        let (mut first, mut seg) = (None, 0usize);
        let (mut last, mut end_seg, mut draws) = (0, 0, 0);
        for (i, c) in self.plan_chunks.iter().enumerate() {
            let next = seg + c.segments as usize;
            let touched = next > x && seg < y.max(x + 1);
            if touched || (i + 1 == self.plan_chunks.len() && first.is_none()) {
                if first.is_none() {
                    first = Some((i, seg));
                }
                (last, end_seg) = (i, next);
                draws += c.draws;
            } else if first.is_some() {
                break;
            }
            seg = next;
        }
        let Some((first, a)) = first else {
            return self.plan_draws();
        };
        let stale = PlanChunk {
            segments: (end_seg + len - (y - x) - a) as u32,
            draws,
            stale: true,
        };
        self.plan_chunks.splice(first..=last, [stale]);
        self.plan_stale = true;
    }

    /// Plan the stale chunks again, [`PLAN_CHUNK`] segments at a time, and
    /// keep every other chunk's draws.
    fn plan_stale_chunks(&mut self) {
        if !std::mem::take(&mut self.plan_stale) {
            return;
        }
        let old = std::mem::take(&mut self.draws);
        let old_chunks = std::mem::take(&mut self.plan_chunks);
        let mut draws = std::mem::take(&mut self.replanned);
        let mut chunks = std::mem::take(&mut self.plan_scratch);
        draws.clear();
        chunks.clear();
        let (mut seg, mut drawn) = (0usize, 0usize);
        for c in &old_chunks {
            let end = seg + c.segments as usize;
            if c.stale {
                let mut at = seg;
                while at < end {
                    let to = (at + PLAN_CHUNK).min(end);
                    let made = self.plan_range(at..to, &mut draws);
                    chunks.push(PlanChunk {
                        segments: (to - at) as u32,
                        draws: made,
                        stale: false,
                    });
                    at = to;
                }
            } else {
                draws.extend_from_slice(&old[drawn..drawn + c.draws as usize]);
                chunks.push(*c);
            }
            seg = end;
            drawn += c.draws as usize;
        }
        self.draws = draws;
        self.plan_chunks = chunks;
        self.replanned = old;
        self.plan_scratch = old_chunks;
    }

    /// Fold segments `range` on their own onto the end of `out`; how many
    /// draws they made.
    fn plan_range(&mut self, range: std::ops::Range<usize>, out: &mut Vec<Segment>) -> u32 {
        let base = range.start;
        self.plan_runs.clear();
        self.plan_runs
            .extend(self.segments[range].iter().map(Segment::run));
        plan(
            &self.plan_runs,
            &mut self.plan_out,
            &mut self.plan_of,
            &mut self.plan_covers,
        );
        let segments = &self.segments;
        out.extend(self.plan_out.iter().map(|d| Segment {
            start: d.run.start,
            count: d.run.count,
            cover: d.run.cover,
            ..segments[base + d.first as usize]
        }));
        self.plan_out.len() as u32
    }

    /// The draw each segment lands in, planned again chunk by chunk as the
    /// encoder's draws were. Cold: for introspection.
    pub(crate) fn segment_draws(&self) -> Vec<u32> {
        let (mut runs, mut draws, mut of) = (Vec::new(), Vec::new(), Vec::new());
        let mut covers = Covers::default();
        let mut out = Vec::with_capacity(self.segments.len());
        let (mut seg, mut base) = (0, 0);
        for c in &self.plan_chunks {
            let end = seg + c.segments as usize;
            runs.clear();
            runs.extend(self.segments[seg..end].iter().map(Segment::run));
            plan(&runs, &mut draws, &mut of, &mut covers);
            out.extend(of.iter().map(|d| base + d));
            seg = end;
            base += c.draws;
        }
        out
    }

    /// Push (or extend) a mesh segment covering `count` indices at `index_start`.
    /// Adjacent meshes sharing the same batch key and clip merge into one
    /// indexed draw.
    fn push_mesh_segment(
        &mut self,
        index_start: u32,
        count: u32,
        clip: Option<Rect>,
        target: PassTarget,
        space: Space,
        cover: Option<Rect>,
    ) {
        if count == 0 {
            return;
        }
        self.merge_or_push(Segment {
            kind: SegmentKind::Mesh,
            start: index_start,
            count,
            clip,
            target,
            space,
            cover,
        });
    }

    /// The active `(clip, target, origin)` from the top of the layer stack:
    /// the effective clip in the segment's own space (world space for the main
    /// pass, texture-local for an offscreen pass), the pass its segments route
    /// to, and the origin subtracted from geometry positions.
    ///
    /// The stored `LayerEntry.clip` is world-space; for an offscreen layer we
    /// return it shifted into the texture's local space (origin subtracted) so
    /// the scissor lines up with that pass's viewport.
    fn active(&self) -> (Option<Rect>, PassTarget, [f32; 2]) {
        match self.layer_stack.last() {
            Some(entry) => {
                let clip = Rect {
                    x: entry.clip.x - entry.origin[0],
                    y: entry.clip.y - entry.origin[1],
                    w: entry.clip.w,
                    h: entry.clip.h,
                };
                (Some(clip), entry.target, entry.origin)
            }
            None => (None, PassTarget::Main, [0.0, 0.0]),
        }
    }

    /// The moving clip chain whatever is drawn right now follows.
    fn active_chain(&self) -> u32 {
        self.layer_stack
            .last()
            .map_or(NO_CHAIN, |entry| entry.chain)
    }

    /// The innermost rounded clip whatever is drawn right now keeps to in its
    /// pass.
    fn active_round(&self) -> u32 {
        self.layer_stack
            .last()
            .map_or(NO_ROUND, |entry| entry.round)
    }

    /// The context whatever is drawn right now is lowered under: the active
    /// clip, target and origin, the space it follows, and the group opacity
    /// folded into it.
    fn emit_context(&self) -> EmitContext {
        let (clip, target, origin) = self.active();
        EmitContext {
            clip,
            offscreen: match target {
                PassTarget::Main => None,
                PassTarget::Offscreen(idx) => Some(idx as u32),
                // A capture pass is never on the layer stack: it re-renders
                // entries the walk already recorded, at lowering time.
                PassTarget::Capture(_) => None,
            },
            origin,
            space: self
                .transforms
                .space(self.active_chain(), self.active_round()),
            fold: self.active_fold(),
        }
    }

    /// The group opacity folded into whatever is drawn right now:
    /// the innermost layer's accumulated fold factor, or `1.0` at the top level.
    /// Kept out of [`active`](Renderer::active) because every caller of that
    /// function wants the clip/target triple and only the drawable arms multiply
    /// this in.
    fn active_fold(&self) -> f32 {
        match self.layer_stack.last() {
            Some(entry) => entry.fold_opacity,
            None => 1.0,
        }
    }

    /// The surface pass's world-space rect in physical pixels: the clamp every
    /// ROI is intersected with, so no capture or layer target is ever larger than
    /// the window.
    fn surface_rect(&self) -> Rect {
        Rect {
            x: 0.0,
            y: 0.0,
            w: self.surface_size[0],
            h: self.surface_size[1],
        }
    }

    /// `rect`, in logical points, grown to the physical pixel grid, so a
    /// target of it holds whole texels that land on whole surface pixels.
    fn snap(&self, rect: Rect) -> Rect {
        snap(rect, self.scale)
    }

    /// Logical `rect` in physical pixels.
    fn physical(&self, rect: Rect) -> Rect {
        Rect {
            x: rect.x * self.scale,
            y: rect.y * self.scale,
            w: rect.w * self.scale,
            h: rect.h * self.scale,
        }
    }

    /// The device scale as a mask key holds it, in 64ths: a coverage mask
    /// rasterized at one scale is not the mask of another.
    fn scale_q(&self) -> u32 {
        (self.scale * 64.0).round() as u32
    }

    /// The texels a target of the snapped logical `rect` holds.
    fn texels(&self, rect: Rect) -> [u32; 2] {
        let texels = |len: f32| ((len * self.scale).round() as u32).max(1);
        [texels(rect.w), texels(rect.h)]
    }

    /// The extent of `target`'s texture in logical points: the viewport that
    /// maps geometry drawn into it, in logical points, onto its texels.
    fn logical_extent(&self, target: TargetId) -> [f32; 2] {
        let phys = self.transient.phys_extent(target);
        [phys[0] as f32 / self.scale, phys[1] as f32 / self.scale]
    }

    /// The capture ROI a backdrop layer over `world_clip` requires: its clip
    /// inflated by the blur's reach (`BLUR_RADIUS_SIGMAS * sigma` — the widest tap
    /// offset the ladder can read, so the visible sub-rect is never contaminated
    /// by the target's transparent border) intersected with the surface. Never the
    /// whole screen: "capture only the required ROI". `None` when the
    /// padded clip misses the surface entirely, in which case no capture is made.
    fn backdrop_roi(&self, world_clip: Rect, sigma: f32) -> Option<Rect> {
        let reach = (BLUR_RADIUS_SIGMAS * sigma).ceil();
        let padded = Rect {
            x: world_clip.x - reach,
            y: world_clip.y - reach,
            w: world_clip.w + 2.0 * reach,
            h: world_clip.h + 2.0 * reach,
        };
        let roi = padded.intersect(self.surface_rect());
        (roi.w > 0.0 && roi.h > 0.0).then_some(roi)
    }

    /// Join `roi` into the most recent backdrop capture group when the two are
    /// compatible, or open a new group; returns the capture index.
    ///
    /// This is what keeps "N frosted panels = N full-screen captures + N blurs"
    /// from being the default: a row of panels over the same background shares one
    /// capture, one blur ladder, and gets one composite each. Joining requires all
    /// three of
    ///
    /// - the same sigma (a shared ladder can only realize one sigma);
    /// - nothing drawn between the two panels that a shared capture would sample
    ///   but the individual captures would not (see
    ///   [`backdrop_group_blocked`](Self::backdrop_group_blocked)) — a widget
    ///   painted *over* the first panel must not reappear under the second;
    /// - a union no more than [`BACKDROP_UNION_SLACK`]× the area the members
    ///   actually need, so two panels at opposite corners of the window do not
    ///   silently promote themselves to a full-screen capture.
    ///
    /// Only the last group is considered: paint order is the sharing order, and
    /// reaching further back would have to re-check every intervening draw against
    /// every older group for the same cost as a split.
    fn join_or_open_backdrop(&mut self, roi: Rect, sigma: f32) -> usize {
        let area = roi.w * roi.h;
        if let Some(last) = self.backdrop_captures.len().checked_sub(1) {
            let cap = &self.backdrop_captures[last];
            let (cap_sigma, cap_roi, cap_covered, cap_under) =
                (cap.sigma, cap.roi, cap.covered, cap.under);
            let union = cap_roi.accumulate(roi);
            if cap_sigma == sigma
                && union.w * union.h <= (cap_covered + area) * BACKDROP_UNION_SLACK
                && !self.backdrop_group_blocked(cap_under, roi)
            {
                let cap = &mut self.backdrop_captures[last];
                cap.roi = union;
                cap.covered += area;
                return last;
            }
        }
        let idx = self.backdrop_captures.len();
        self.backdrop_captures.push(BackdropCapture {
            under: self.scene.paint_order.len(),
            roi,
            covered: area,
            sigma,
            base: None,
            sample: None,
            viewport: [0.0, 0.0],
            used: [0, 0],
            blurs: [0, 0],
        });
        idx
    }

    /// The glass under `rect` on the surface pass, as its index among the
    /// material records: the one recorded last that reaches `rect`, when
    /// `rect` lies within what of it shows and nothing recorded over it since
    /// reaches `rect`. Its capture then holds what lies behind `rect`, as the
    /// glass shows it.
    fn glass_under(&self, rect: Rect) -> Option<usize> {
        let (index, glass) = self
            .material_records
            .iter()
            .enumerate()
            .rev()
            .find(|(_, m)| m.seen.intersect(rect).has_area())?;
        let within = glass.seen.inflate(0.5);
        let inside = rect.x >= within.x
            && rect.y >= within.y
            && rect.max_x() <= within.max_x()
            && rect.max_y() <= within.max_y();
        (inside && !self.drawn_over(glass.after as usize, rect)).then_some(index)
    }

    /// Whether a surface entry recorded since paint-order index `from` may
    /// reach `rect`: one under a root that may move, or one whose bounds or,
    /// lacking them, extent reach it, or one with neither.
    fn drawn_over(&self, from: usize, rect: Rect) -> bool {
        let order = &self.scene.paint_order;
        (from..order.len()).any(|i| {
            let e = &order[i];
            if e.context.offscreen.is_some() {
                return false;
            }
            if e.context.space.slot != crate::transform::NO_SLOT {
                return true;
            }
            let paint = match e.bounds.paint {
                paint if paint.has_area() => paint,
                _ => match self.scene.key(i).1 {
                    Some(extent) => extent.inflate(self.scene.reach(i)),
                    None => return true,
                },
            };
            paint.intersect(rect).has_area()
        })
    }

    /// Whether anything recorded since paint-order index `from` would show through
    /// a capture shared over `roi` that must not: a draw between two candidate
    /// members that overlaps the joining member's ROI is *above* the first
    /// member's backdrop but would land *below* the second's, so the group has to
    /// split.
    ///
    /// Entries inside an offscreen layer are not blockers: their pixels reach the
    /// surface through the layer's composite, which is itself a paint-order entry
    /// and is tested here. An unknown (zero-area) paint bound counts as blocking —
    /// sharing is an optimization and a split is always correct.
    fn backdrop_group_blocked(&self, from: usize, roi: Rect) -> bool {
        self.scene.paint_order[from..].iter().any(|e| {
            if e.context.offscreen.is_some() {
                return false;
            }
            // A root may move it under the joining member's region.
            if e.context.space.slot != crate::transform::NO_SLOT {
                return true;
            }
            let paint = e.bounds.paint;
            if paint.w <= 0.0 || paint.h <= 0.0 {
                return true;
            }
            let hit = paint.intersect(roi);
            hit.w > 0.0 && hit.h > 0.0
        })
    }

    /// Realize every backdrop capture this frame opened, in creation order, just
    /// before the surface pass consumes them.
    ///
    /// Per capture: declare a transient target of exactly its ROI, open a graph
    /// node for it, register a read edge to every *producer* of the content the
    /// capture re-renders, and blur the result through the shared ladder. The read
    /// edges are the whole point — a backdrop depends on already-drawn content
    /// through the render graph, never by reading the framebuffer it is itself
    /// being composited into, whose contents at that moment are undefined.
    ///
    /// Only producers that are themselves targets can be read edges (a layer's
    /// composite reads an offscreen texture; an earlier backdrop composite reads
    /// that capture's blurred texture). Plain geometry needs no edge: the capture
    /// pass re-renders it, so its input is the same vertex/instance data the
    /// surface pass draws, not a texture the GPU has to finish writing first.
    ///
    /// This cannot run during the walk: a group's ROI is not final until the walk
    /// ends, because a later layer can still join the group and grow its union.
    fn realize_backdrop_captures(&mut self) {
        if self.backdrop_captures.is_empty() {
            self.backdrop_dependencies.clear();
            return;
        }
        // Detach the paint order so the scan can borrow it while the graph, the
        // target pool, and the captures are mutated. Restored below; the vector's
        // allocation round-trips untouched.
        let record = std::mem::take(&mut self.scene.paint_order);
        let mut reads = std::mem::take(&mut self.backdrop_reads);
        // What each offscreen pass draws, from its entries: inner passes
        // close before the entries that composite them.
        let mut passes = std::mem::take(&mut self.pass_revisions);
        passes.clear();
        passes.resize(self.offscreen_passes.len(), Key::new(0));
        for (slot, entry) in record.iter().enumerate() {
            if let Some(pass) = entry.context.offscreen {
                let folded = self.entry_revision(&passes, slot, entry.store, passes[pass as usize]);
                passes[pass as usize] = folded;
            }
        }
        for i in 0..self.backdrop_captures.len() {
            let (roi, under) = {
                let cap = &mut self.backdrop_captures[i];
                cap.roi = snap(cap.roi, self.scale);
                (cap.roi, cap.under)
            };
            let [width, height] = self.texels(roi);

            let slot = self.graph.next_slot();
            let base = self.transient.declare(
                TargetDesc {
                    width,
                    height,
                    format: self.intermediate_format,
                    usage: TargetUsage::COLOR_ATTACHMENT,
                    samples: 1,
                    label: "backdrop-capture",
                },
                slot,
            );
            let node = self
                .graph
                .open(PassWork::BackdropCapture(i as u32), Some(base));

            // The graph does not deduplicate reads, and one offscreen layer can
            // contribute many entries to a capture, so fold the sources here.
            reads.clear();
            // The ROI-scoped dependency revision, a hash over exactly the
            // entries this capture samples: each one's slot and content stamp,
            // or, for a composite, what it draws by and what it samples — an
            // earlier capture's revision, a pass's entries. The slots catch a
            // removal at the tail, where no surviving stamp moves.
            let mut revision = Key::new(i as u64).rect(roi);
            for (slot, entry) in record[..under].iter().enumerate() {
                if entry.context.offscreen.is_some()
                    || !present::may_reach_capture(&self.scene, &self.transforms, entry, slot, roi)
                {
                    continue;
                }
                // Content a root may carry under it later is read whatever
                // it draws there now; only what does now moves the revision.
                if present::reaches_capture(&self.scene, &self.transforms, entry, slot, roi) {
                    revision = self.entry_revision(&passes, slot, entry.store, revision);
                }
                let source = match entry.store {
                    StoreRef::Composite { pass, .. } => self.offscreen_passes[pass as usize].sample,
                    // Always an earlier capture: a group's members are recorded
                    // after it opens, so its index is below this one's.
                    StoreRef::BackdropComposite { capture, .. }
                    | StoreRef::MaterialComposite { capture, .. } => {
                        self.backdrop_captures[capture as usize].sample
                    }
                    _ => None,
                };
                if let Some(source) = source
                    && !reads.contains(&source)
                {
                    reads.push(source);
                    self.graph.read(node, source);
                }
            }

            let viewport = self.logical_extent(base);
            let sigma = {
                let cap = &mut self.backdrop_captures[i];
                cap.base = Some(base);
                cap.viewport = viewport;
                cap.used = [width, height];
                cap.sigma
            };
            let first = self.blur_passes.len() as u32;
            let sample = self.build_blur_chain(base, [width, height], sigma);
            self.transient.pin(sample, i as u32);
            let cap = &mut self.backdrop_captures[i];
            cap.sample = Some(sample);
            cap.blurs = [first, self.blur_passes.len() as u32];

            // Diff against this capture slot's value from the previous frame. A
            // slot that did not exist then is new work, so it counts as dirty; the
            // vector is rewritten in place, in capture order, so slot `i` still
            // holds last frame's value when it is read here.
            let revision = revision.finish();
            let previous = self.backdrop_dependencies.get(i).map(|d| d.revision);
            let dirty = previous != Some(revision);
            if dirty {
                self.backdrop_dirty_rois += 1;
            }
            let entry = BackdropDependency {
                roi,
                revision,
                dirty,
            };
            match self.backdrop_dependencies.get_mut(i) {
                Some(slot) => *slot = entry,
                None => self.backdrop_dependencies.push(entry),
            }
        }
        self.backdrop_dependencies
            .truncate(self.backdrop_captures.len());
        self.backdrop_reads = reads;
        self.pass_revisions = passes;
        self.scene.paint_order = record;
    }

    /// `key` with paint-order entry `slot` over `store` folded in: its slot
    /// and content stamp, or for a composite, which no store diffs, what it
    /// draws by and the revision of what it samples — the pass's in `passes`,
    /// or an earlier capture's this frame.
    fn entry_revision(&self, passes: &[Key], slot: usize, store: StoreRef, key: Key) -> Key {
        let key = key.word(slot as u64);
        match store {
            StoreRef::Composite { pass, slot } => {
                let mut key = key.word(passes[pass as usize].finish());
                if let Some(p) = self.offscreen_passes.get(pass as usize) {
                    key = key.word(p.key);
                    // Ink draws by the whole of the capture it reads.
                    if let (Some(_), Some((_, capture))) = (p.ink, p.blend) {
                        key = key.word(self.capture_revision(capture as u32));
                    }
                }
                match self.scene.composites.get(slot as usize) {
                    Some(c) => key
                        .f32s(&c.rect_pos)
                        .f32s(&c.rect_size)
                        .f32s(&c.uv_pos)
                        .f32s(&c.uv_size)
                        .f32s(&c.color),
                    None => key,
                }
            }
            StoreRef::BackdropComposite { capture, slot } => {
                let key = key.word(self.capture_revision(capture));
                match self.scene.backdrops.get(slot as usize) {
                    Some(&(rect, opacity)) => key.rect(rect).f32s(&[opacity]),
                    None => key,
                }
            }
            StoreRef::MaterialComposite { capture, material } => {
                let key = key.word(self.capture_revision(capture));
                match self.material_records.get(material as usize) {
                    Some(m) => m.key(key),
                    None => key,
                }
            }
            _ => key.word(self.scene.content_stamp(slot)),
        }
    }

    /// This frame's revision of capture `capture`, already realized.
    fn capture_revision(&self, capture: u32) -> u64 {
        self.backdrop_dependencies
            .get(capture as usize)
            .map_or(0, |d| d.revision)
    }

    /// Pin the sampled target of each layer whose content held still last
    /// frame, so what it draws is there the next: outermost first, up to
    /// [`LAYER_HOLD_SURFACES`] surfaces of texels. A layer inside a pinned
    /// one is drawn only when that one is.
    fn pin_still_layers(&mut self) {
        let [w, h] = self.texels(self.surface_rect());
        let budget = (u64::from(w) * u64::from(h)).saturating_mul(LAYER_HOLD_SURFACES);
        let mut held = 0u64;
        for i in 0..self.offscreen_passes.len() {
            let pass = &self.offscreen_passes[i];
            let Some(sample) = pass.sample else {
                continue;
            };
            let still = self.layers_held.get(i).is_some_and(|h| h.still);
            let inside = pass
                .parent
                .is_some_and(|p| self.offscreen_passes[p as usize].pinned);
            let [tw, th] = self.transient.phys_extent(sample);
            let texels = u64::from(tw) * u64::from(th);
            if !still || inside || held + texels > budget {
                continue;
            }
            held += texels;
            self.transient.pin(sample, LAYER_OWNER | i as u32);
            self.offscreen_passes[i].pinned = true;
        }
    }

    /// Tell `backend` to keep the pixels of the pinned layer targets, and to
    /// let go of those no longer pinned.
    fn keep_layer_textures<B: GpuBackend>(&mut self, backend: &mut B) {
        let mut kept = std::mem::take(&mut self.kept_textures);
        kept.retain(|&texture| {
            let pinned = self.offscreen_passes.iter().any(|p| {
                p.pinned
                    && p.sample
                        .is_some_and(|s| self.transient.texture(s) == texture)
            });
            if !pinned {
                backend.keep_contents(texture, false);
            }
            pinned
        });
        for pass in self.offscreen_passes.iter().filter(|p| p.pinned) {
            let Some(sample) = pass.sample else {
                continue;
            };
            let texture = self.transient.texture(sample);
            if !kept.contains(&texture) {
                backend.keep_contents(texture, true);
                kept.push(texture);
            }
        }
        self.kept_textures = kept;
    }

    /// Open an offscreen pass for a translucent layer whose world-space clip is
    /// `world_clip`, returning its index in `offscreen_passes`. No GPU work and no
    /// target declaration here: the ROI is only known at
    /// [`Renderer::finalize_offscreen`], so the target is never larger than the
    /// visible content. `rect` holds the clip provisionally until then.
    ///
    /// `blend` is `Some((mode, capture))` only for a layer isolated by an advanced
    /// blend, naming the mode and the backdrop capture holding the bounded
    /// destination snapshot its composite reads.
    fn open_offscreen(
        &mut self,
        world_clip: Rect,
        opacity: f32,
        blend: Option<(Blend, usize)>,
        erase: Option<Erase>,
        mask: Option<RoundMask>,
    ) -> usize {
        let idx = self.offscreen_passes.len();
        self.offscreen_passes.push(OffscreenPass {
            base: None,
            sample: None,
            viewport: [0.0, 0.0],
            used: [0, 0],
            rect: world_clip,
            covers: world_clip,
            clip: world_clip,
            opacity,
            color: None,
            blend,
            ink: None,
            erase,
            mask,
            key: 0,
            slot: self.transforms.slot(),
            program: None,
            parent: match self.active().1 {
                PassTarget::Offscreen(parent) => Some(parent as u32),
                _ => None,
            },
            content: 0,
            blurs: [0; 2],
            colors: [0; 2],
            filters: [0; 2],
            pinned: false,
            projection: None,
        });
        idx
    }

    /// Sizing the offscreen pass at `idx` to its tight content ROI, declare the
    /// transient target it writes, and repatch every recorded child of the pass to
    /// the ROI top-left origin. Called from `LayerEnd` before
    /// [`close_offscreen`](Self::close_offscreen).
    ///
    /// The ROI is `content_union ∩ clip ∩ surface`, the content grown by a
    /// blur's reach: never the full clip (a small
    /// panel in a huge clip stays small) nor the full surface. An empty subtree
    /// (or a clip that excludes all content) clamps to a 1×1 target; the composite
    /// then draws a degenerate quad.
    ///
    /// No GPU resource is created here. The pass takes the next graph slot and
    /// declares a *virtual* target of the ROI's size class against the frame-local
    /// pool; the concrete texture is picked once the whole frame's
    /// lifetimes are known, in [`TransientTargets::assign`]. The pass viewport is
    /// therefore the pooled extent (what the shaders map pixels to NDC against),
    /// and `used` the tight ROI extent it actually writes at the target top-left.
    ///
    /// All children of one pass share a single origin (each subtracts the same
    /// value at [`lower_from_scene`](Self::lower_from_scene)), so shrinking the
    /// ROI top-left means rewriting that one origin — and the clip, recomputed
    /// from the world clip against the new origin — on every recorded child.
    fn finalize_offscreen(&mut self, idx: usize, entry: &LayerEntry, surface: Rect) {
        // What of the content its root's place puts on the surface.
        let seen = seen_from(
            surface,
            &self.transforms.place(self.offscreen_passes[idx].slot),
        );
        // A blurred layer spreads its content by the blur's reach, which its
        // target must hold or the blur clamps to an edge that is still opaque.
        let filters = self.filters_of(entry);
        let reach = filters.iter().map(LayerFilter::reach).sum::<f32>()
            + if entry.blur_sigma > BLUR_MIN_SIGMA {
                BLUR_RADIUS_SIGMAS * entry.blur_sigma
            } else {
                0.0
            };
        // A layer keeping only what it covers erases the rest of its clip
        // too, where it draws nothing.
        let keeps = matches!(self.offscreen_passes[idx].erase, Some(Erase::In));
        let content = if keeps {
            entry.clip
        } else if reach > 0.0 {
            entry.content_union.inflate(reach.ceil())
        } else {
            entry.content_union
        };
        let roi = self.snap(content.intersect(entry.clip).intersect(seen));
        let [width, height] = self.texels(roi);

        let slot = self.graph.next_slot();
        let base = self.transient.declare(
            TargetDesc {
                width,
                height,
                format: self.intermediate_format,
                usage: TargetUsage::COLOR_ATTACHMENT,
                samples: 1,
                label: "offscreen-layer",
            },
            slot,
        );
        self.graph.open(PassWork::Offscreen(idx as u32), Some(base));
        let viewport = self.logical_extent(base);
        let pass = &mut self.offscreen_passes[idx];
        pass.base = Some(base);
        pass.sample = Some(base);
        pass.viewport = viewport;
        pass.used = [width, height];
        pass.rect = roi;
        pass.covers = content;
        pass.clip = entry.clip;

        // Repatch this pass's recorded children to the ROI top-left origin, and
        // recompute each texture-local clip from the world clip (preserving an
        // absent clip). Only entries this pass owns are touched.
        let new_origin = [roi.x, roi.y];
        let local_clip = Rect {
            x: entry.clip.x - new_origin[0],
            y: entry.clip.y - new_origin[1],
            w: entry.clip.w,
            h: entry.clip.h,
        };
        for pe in &mut self.scene.paint_order[entry.paint_order_start..] {
            if pe.context.offscreen == Some(idx as u32) {
                pe.context.origin = new_origin;
                pe.context.clip = pe.context.clip.map(|_| local_clip);
            }
        }

        // The layer's filters first, over what its content drew.
        let filter_passes = self.filter_passes.len() as u32;
        for at in entry.filter_start..entry.filter_start + entry.filter_len {
            let filter = self.layer_filters[at as usize];
            self.build_filter(idx, &filter);
        }

        // Insert the separable Gaussian ladder between this pass's
        // render and its composite. The plan is a pure function of the sigma and
        // the ROI extent; a sub-pixel blur plans no steps and leaves the pass
        // sampling its base texture unchanged.
        let blurs = self.blur_passes.len() as u32;
        self.build_blur(idx, entry.blur_sigma);

        // Then the layer's fused color ops, which read what the blur
        // ladder left. A chain that fused to one op adds no pass at all — that op
        // rides the composite draw.
        let colors = self.color_passes.len() as u32;
        self.build_color_chain(idx, entry);

        let ops = entry.color_start as usize..(entry.color_start + entry.color_len) as usize;
        let filters = entry.filter_start as usize..(entry.filter_start + entry.filter_len) as usize;
        let content = self.layer_content_key(
            idx,
            entry.blur_sigma,
            entry.fold_opacity,
            ops.clone(),
            filters.clone(),
        );
        let key = self.pass_key(idx, entry.blur_sigma, entry.fold_opacity, ops, filters);
        let pass = &mut self.offscreen_passes[idx];
        pass.key = key;
        pass.content = content;
        pass.blurs = [blurs, self.blur_passes.len() as u32];
        pass.colors = [colors, self.color_passes.len() as u32];
        pass.filters = [filter_passes, self.filter_passes.len() as u32];

        debug_assert!(
            self.offscreen_passes[idx].sample.is_some(),
            "offscreen pass declares its base target before finalize returns"
        );
    }

    /// What decides the pixels of offscreen pass `idx`'s sampled target beyond
    /// its entries: its region, blur, the opacity `fold` its children draw
    /// with, and the color ops `ops` drawn before its composite. Its own
    /// opacity, mask and blend are the composite's.
    fn layer_content_key(
        &self,
        idx: usize,
        blur_sigma: f32,
        fold: f32,
        ops: std::ops::Range<usize>,
        filters: std::ops::Range<usize>,
    ) -> u64 {
        let pass = &self.offscreen_passes[idx];
        let mut key = crate::damage::Key::new(0)
            .rect(pass.rect)
            .f32s(&[blur_sigma, fold, self.scale]);
        for filter in self.layer_filters.get(filters).unwrap_or(&[]) {
            key = filter.keyed(key);
        }
        let ops = self.color_ops.get(ops).unwrap_or(&[]);
        // The last op rides the composite when it can.
        let drawn = match pass.color {
            Some(_) => &ops[..ops.len().saturating_sub(1)],
            None => ops,
        };
        for op in drawn {
            for row in &op.matrix.rows {
                key = key.f32s(row);
            }
            key = key.f32s(&[op.gamma]);
            if let Some(l) = op.lookup {
                key = key
                    .word(u64::from(l.table.index()))
                    .word(u64::from(l.table.generation))
                    .word(u64::from(l.encoded));
            }
        }
        key.finish()
    }

    /// The damage key of offscreen pass `idx`'s content beyond its entries:
    /// its rect, opacity, blur, inherited fold, color ops `ops`, blend and
    /// mask.
    pub(crate) fn pass_key(
        &self,
        idx: usize,
        blur_sigma: f32,
        fold: f32,
        ops: std::ops::Range<usize>,
        filters: std::ops::Range<usize>,
    ) -> u64 {
        let pass = &self.offscreen_passes[idx];
        let mut key = crate::damage::Key::new(idx as u64).rect(pass.rect).f32s(&[
            pass.opacity,
            blur_sigma,
            fold,
        ]);
        for op in self.color_ops.get(ops).unwrap_or(&[]) {
            for row in &op.matrix.rows {
                key = key.f32s(row);
            }
            key = key.f32s(&[op.gamma]);
            if let Some(l) = op.lookup {
                key = key
                    .word(u64::from(l.table.index()))
                    .word(u64::from(l.table.generation))
                    .word(u64::from(l.encoded));
            }
        }
        for filter in self.layer_filters.get(filters).unwrap_or(&[]) {
            key = filter.keyed(key);
        }
        if let Some((blend, capture)) = pass.blend {
            key = key.word(blend as u64).word(capture as u64);
        }
        if let Some(ink) = pass.ink {
            key = key
                .f32s(&rgba_array(ink.ink.light))
                .f32s(&rgba_array(ink.ink.dark))
                .word(ink.glass.map_or(u64::MAX, u64::from));
        }
        if let Some(mask) = pass.mask {
            key = key
                .rect(mask.rect)
                .f32s(&mask.radius.to_array())
                .f32s(&[mask.radius.shape.k()]);
        }
        if let Some(p) = pass
            .program
            .and_then(|p| self.layer_programs.get(p as usize))
        {
            key = key.word(u64::from(p.draw.program.0)).bytes(&p.draw.params);
            for t in p.draw.textures.iter().flatten() {
                key = key.word(u64::from(t.index())).word(u64::from(t.generation));
            }
        }
        key.finish()
    }

    /// Realize the blur ladder for the offscreen pass at `idx`: plan the separable
    /// steps for `sigma` over the base ROI, declare one transient target per step,
    /// chain the passes base → step0 → step1 → …, append a [`BlurPass`] (with its
    /// [`BlurInstance`]) for each, and repoint the pass's composite target at the
    /// final blurred one.
    ///
    /// A no-op plan (sub-pixel sigma) leaves `offscreen_passes[idx].sample` on the
    /// base target, so the composite samples the unblurred content — the blur
    /// silently degrades to a plain offscreen layer.
    ///
    /// Each step's quad covers the *used* extent of its target at the target's
    /// top-left, and samples the *used* sub-rect of its source: pooled targets are
    /// size-class buckets, so used ≤ physical and the uv window has to be
    /// normalized against the physical source extent (as does the per-tap step
    /// `dir`, which the plan hands over as a unit axis).
    fn build_blur(&mut self, idx: usize, sigma: f32) {
        let base = self.offscreen_passes[idx]
            .sample
            .expect("offscreen pass target declared before its blur ladder is built");
        let used = self.transient.used_extent(base);
        // Composite samples the final step's target instead of the base (the
        // chain returns `base` unchanged when the plan is empty).
        self.offscreen_passes[idx].sample = Some(self.build_blur_chain(base, used, sigma));
    }

    /// Plan and record the separable Gaussian ladder for `sigma` over a target
    /// `base` whose written extent is `used`, returning the target the result
    /// should be sampled from — `base` itself when the plan is empty (a sub-pixel
    /// sigma). Shared by content blur ([`build_blur`](Self::build_blur)) and
    /// backdrop blur ([`realize_backdrop_captures`](Self::realize_backdrop_captures)):
    /// both blur one tight-ROI texture, so both share one ladder.
    fn build_blur_chain(&mut self, base: TargetId, used: [u32; 2], sigma: f32) -> TargetId {
        let plan = blur_plan(sigma * self.scale, used[0], used[1]);
        if plan.is_empty() {
            return base;
        }

        // The source of step 0 is the base offscreen target; each later step reads
        // the target of the one before, and each takes the next graph slot, so the
        // graph sees a strictly ordered write-then-read chain and the pool can
        // never alias a step's source into its own target.
        let mut source = base;
        let mut source_used = used;
        for step in &plan.steps {
            let slot = self.graph.next_slot();
            let target = self.transient.declare(
                TargetDesc {
                    width: step.width,
                    height: step.height,
                    format: self.intermediate_format,
                    usage: TargetUsage::COLOR_ATTACHMENT,
                    samples: 1,
                    label: "blur-scratch",
                },
                slot,
            );
            let node = self
                .graph
                .open(PassWork::Blur(self.blur_passes.len() as u32), Some(target));
            self.graph.read(node, source);

            let src = self.transient.phys_extent(source);
            let dst = self.transient.phys_extent(target);
            let instance = self.blur_scratch.len() as u32;
            self.blur_scratch.push(BlurInstance {
                rect_pos: [0.0, 0.0],
                rect_size: [step.width as f32, step.height as f32],
                uv_pos: [0.0, 0.0],
                uv_size: [
                    source_used[0] as f32 / src[0] as f32,
                    source_used[1] as f32 / src[1] as f32,
                ],
                dir: [step.axis[0] / src[0] as f32, step.axis[1] / src[1] as f32],
                sigma: step.sigma,
                radius: step.radius,
            });
            self.blur_passes.push(BlurPass {
                source,
                viewport: [dst[0] as f32, dst[1] as f32],
                instance,
            });
            source = target;
            source_used = [step.width, step.height];
        }
        source
    }

    /// Realize the fused color-effect chain of the offscreen pass at `idx`: the
    /// ops `entry` claimed in [`Renderer::color_ops`], applied to whatever the blur
    /// ladder left the pass sampling.
    ///
    /// The last op is *not* given a pass: it is stored on the pass as
    /// [`OffscreenPass::color`], with the layer opacity folded into its alpha row,
    /// and the composite draw runs it while compositing. So a chain that fused into
    /// one op — every run of matrix-expressible effects, however long — costs zero
    /// extra render-target passes; only the ops a run could not absorb, one per
    /// non-expressible stage, become [`ColorPass`]es here.
    ///
    /// Each rung's quad covers the used extent of its own target and samples the
    /// used sub-rect of its source, for the same pooled-size-class reason the blur
    /// rungs do; the color math is per-texel, so no rung resizes.
    ///
    /// A layer isolated by an advanced blend, or erasing its parent, is the
    /// exception: its composite is an `AdvancedBlend` or erase draw, which
    /// carries no color matrix, so *every* op gets a
    /// rung and the layer opacity rides the blend instance instead of the final
    /// op's alpha row. Such a layer pays one more pass than a `SrcOver` one — the
    /// honest price of a composite that already reads two textures.
    fn build_color_chain(&mut self, idx: usize, entry: &LayerEntry) {
        if entry.color_len == 0 {
            return;
        }
        let (mut source, opacity, blended) = {
            let pass = &self.offscreen_passes[idx];
            (
                pass.sample
                    .expect("offscreen pass target declared before its color chain is built"),
                pass.opacity,
                // An erasing composite is a plain quad through its own blend
                // state, with no color matrix either, and so is a projected one.
                pass.blend.is_some() || pass.erase.is_some() || pass.projection.is_some(),
            )
        };
        let start = entry.color_start as usize;
        let last = start + entry.color_len as usize - 1;
        // A table is read in a pass of its own: the composite carries only a
        // matrix.
        let rides = !blended && self.color_ops[last].lookup.is_none();
        let rungs = if rides { last } else { last + 1 };
        for i in start..rungs {
            let op = self.color_ops[i];
            let matrix = ColorOp { lookup: None, ..op };
            if !matrix.is_identity() || op.lookup.is_none() {
                source = self.color_rung(source, matrix);
            }
            if let Some(lookup) = op.lookup {
                let used = self.transient.used_extent(source);
                let instance = LayerFilterInstance {
                    flags: if lookup.encoded { 8 } else { 0 },
                    ..self.filter_quad(source, used)
                };
                source = self.filter_rung(source, Some(lookup.table), instance);
            }
        }
        let pass = &mut self.offscreen_passes[idx];
        pass.sample = Some(source);
        if rides {
            // The layer opacity rides the final op's alpha row instead of the
            // composite's tint: one multiply in the shader either way, and it keeps
            // the composite a plain textured quad with no second color source.
            pass.color = Some(self.color_ops[last].with_opacity(opacity));
        }
    }

    /// One pass of `op` over `source`, into a target of its size: the target.
    fn color_rung(&mut self, source: TargetId, op: ColorOp) -> TargetId {
        let used = self.transient.used_extent(source);
        let target = self.scratch_target(used, "color-scratch");
        let node = self.graph.open(
            PassWork::ColorTransform(self.color_passes.len() as u32),
            Some(target),
        );
        self.graph.read(node, source);
        let src = self.transient.phys_extent(source);
        let dst = self.transient.phys_extent(target);
        let instance = self.color_transform_scratch.len() as u32;
        self.color_transform_scratch.push(color_transform_instance(
            op,
            [0.0, 0.0],
            [used[0] as f32, used[1] as f32],
            [0.0, 0.0],
            [
                used[0] as f32 / src[0] as f32,
                used[1] as f32 / src[1] as f32,
            ],
        ));
        self.color_passes.push(ColorPass {
            source,
            viewport: [dst[0] as f32, dst[1] as f32],
            instance,
        });
        target
    }

    /// A pooled scratch target `used` texels across, at the next graph slot.
    fn scratch_target(&mut self, used: [u32; 2], label: &'static str) -> TargetId {
        let slot = self.graph.next_slot();
        self.transient.declare(
            TargetDesc {
                width: used[0],
                height: used[1],
                format: self.intermediate_format,
                usage: TargetUsage::COLOR_ATTACHMENT,
                samples: 1,
                label,
            },
            slot,
        )
    }

    /// A layer-filter instance covering `used` texels of `source`, filtering
    /// nothing yet.
    fn filter_quad(&self, source: TargetId, used: [u32; 2]) -> LayerFilterInstance {
        let src = self.transient.phys_extent(source);
        LayerFilterInstance {
            rect_pos: [0.0, 0.0],
            rect_size: [used[0] as f32, used[1] as f32],
            uv_pos: [0.0, 0.0],
            uv_size: [
                used[0] as f32 / src[0] as f32,
                used[1] as f32 / src[1] as f32,
            ],
            kind: 0,
            octaves: 0,
            flags: 0,
            noise_x: [0.0; 3],
            noise_y: [0.0; 3],
            frequency: [0.0; 2],
            stitch: [0.0; 4],
            displace: [0.0; 4],
            taps: [0.0; 3],
        }
    }

    /// One filter pass `instance` over `source` reading `table` (the source
    /// itself where `None`), into a target of its size: the target.
    fn filter_rung(
        &mut self,
        source: TargetId,
        table: Option<TextureId>,
        instance: LayerFilterInstance,
    ) -> TargetId {
        let used = self.transient.used_extent(source);
        let target = self.scratch_target(used, "filter-scratch");
        let node = self.graph.open(
            PassWork::Filter(self.filter_passes.len() as u32),
            Some(target),
        );
        self.graph.read(node, source);
        let dst = self.transient.phys_extent(target);
        self.filter_passes.push(FilterPass {
            source,
            table,
            viewport: [dst[0] as f32, dst[1] as f32],
            instance: self.layer_filter_scratch.len() as u32,
            bind_group: None,
        });
        self.layer_filter_scratch.push(instance);
        target
    }

    /// The filter stages `entry` runs.
    fn filters_of(&self, entry: &LayerEntry) -> &[LayerFilter] {
        let start = entry.filter_start as usize;
        &self.layer_filters[start..start + entry.filter_len as usize]
    }

    /// Run `filter` over what offscreen pass `idx` samples so far, which
    /// then samples its result.
    fn build_filter(&mut self, idx: usize, filter: &LayerFilter) {
        let pass = &self.offscreen_passes[idx];
        let mut source = pass
            .sample
            .expect("offscreen pass target declared before its filters are built");
        let roi = pass.rect;
        let used = self.transient.used_extent(source);
        let scale = self.scale;
        match *filter {
            LayerFilter::Morphology { radius, dilate } => {
                let src = self.transient.phys_extent(source);
                for (axis, r) in [(0, radius[0]), (1, radius[1])] {
                    let taps = (r * scale).round();
                    if taps < 1.0 {
                        continue;
                    }
                    let mut step = [0.0; 2];
                    step[axis] = 1.0 / src[axis] as f32;
                    let instance = LayerFilterInstance {
                        kind: if dilate { 2 } else { 1 },
                        taps: [step[0], step[1], taps],
                        ..self.filter_quad(source, used)
                    };
                    source = self.filter_rung(source, None, instance);
                }
            }
            LayerFilter::Turbulence(noise) => {
                let instance = LayerFilterInstance {
                    kind: 3,
                    ..noise_instance(self.filter_quad(source, used), &noise, roi, scale)
                };
                source = self.filter_rung(source, Some(noise.lattice), instance);
            }
            LayerFilter::Displace(moved) => {
                let base = noise_instance(self.filter_quad(source, used), &moved.noise, roi, scale);
                // A noise unit in texels: the noise's linear part undone.
                let [a, b, c, d, _, _] = moved.noise.to_noise;
                let det = a * d - b * c;
                if det.abs() <= f32::EPSILON {
                    return;
                }
                let k = moved.scale * scale / det;
                let channels =
                    u32::from(moved.channels[0] & 3) << 8 | u32::from(moved.channels[1] & 3) << 10;
                let instance = LayerFilterInstance {
                    kind: 4,
                    flags: base.flags | channels | if moved.srgb { 8 } else { 0 },
                    displace: [d * k, -b * k, -c * k, a * k],
                    ..base
                };
                source = self.filter_rung(source, Some(moved.noise.lattice), instance);
            }
        }
        self.offscreen_passes[idx].sample = Some(source);
    }

    /// Close the offscreen pass at `idx`, recording a composite draw in the
    /// scene's paint order: a textured quad at the layer's world-space rect
    /// sampling pass `idx`'s texture, tinted by the layer opacity (a = opacity).
    ///
    /// A composite is a per-frame derived draw, not a retained store slot, so it
    /// carries the offscreen pass index; [`lower_from_scene`] resolves its
    /// sampling bind group from `self.offscreen_passes[idx]` and emits the image
    /// instance + segment. Its emit context is main-pass / no-clip / zero-origin:
    /// it draws into the parent target unclipped, since the offscreen texture
    /// already holds only the clipped subtree.
    ///
    /// The pass wrote its ROI at the top-left of a size-class-bucketed pooled
    /// target, so the composite samples the `used / physical` sub-rect rather than
    /// the whole texture. That is the same texel mapping an exactly-sized target
    /// gives (`uv_size = 1` over a `used`-wide texture), so nothing about edge
    /// bleed changes: pixel centers stay inside `[0.5, used - 0.5]` texels.
    ///
    /// [`lower_from_scene`]: Self::lower_from_scene
    fn close_offscreen(&mut self, idx: usize) {
        let pass = &self.offscreen_passes[idx];
        let sample = pass
            .sample
            .expect("offscreen pass is finalized before it is closed");
        // The *sampled* target's own used extent, not the base ROI's: a large-sigma
        // ladder ends at a downsampled target, and the composite upsamples it back
        // over the layer rect exactly as it did with unbucketed targets.
        let used = self.transient.used_extent(sample);
        let phys = self.transient.phys_extent(sample);
        let composite = ImageInstance {
            rect_pos: [pass.rect.x, pass.rect.y],
            rect_size: [pass.rect.w, pass.rect.h],
            uv_pos: [0.0, 0.0],
            uv_size: [
                used[0] as f32 / phys[0] as f32,
                used[1] as f32 / phys[1] as f32,
            ],
            color: [1.0, 1.0, 1.0, pass.opacity],
            ..ImageInstance::UNMASKED
        }
        .masked(pass.mask);
        let projection = pass.projection;
        // A plane seen in perspective reaches where its corners land, and a
        // plane that shows nothing covers nothing.
        let reach = match projection {
            Some(p) => p
                .homography
                .bounds(pass.rect)
                .filter(|_| p.shows(pass.rect))
                .map_or(Rect::new(pass.rect.x, pass.rect.y, 0.0, 0.0), |r| {
                    r.inflate(2.0)
                }),
            None => pass.rect,
        };
        let bounds = crate::scene::bounds::Bounds::from_world(reach, 0.0, 0.0);
        // The composite draws into the parent target: the surface, or the
        // enclosing offscreen layer it is nested in, at that layer's origin,
        // under the parent's clip: a turned root carries it past its box.
        let parent = self.emit_context();
        self.scene.ingest_composite(
            composite,
            projection,
            idx,
            EmitContext {
                clip: parent.clip,
                offscreen: parent.offscreen,
                origin: parent.origin,
                space: self
                    .transforms
                    .space(self.active_chain(), self.active_round()),
                fold: 1.0,
            },
            bounds,
        );
    }

    /// Encode the staged draws with `target` in place of the surface: the same
    /// passes [`submit`](Self::submit) emits, the last one drawing into a
    /// render-target texture of `viewport` pixels instead of a drawable.
    /// For screenshots, thumbnails and device verification; nothing is presented.
    pub fn render_to_texture<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        target: TextureId,
        clear: [f32; 4],
        viewport: [f32; 2],
    ) {
        self.encode(
            backend,
            RenderTarget::Texture(target),
            clear,
            viewport,
            &Region::Full,
            None,
        );
        // Only an encoding surface drew this frame through the working target.
        if let Some(output) = self.output.as_mut().filter(|o| o.encodes()) {
            output.forget();
        }
    }

    /// [`render_to_texture`](Self::render_to_texture), the scene's depth
    /// drawn into `depth` and kept there: a
    /// [`TextureFormat::Depth32Float`] render target the size of `target`
    /// (an XR runtime's depth image, which the compositor reprojects by).
    /// The depth is reversed, 1 at the camera's near plane and 0 at its
    /// far one, and holds the scene alone; what is drawn over it is not in
    /// it.
    ///
    /// Whether `depth` holds the scene's: only a scene rendering straight
    /// into the target writes it, one opaque scene covering the whole
    /// viewport with nothing under it and no post chain, into a target of
    /// the format the scene draws its pictures in
    /// ([`TextureFormat::Bgra8UnormSrgb`]).
    pub fn render_to_texture_with_depth<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        target: TextureId,
        depth: TextureId,
        clear: [f32; 4],
        viewport: [f32; 2],
    ) -> bool {
        let kept = self.encode(
            backend,
            RenderTarget::Texture(target),
            clear,
            viewport,
            &Region::Full,
            Some(depth),
        );
        // Only an encoding surface drew this frame through the working target.
        if let Some(output) = self.output.as_mut().filter(|o| o.encodes()) {
            output.forget();
        }
        kept
    }

    /// Encode the staged draws into both layers of `target`, a two-layer
    /// array ([`GpuBackend::create_texture_array`]) `viewport` pixels a
    /// layer, in one pass: a scene whose frame both eyes see
    /// ([`SceneFrame::stereo`](crate::scene3d::SceneFrame::stereo)) over the
    /// whole viewport with nothing over it, its first eye into layer 0 and
    /// the other into layer 1. Nothing is presented.
    ///
    /// Whether it did: `false`, having drawn nothing, where the device
    /// draws one view a pass ([`Caps::multiview`](viso_gpu::Caps::multiview)),
    /// the staged draws are not that scene alone, or the scene reads its
    /// view once drawn (a post chain, the ambient occlusion, the bounced
    /// light, the screen's reflections, water). Each eye is then drawn into
    /// its layer ([`GpuBackend::texture_layer`]), one frame an eye.
    pub fn render_views_to_texture<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        target: TextureId,
        clear: [f32; 4],
        viewport: [f32; 2],
    ) -> bool {
        if !backend.caps().multiview {
            return false;
        }
        let Some((at, slot)) = self.direct_scene(viewport, true, true) else {
            return false;
        };
        if !self.scene3d.as_ref().is_some_and(|lane| lane.stereo(slot)) || self.draws_over(at) {
            return false;
        }
        self.encode(
            backend,
            RenderTarget::Views(target),
            clear,
            viewport,
            &Region::Full,
            None,
        );
        true
    }

    /// [`render_views_to_texture`](Self::render_views_to_texture), each
    /// eye's depth drawn into its layer of `depth`, a two-layer
    /// [`TextureFormat::Depth32Float`] render-target array the size of
    /// `target`, and kept there as
    /// [`render_to_texture_with_depth`](Self::render_to_texture_with_depth)
    /// keeps it. `None` where it drew nothing (as `render_views_to_texture`
    /// answers `false`); else whether `depth` holds the scene's.
    pub fn render_views_to_texture_with_depth<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        target: TextureId,
        depth: TextureId,
        clear: [f32; 4],
        viewport: [f32; 2],
    ) -> Option<bool> {
        if !backend.caps().multiview {
            return None;
        }
        let (at, slot) = self.direct_scene(viewport, true, true)?;
        if !self.scene3d.as_ref().is_some_and(|lane| lane.stereo(slot)) || self.draws_over(at) {
            return None;
        }
        Some(self.encode(
            backend,
            RenderTarget::Views(target),
            clear,
            viewport,
            &Region::Full,
            Some(depth),
        ))
    }

    /// Build the draw list and hand it to the backend (no present).
    ///
    /// Emits one [`RenderPass`] per entry of the compiled plan the render graph
    /// produced in [`upload`](Self::upload), in plan order: every offscreen and
    /// blur pass in dependency order, then the surface pass. The graph validated
    /// that order (every source is written strictly before it is read, so an
    /// aliased target is never read after being reclaimed), merged the passes that
    /// share an attachment, and lowered each one's load op. A merged pass carries
    /// several works and encodes them back to back into the one attachment. Each
    /// offscreen pass uses its own pooled-extent viewport uniform; the surface pass
    /// uses `viewport`.
    ///
    /// A `redraw` of rects keeps the surface's pixels and redraws only inside
    /// them (see [`present`]).
    ///
    /// A scene rendering straight into `main` draws against `depth` where
    /// named and keeps it there; whether one did.
    fn encode<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        main: RenderTarget,
        clear: [f32; 4],
        viewport: [f32; 2],
        redraw: &Region,
        depth: Option<TextureId>,
    ) -> bool {
        // A draw of many instances is cut to the run the surface shows, and
        // one of a few dozen to the run a backdrop capture's region does.
        if !self.backdrop_captures.is_empty() {
            self.box_cull_draws();
        } else if matches!(redraw, Region::Full) {
            self.box_view_draws();
        }
        // Both scratch buffers are `Renderer`-owned and borrow-free
        // (`DrawCommand`/`RenderPass` carry no lifetime — uniforms are stored by
        // value). We take them out with `mem::take`, clear them (retaining their
        // backing allocations), refill, and put them back: 0 heap allocations on
        // a steady frame. Taking them out lets the fill loops borrow `&self`
        // (segments, graph, offscreen passes) without aliasing the buffers being
        // filled.
        // A bottom quad that fills the surface becomes its clear.
        let fill = self.background_fill(viewport);
        let clear = fill.unwrap_or(clear);
        let mut commands = std::mem::take(&mut self.commands);
        let mut passes = std::mem::take(&mut self.passes);
        let mut dispatches = std::mem::take(&mut self.dispatches);
        commands.clear();
        passes.clear();
        dispatches.clear();

        // A surface that cannot encode is drawn into the working target, which
        // the last pass encodes into it; so is a frame kept for a drawable that
        // keeps nothing, which the last pass copies in.
        let into = main;
        let keep_frame = self.keep_frame;
        let main = match &mut self.output {
            Some(output) if output.encodes() || keep_frame => {
                let size = physical_size(viewport, self.scale);
                RenderTarget::Texture(output.target(backend, size))
            }
            _ => main,
        };

        // The scenes filled since they last rendered, ahead of the 2D passes
        // that composite their targets; one that covers the surface renders
        // straight into it, and the surface pass draws on from after it.
        let direct = self.direct_scene(
            viewport,
            matches!(redraw, Region::Full),
            matches!(into, RenderTarget::Views(_)),
        );
        let kept_depth = self.scene3d.as_mut().is_some_and(|lane| {
            lane.encode(
                &mut commands,
                &mut passes,
                &mut dispatches,
                direct.map(|(_, slot)| (slot, main, depth)),
            )
        });
        let under = direct.map(|(at, _)| at);

        // A capture whose texture still holds what lies behind it now skips
        // its pass and its blur ladder.
        let mut reuse = std::mem::take(&mut self.capture_reuse);
        reuse.clear();
        for i in 0..self.backdrop_captures.len() {
            let key = self.capture_content(i);
            reuse.push((key, self.captures_drawn.get(i) == Some(&Some(key))));
        }
        // So does a layer whose target still holds its content, and every
        // layer drawn into it.
        let mut layers = std::mem::take(&mut self.layer_reuse);
        layers.clear();
        for i in 0..self.offscreen_passes.len() {
            let key = self.layer_content(i);
            let pass = &self.offscreen_passes[i];
            let kept = pass.parent.is_some_and(|p| layers[p as usize].1)
                || (pass.pinned
                    && pass
                        .sample
                        .is_some_and(|s| !self.targets_assigned || self.transient.kept(s))
                    && self.layers_held.get(i).and_then(|h| h.drawn) == Some(key));
            layers.push((key, kept));
        }
        self.keep_layer_textures(backend);
        let captures = &self.backdrop_captures;
        let offscreen = &self.offscreen_passes;
        let layer_kept = |range: fn(&OffscreenPass) -> [u32; 2], j: u32| {
            offscreen.iter().zip(&layers).any(|(p, &(_, kept))| {
                let [from, to] = range(p);
                kept && (from..to).contains(&j)
            })
        };
        let kept = |work: &PassWork| match *work {
            PassWork::BackdropCapture(i) => reuse[i as usize].1,
            PassWork::Offscreen(i) => layers[i as usize].1,
            PassWork::Blur(j) => {
                captures
                    .iter()
                    .zip(&reuse)
                    .any(|(c, &(_, kept))| kept && (c.blurs[0]..c.blurs[1]).contains(&j))
                    || layer_kept(|p| p.blurs, j)
            }
            PassWork::ColorTransform(j) => layer_kept(|p| p.colors, j),
            PassWork::Filter(j) => layer_kept(|p| p.filters, j),
            PassWork::Surface => false,
        };
        let mut skipped = 0;
        let mut layers_skipped = 0;

        for pass in self.graph.passes() {
            let works = self.graph.works(pass);
            if works.iter().all(kept) {
                skipped += works
                    .iter()
                    .filter(|w| matches!(w, PassWork::BackdropCapture(_)))
                    .count() as u64;
                layers_skipped += works
                    .iter()
                    .filter(|w| matches!(w, PassWork::Offscreen(_)))
                    .count() as u64;
                continue;
            }
            // Every work in a merged pass writes the same attachment, hence shares
            // its pooled extent, so one viewport uniform covers the whole pass. Its
            // bytes are copied by value into each command.
            let vp = match works[0] {
                PassWork::Offscreen(i) => self.offscreen_passes[i as usize].viewport,
                PassWork::Blur(i) => self.blur_passes[i as usize].viewport,
                PassWork::ColorTransform(i) => self.color_passes[i as usize].viewport,
                PassWork::Filter(i) => self.filter_passes[i as usize].viewport,
                PassWork::BackdropCapture(i) => self.backdrop_captures[i as usize].viewport,
                PassWork::Surface => viewport,
            };
            // Target pixels per unit of `vp`: a layer's target and a capture
            // are sized in points, the blur and color steps in pixels.
            let density = match works[0] {
                PassWork::Offscreen(_) | PassWork::BackdropCapture(_) => [self.scale; 2],
                PassWork::Blur(_) | PassWork::ColorTransform(_) | PassWork::Filter(_) => [1.0; 2],
                PassWork::Surface => surface_density(viewport, self.scale),
            };
            let uniforms = view_uniforms(vp, density, Affine2::IDENTITY, [None; 2]);
            let first_command = commands.len() as u32;
            // The quads the pass ordered by depth so far.
            let mut order = 0;
            for work in works {
                match *work {
                    // A layer's own content: every segment routed to this pass.
                    PassWork::Offscreen(i) => {
                        for seg in self
                            .draws
                            .iter()
                            .filter(|seg| seg.target == PassTarget::Offscreen(i as usize))
                        {
                            self.push_ordered(
                                &mut commands,
                                self.command_for(seg, vp, density),
                                seg.cover,
                                density,
                                &mut order,
                            );
                        }
                    }
                    // One step of a separable blur ladder: a single
                    // full-target quad reading the previous step's target.
                    PassWork::Blur(i) => {
                        let blur = &self.blur_passes[i as usize];
                        commands.push(DrawCommand {
                            pipeline: self.blur_pipeline,
                            bind_group: Some(self.transient.bind_group(blur.source)),
                            geometry: Geometry::Generated { count: 1 },
                            instance_buffer: self
                                .blur_pool
                                .buffer()
                                .expect("blur pool buffer exists when a blur pass references it"),
                            instance_offset: blur.instance as usize * BLUR_STRIDE,
                            uniforms,
                            scissor: None,
                        });
                    }
                    // One op of a color chain that could not fuse all the way down:
                    // a single full-target quad applying one matrix
                    // (plus gamma) to the previous op's target. A fully fusable
                    // chain emits none of these — its one op rides the composite.
                    PassWork::ColorTransform(i) => {
                        let color = &self.color_passes[i as usize];
                        commands.push(DrawCommand {
                            pipeline: self.color_transform_pipeline,
                            bind_group: Some(self.transient.bind_group(color.source)),
                            geometry: Geometry::Generated { count: 1 },
                            instance_buffer: self.color_transform_pool.buffer().expect(
                                "color-transform pool buffer exists when a color pass references it",
                            ),
                            instance_offset: color.instance as usize * COLOR_TRANSFORM_STRIDE,
                            uniforms,
                            scissor: None,
                        });
                    }
                    // One filter pass of a layer: a full-target quad reading
                    // the previous step's target and the filter's table.
                    PassWork::Filter(i) => {
                        let filter = &self.filter_passes[i as usize];
                        let Some(bind_group) = filter.bind_group else {
                            continue;
                        };
                        commands.push(DrawCommand {
                            pipeline: self.layer_filter_pipeline,
                            bind_group: Some(bind_group),
                            geometry: Geometry::Generated { count: 1 },
                            instance_buffer: self.layer_filter_pool.buffer().expect(
                                "layer-filter pool buffer exists when a filter pass references it",
                            ),
                            instance_offset: filter.instance as usize * LAYER_FILTER_STRIDE,
                            uniforms,
                            scissor: None,
                        });
                    }
                    // The content behind one (or one shared group of) backdrop
                    // layers, re-rendered into a tight ROI target: the surface
                    // draws `lower_from_scene` copied for this capture, those
                    // reaching its region where their roots are now, a draw of
                    // many cut to the run of its instances that reach it.
                    PassWork::BackdropCapture(i) => {
                        let roi = self.backdrop_captures[i as usize].roi;
                        for seg in self
                            .draws
                            .iter()
                            .filter(|seg| seg.target == PassTarget::Capture(i as usize))
                        {
                            if let Some(cover) = seg.cover.filter(|_| !lowered_in_capture(seg.kind))
                            {
                                let place = self.transforms.place(seg.space.slot);
                                let cover = match place.is_identity() {
                                    true => cover,
                                    false => cover.transform_bounds(&place),
                                };
                                if !cover.intersects(roi) {
                                    continue;
                                }
                            }
                            let mut command = self.command_for(seg, vp, density);
                            if let Some(cull) = self.cull_for(seg, 0)
                                && !self.cut_to(&mut command, &cull, roi)
                            {
                                continue;
                            }
                            self.push_ordered(
                                &mut commands,
                                command,
                                seg.cover,
                                density,
                                &mut order,
                            );
                        }
                    }
                    // The frame's visible result: everything not routed offscreen,
                    // composites included.
                    PassWork::Surface => {
                        let mut surface = std::mem::take(&mut self.partial_scratch);
                        surface.clear();
                        let mut skip = fill.is_some() && under.is_none();
                        let partial = matches!(redraw, Region::Rects(_));
                        let surface_commands = self
                            .draws
                            .iter()
                            .enumerate()
                            .filter(|(at, seg)| {
                                seg.target == PassTarget::Main && under.is_none_or(|u| *at > u)
                            })
                            .filter_map(|(_, seg)| {
                                // Where a partial redraw finds it on the
                                // surface, to draw it only into the damaged
                                // rects it reaches.
                                let placed = partial.then(|| self.surface_reach(seg)).flatten();
                                let mut command =
                                    (self.command_for(seg, vp, density), seg.cover, placed);
                                let mut skipped = 0;
                                if std::mem::take(&mut skip) {
                                    // The background quad is the clear: draw the
                                    // rest of its run.
                                    let Geometry::Generated { count } = &mut command.0.geometry
                                    else {
                                        unreachable!("a quad run is generated geometry")
                                    };
                                    *count -= 1;
                                    command.0.instance_offset += QUAD_STRIDE;
                                    if *count == 0 {
                                        return None;
                                    }
                                    skipped = 1;
                                }
                                // A whole frame cuts only a draw of many.
                                let cull = self
                                    .cull_for(seg, skipped)
                                    .filter(|c| partial || Self::cuts_to_view(c));
                                Some((command, cull))
                            });
                        let Region::Rects(rects) = redraw else {
                            for ((mut command, cover, _), cull) in surface_commands {
                                if let Some(cull) = cull
                                    && !self.cut_to_view(&mut command, &cull, vp)
                                {
                                    continue;
                                }
                                self.push_ordered(
                                    &mut commands,
                                    command,
                                    cover,
                                    density,
                                    &mut order,
                                );
                            }
                            self.partial_scratch = surface;
                            continue;
                        };
                        surface.extend(
                            surface_commands
                                .map(|((command, _, placed), cull)| (command, placed, cull)),
                        );
                        self.push_partial_surface(&mut commands, rects, vp, &surface);
                        self.partial_scratch = surface;
                    }
                }
            }
            // A scene drew the whole surface and nothing lies over it.
            if under.is_some() && pass.writes().is_none() && commands.len() as u32 == first_command
            {
                continue;
            }
            passes.push(RenderPass {
                target: match pass.writes() {
                    Some(target) => RenderTarget::Texture(self.transient.texture(target)),
                    None => main,
                },
                load: match pass.load() {
                    PassLoad::ClearTransparent => LoadOp::Clear([0.0, 0.0, 0.0, 0.0]),
                    // A partial redraw keeps the surface and clears its rects.
                    PassLoad::ClearBackground if matches!(redraw, Region::Rects(_)) => LoadOp::Load,
                    // A scene that covers the surface has drawn it.
                    PassLoad::ClearBackground if under.is_some() => LoadOp::Load,
                    PassLoad::ClearBackground => LoadOp::Clear(clear),
                },
                depth: None,
                first_command,
                command_count: commands.len() as u32 - first_command,
            });
        }
        if let Some(output) = self.output.as_ref().filter(|o| o.encodes() || keep_frame) {
            output.push(backend, &mut commands, &mut passes, into);
        }

        backend.encode(&DrawList {
            commands: &commands,
            passes: &passes,
            dispatches: &dispatches,
        });
        self.texture_tables.encoded();
        self.present.stats.captures_kept += skipped;
        self.present.stats.layers_kept += layers_skipped;
        // Every capture the graph holds was drawn or kept: the surface reads
        // them all.
        for (drawn, &(key, _)) in self.captures_drawn.iter_mut().zip(&reuse) {
            *drawn = Some(key);
        }
        self.capture_reuse = reuse;
        // So is every layer: a pinned one holds its content now.
        self.layers_held
            .resize(self.offscreen_passes.len(), LayerHeld::default());
        for ((held, pass), &(key, _)) in self
            .layers_held
            .iter_mut()
            .zip(&self.offscreen_passes)
            .zip(&layers)
        {
            held.still = held.key == key;
            held.still_for = match held.still {
                true => held.still_for.saturating_add(1),
                false => 0,
            };
            held.asked &= held.still;
            held.key = key;
            held.drawn = pass.pinned.then_some(key);
        }
        // Only a whole upload pins: one that held still since, and is not
        // drawn inside a pinned layer, asks for it once.
        for (i, pass) in self.offscreen_passes.iter().enumerate() {
            let held = &mut self.layers_held[i];
            let inside = pass
                .parent
                .is_some_and(|p| self.offscreen_passes[p as usize].pinned);
            if pass.sample.is_some()
                && !pass.pinned
                && !inside
                && !held.asked
                && held.still_for >= LAYER_STILL_ENCODES
            {
                held.asked = true;
                self.repin = true;
            }
        }
        self.layer_reuse = layers;
        self.targets_assigned = false;

        // Return the buffers so their capacity is reused next frame.
        self.commands = commands;
        self.passes = passes;
        self.dispatches = dispatches;
        kept_depth
    }

    /// Where `seg` may draw on the surface, its run placed by its transform
    /// root and cut by its clip; `None` when that is not known.
    fn surface_reach(&self, seg: &Segment) -> Option<Rect> {
        let cover = seg.cover?;
        let place = self.transforms.place(seg.space.slot);
        let cover = if place.is_identity() {
            cover
        } else {
            cover.transform_bounds(&place)
        };
        Some(match self.transforms.clip(seg.space, seg.clip) {
            Some(clip) => cover.intersect(clip),
            None => cover,
        })
    }

    /// Push `command` into a pass's `commands`: a run of quads, where the pass
    /// has a depth of its own, as its opaque cores where they pay
    /// ([`cores_pay`]) and then itself over them ([`QuadDepth`]), after the
    /// `order` quads ordered before it. A partial redraw draws its commands
    /// once a damaged rect, so it keeps them whole.
    fn push_ordered(
        &self,
        commands: &mut Vec<DrawCommand>,
        command: DrawCommand,
        cover: Option<Rect>,
        density: [f32; 2],
        order: &mut u32,
    ) {
        match self.quad_depth {
            Some(depth) if command.pipeline == self.quad_pipeline => {
                let pixels = cover.map(|c| c.w * c.h * density[0] * density[1]);
                let cores = cores_pay(&self.quad_scratch, &command, density);
                commands.extend(
                    depth
                        .split(command, pixels, cores, order)
                        .into_iter()
                        .flatten(),
                );
            }
            _ => commands.push(command),
        }
    }

    /// The color the surface pass clears to in place of its first draw: an
    /// opaque, square, borderless quad that covers the whole surface, unclipped
    /// and unmoved, painted before anything else. Clearing to it costs nothing,
    /// where shading it fills every pixel of the window once more. `None` keeps
    /// the window's own clear and draws the quad.
    pub(super) fn background_fill(&self, viewport: [f32; 2]) -> Option<[f32; 4]> {
        let seg = self.draws.iter().find(|s| s.target == PassTarget::Main)?;
        if seg.kind != SegmentKind::Quad
            || seg.count == 0
            || !self.transforms.place(seg.space.slot).is_identity()
            || self.transforms.clip(seg.space, seg.clip).is_some()
            || self.transforms.rounds(seg.space, true) != [None; 2]
        {
            return None;
        }
        let q = self.quad_scratch.get(seg.start as usize)?;
        let covers = q.rect_pos[0] <= 0.0
            && q.rect_pos[1] <= 0.0
            && q.rect_pos[0] + q.rect_size[0] >= viewport[0]
            && q.rect_pos[1] + q.rect_size[1] >= viewport[1];
        (covers && q.color[3] == 1.0 && q.radius <= 0.0 && q.border_width <= 0.0).then_some(q.color)
    }

    /// Map one [`Segment`] to its [`DrawCommand`] in a pass of `viewport`: the
    /// draw goes to its transform root's place, and its scissor is the clip as
    /// that place leaves it. A draw in an offscreen pass goes where its root is
    /// from the pass's root, in the pass's space, and keeps its clip. A draw
    /// in a backdrop capture goes where it does on the surface, then into the
    /// capture's space, its region's corner at the origin.
    fn command_for(&self, seg: &Segment, viewport: [f32; 2], density: [f32; 2]) -> DrawCommand {
        let place = self.transforms.place(seg.space.slot);
        // Where a capture's region sits on the surface, for a surface draw
        // drawn again in it.
        let shift = match seg.target {
            PassTarget::Capture(i) if !lowered_in_capture(seg.kind) => {
                let roi = self.backdrop_captures[i].roi;
                Some([roi.x, roi.y])
            }
            _ => None,
        };
        let (place, clip) = match seg.target {
            PassTarget::Offscreen(i) => {
                let pass = &self.offscreen_passes[i];
                let base = self.transforms.place(pass.slot);
                let place = if place == base {
                    Affine2::IDENTITY
                } else {
                    let (x, y) = (pass.rect.x, pass.rect.y);
                    Affine2::translate(x, y)
                        .then(&place)
                        .then(&base.inverse())
                        .then(&Affine2::translate(-x, -y))
                };
                (place, seg.clip)
            }
            // Lowered at the capture's origin, its clip rebased there.
            PassTarget::Capture(_) if shift.is_none() => (place, seg.clip),
            PassTarget::Main | PassTarget::Capture(_) => {
                (place, self.transforms.clip(seg.space, seg.clip))
            }
        };
        let (place, clip) = match shift {
            Some([x, y]) => (
                place.then(&Affine2::translate(-x, -y)),
                clip.map(|c| Rect::new(c.x - x, c.y - y, c.w, c.h)),
            ),
            None => (place, clip),
        };
        // A rounded clip in an offscreen pass stays where its pass drew it; on
        // the surface, and in a capture of it, it moves with its root.
        let moves = !matches!(seg.target, PassTarget::Offscreen(_));
        // A line mesh's frame and place map its positions before the pass's.
        let place = match seg.kind {
            SegmentKind::Lines { place: p } => Affine2 {
                a: p.scale[0],
                b: 0.0,
                c: 0.0,
                d: p.scale[1],
                e: p.offset[0],
                f: p.offset[1],
            }
            .then(&place),
            _ => place,
        };
        let mut rounds = self.transforms.rounds(seg.space, moves);
        if let Some([x, y]) = shift {
            for (rect, _, _) in rounds.iter_mut().flatten() {
                *rect = Rect::new(rect.x - x, rect.y - y, rect.w, rect.h);
            }
        }
        let uniforms = view_uniforms(viewport, density, place, rounds);
        let scissor = clip.map(|c| clip_to_scissor(c, viewport, self.scale));
        match seg.kind {
            SegmentKind::Quad => DrawCommand {
                pipeline: self.quad_pipeline,
                bind_group: None,
                geometry: Geometry::Generated { count: seg.count },
                instance_buffer: self
                    .quad_pool
                    .buffer()
                    .expect("quad pool buffer exists when a quad segment references it"),
                instance_offset: seg.start as usize * QUAD_STRIDE,
                uniforms,
                scissor,
            },
            SegmentKind::AnalyticRRect => DrawCommand {
                pipeline: self.analytic_rrect_pipeline,
                bind_group: None,
                geometry: Geometry::Generated { count: seg.count },
                instance_buffer: self.analytic_rrect_pool.buffer().expect(
                    "analytic-rrect pool buffer exists when an analytic-rrect segment references it",
                ),
                instance_offset: seg.start as usize * ANALYTIC_RRECT_STRIDE,
                uniforms,
                scissor,
            },
            SegmentKind::AnalyticEllipse => DrawCommand {
                pipeline: self.analytic_ellipse_pipeline,
                bind_group: None,
                geometry: Geometry::Generated { count: seg.count },
                instance_buffer: self.analytic_ellipse_pool.buffer().expect(
                    "analytic-ellipse pool buffer exists when an analytic-ellipse segment references it",
                ),
                instance_offset: seg.start as usize * ANALYTIC_ELLIPSE_STRIDE,
                uniforms,
                scissor,
            },
            SegmentKind::AnalyticCapsule => DrawCommand {
                pipeline: self.analytic_capsule_pipeline,
                bind_group: None,
                geometry: Geometry::Generated { count: seg.count },
                instance_buffer: self.analytic_capsule_pool.buffer().expect(
                    "analytic-capsule pool buffer exists when an analytic-capsule segment references it",
                ),
                instance_offset: seg.start as usize * ANALYTIC_CAPSULE_STRIDE,
                uniforms,
                scissor,
            },
            SegmentKind::AnalyticLine => DrawCommand {
                pipeline: self.analytic_line_pipeline,
                bind_group: None,
                geometry: Geometry::Generated { count: seg.count },
                instance_buffer: self.analytic_line_pool.buffer().expect(
                    "analytic-line pool buffer exists when an analytic-line segment references it",
                ),
                instance_offset: seg.start as usize * ANALYTIC_LINE_STRIDE,
                uniforms,
                scissor,
            },
            SegmentKind::AnalyticShadow => DrawCommand {
                pipeline: self.analytic_shadow_pipeline,
                bind_group: None,
                geometry: Geometry::Generated { count: seg.count },
                instance_buffer: self.analytic_shadow_pool.buffer().expect(
                    "analytic-shadow pool buffer exists when an analytic-shadow segment references it",
                ),
                instance_offset: seg.start as usize * SHADOW_STRIDE,
                uniforms,
                scissor,
            },
            SegmentKind::Image { bind_group } | SegmentKind::Erase { bind_group, .. } => DrawCommand {
                pipeline: match seg.kind {
                    SegmentKind::Erase { by: Erase::In, .. } => self.keep_pipeline,
                    SegmentKind::Erase { .. } => self.erase_pipeline,
                    _ => self.image_pipeline_for(bind_group),
                },
                bind_group: Some(bind_group),
                geometry: Geometry::Generated { count: seg.count },
                instance_buffer: self
                    .image_pool
                    .buffer()
                    .expect("image pool buffer exists when an image segment references it"),
                instance_offset: seg.start as usize * IMAGE_STRIDE,
                uniforms,
                scissor,
            },
            // A composite whose layer fused a color chain: the same quad an
            // `Image` segment would draw, through the pipeline that applies the
            // fused matrix.
            SegmentKind::ColorTransform { bind_group } => DrawCommand {
                pipeline: self.color_transform_pipeline,
                bind_group: Some(bind_group),
                geometry: Geometry::Generated { count: seg.count },
                instance_buffer: self.color_transform_pool.buffer().expect(
                    "color-transform pool buffer exists when a color segment references it",
                ),
                instance_offset: seg.start as usize * COLOR_TRANSFORM_STRIDE,
                uniforms,
                scissor,
            },
            // An isolated layer's blend composite: the same quad again, through the
            // pipeline that samples both the layer and its destination snapshot and
            // writes with `Replace`; an ink layer's, over the target.
            SegmentKind::AdvancedBlend { bind_group, ink } => DrawCommand {
                pipeline: match ink {
                    true => self.ink_pipeline,
                    false => self.advanced_blend_pipeline,
                },
                bind_group: Some(bind_group),
                geometry: Geometry::Generated { count: seg.count },
                instance_buffer: self.advanced_blend_pool.buffer().expect(
                    "advanced-blend pool buffer exists when a blend segment references it",
                ),
                instance_offset: seg.start as usize * ADVANCED_BLEND_STRIDE,
                uniforms,
                scissor,
            },
            // A layer seen in perspective: the layer's box through its
            // homography, sampling the layer.
            SegmentKind::Projected { bind_group } => DrawCommand {
                pipeline: self.projected_pipeline,
                bind_group: Some(bind_group),
                geometry: Geometry::Generated { count: seg.count },
                instance_buffer: self.projected_pool.buffer().expect(
                    "projected pool buffer exists when a projected segment references it",
                ),
                instance_offset: seg.start as usize * PROJECTED_STRIDE,
                uniforms,
                scissor,
            },
            // A frosted material surface: the same generated quad, through the
            // pipeline that samples the shared blurred backdrop and applies the
            // whole material chain in one fragment.
            SegmentKind::Program { slot, bind_group } => {
                self.programs
                    .command(slot, bind_group, seg.start, seg.count, viewport, scissor)
            }
            SegmentKind::Material { bind_group } => DrawCommand {
                pipeline: self.material_pipeline,
                bind_group: Some(bind_group),
                geometry: Geometry::Generated { count: seg.count },
                instance_buffer: self
                    .material_pool
                    .buffer()
                    .expect("material pool buffer exists when a material segment references it"),
                instance_offset: seg.start as usize * MATERIAL_STRIDE,
                uniforms,
                scissor,
            },
            SegmentKind::GlyphRun { bind_group } => DrawCommand {
                pipeline: self.glyph_pipeline,
                bind_group: Some(bind_group),
                geometry: Geometry::Generated { count: seg.count },
                instance_buffer: self
                    .glyph_pool
                    .buffer()
                    .expect("glyph pool buffer exists when a glyph segment references it"),
                instance_offset: seg.start as usize * GLYPH_STRIDE,
                uniforms,
                scissor,
            },
            // Both text lanes index one buffer at one stride: the lane picks the
            // pipeline, not the geometry.
            SegmentKind::MtsdfRun { bind_group } => DrawCommand {
                pipeline: self.mtsdf_pipeline,
                bind_group: Some(bind_group),
                geometry: Geometry::Generated { count: seg.count },
                instance_buffer: self
                    .glyph_pool
                    .buffer()
                    .expect("glyph pool buffer exists when an mtsdf segment references it"),
                instance_offset: seg.start as usize * GLYPH_STRIDE,
                uniforms,
                scissor,
            },
            SegmentKind::CurveRun { bind_group } => DrawCommand {
                pipeline: self.curves_pipeline,
                bind_group: Some(bind_group),
                geometry: Geometry::Generated { count: seg.count },
                instance_buffer: self
                    .glyph_pool
                    .buffer()
                    .expect("glyph pool buffer exists when a curve segment references it"),
                instance_offset: seg.start as usize * GLYPH_STRIDE,
                uniforms,
                scissor,
            },
            SegmentKind::Gradient { bind_group } => DrawCommand {
                pipeline: self.gradient_pipeline,
                bind_group: Some(bind_group),
                geometry: Geometry::Generated { count: seg.count },
                instance_buffer: self
                    .gradient_pool
                    .buffer()
                    .expect("gradient pool buffer exists when a gradient segment references it"),
                instance_offset: seg.start as usize * GRADIENT_STRIDE,
                uniforms,
                scissor,
            },
            SegmentKind::Mesh => {
                let vertex_buffer = self
                    .meshes
                    .vertex_buffer()
                    .expect("mesh vertex buffer exists when a mesh segment references it");
                DrawCommand {
                    pipeline: self.mesh_pipeline,
                    bind_group: None,
                    geometry: Geometry::IndexedMesh {
                        vertex_buffer,
                        index_buffer: self.meshes.index_buffer().expect(
                            "mesh index buffer exists when a mesh segment references it",
                        ),
                        // Path/Mesh indices are rebased into the resident 32-bit
                        // index buffer, so the frame draw is always U32. Native
                        // 16-bit index buffers live on the static geometry store,
                        // which selects its own width.
                        index_format: IndexFormat::U32,
                        index_offset: seg.start,
                        index_count: seg.count,
                    },
                    // The mesh draw reads its per-vertex buffer at index 0 and has
                    // no per-instance data; the instance buffer is unused (the
                    // vertex buffer is passed only to fill the field).
                    instance_buffer: vertex_buffer,
                    instance_offset: 0,
                    uniforms,
                    scissor,
                }
            }
            SegmentKind::PaintMesh { bind_group } => {
                let vertex_buffer = self
                    .paint_meshes
                    .vertex_buffer()
                    .expect("paint vertex buffer exists when a paint segment references it");
                DrawCommand {
                    pipeline: self.paint_pipeline,
                    bind_group: Some(bind_group),
                    geometry: Geometry::IndexedMesh {
                        vertex_buffer,
                        index_buffer: self.paint_meshes.index_buffer().expect(
                            "paint index buffer exists when a paint segment references it",
                        ),
                        index_format: IndexFormat::U32,
                        index_offset: seg.start,
                        index_count: seg.count,
                    },
                    instance_buffer: vertex_buffer,
                    instance_offset: 0,
                    uniforms,
                    scissor,
                }
            }
            SegmentKind::Lines { .. } => {
                let vertex_buffer = self
                    .line_meshes
                    .vertex_buffer()
                    .expect("line vertex buffer exists when a line segment references it");
                DrawCommand {
                    pipeline: self.line_pipeline,
                    bind_group: None,
                    geometry: Geometry::IndexedMesh {
                        vertex_buffer,
                        index_buffer: self.line_meshes.index_buffer().expect(
                            "line index buffer exists when a line segment references it",
                        ),
                        index_format: IndexFormat::U32,
                        index_offset: seg.start,
                        index_count: seg.count,
                    },
                    instance_buffer: vertex_buffer,
                    instance_offset: 0,
                    uniforms,
                    scissor,
                }
            }
        }
    }
}

/// Convert a clip rect in logical points into a `(x, y, w, h)` scissor
/// rectangle in integer physical pixels, `scale` of them to a point, clamped
/// to the `viewport` (logical points too).
///
/// Scissor rects must stay within the surface — Metal errors on an
/// out-of-bounds `setScissorRect`. We floor the origin and ceil the far edge so
/// the integer rect never clips *inside* the requested float rect, then clamp
/// both to `[0, viewport]`. A fully off-screen or empty clip yields a zero-area
/// rect (draws nothing), which is the correct clip result.
pub(crate) fn clip_to_scissor(clip: Rect, viewport: [f32; 2], scale: f32) -> (u32, u32, u32, u32) {
    let vw = (viewport[0] * scale).round().max(0.0);
    let vh = (viewport[1] * scale).round().max(0.0);
    let x0 = (clip.x * scale).floor().clamp(0.0, vw);
    let y0 = (clip.y * scale).floor().clamp(0.0, vh);
    let x1 = ((clip.x + clip.w) * scale).ceil().clamp(0.0, vw);
    let y1 = ((clip.y + clip.h) * scale).ceil().clamp(0.0, vh);
    (
        x0 as u32,
        y0 as u32,
        (x1 - x0).max(0.0) as u32,
        (y1 - y0).max(0.0) as u32,
    )
}

/// `rect` grown to the grid of physical pixels, `scale` to a logical point.
/// What of a root placed at `place` the surface `surface` shows, in the
/// root's space.
fn seen_from(surface: Rect, place: &Affine2) -> Rect {
    if place.is_identity() {
        surface
    } else {
        surface.transform_bounds(&place.inverse())
    }
}

fn snap(rect: Rect, scale: f32) -> Rect {
    if !rect.has_area() {
        return rect;
    }
    let (x0, y0) = ((rect.x * scale).floor(), (rect.y * scale).floor());
    let x1 = ((rect.x + rect.w) * scale).ceil();
    let y1 = ((rect.y + rect.h) * scale).ceil();
    Rect {
        x: x0 / scale,
        y: y0 / scale,
        w: (x1 - x0) / scale,
        h: (y1 - y0) / scale,
    }
}

/// The surface's pixels per point on x and y: its physical size over a
/// viewport of `viewport` points at `scale`.
pub(crate) fn surface_density(viewport: [f32; 2], scale: f32) -> [f32; 2] {
    let size = physical_size(viewport, scale);
    let per = |px: u32, pt: f32| if pt > 0.0 { px as f32 / pt } else { scale };
    [per(size[0], viewport[0]), per(size[1], viewport[1])]
}

/// The physical pixels a viewport of `viewport` points covers at `scale`.
fn physical_size(viewport: [f32; 2], scale: f32) -> [u32; 2] {
    [
        (viewport[0] * scale).round() as u32,
        (viewport[1] * scale).round() as u32,
    ]
}

/// The inline uniform block every built-in reads: the target `viewport`
/// `[width, height]`, then the `place` its draw goes to — its translation
/// (`shift`), then the images of the x and y axes (`axis_x`, `axis_y`) —
/// then the rounded clips it keeps to, innermost first, each one's box and
/// corner radii, or a box of no width for none; last the target's `density`,
/// its pixels per unit of `viewport` on x and y, and their inverses.
/// The two pipelines a run of quads draws through in a pass with a depth of
/// its own: [`core`](Self::core) writes the part of each opaque quad its fill
/// covers whole, without blending, nearer the later the quad; then
/// [`edge`](Self::edge) draws the run as the quad pipeline would, tested
/// against those cores at the same depth, so only what no core covers is
/// shaded and blended. A tile GPU shades only the top core of a pixel.
#[derive(Debug, Clone, Copy)]
struct QuadDepth {
    core: PipelineId,
    /// The cores of eight corners, for a run spread thin enough that what
    /// they cover more than [`core`](Self::core) pays for their triangles.
    octagon: PipelineId,
    edge: PipelineId,
}

/// The fewest device pixels of its cover a quad of a run has for its cores
/// to be octagons. Where quads lie thicker, the triangles a tile takes in
/// cost more than the edge pixels the octagons spare, most of which the
/// cores of later quads hide anyway.
const OCTAGON_PIXELS: f32 = 160.0;

/// The most quads a pass orders by depth: their depths are whole numbers
/// below 2^24 over 2^24, exact in `f32`.
const DEPTH_ORDERS: u32 = 1 << 24;

/// The device pixels the cores of a run's quads cover, on average, for them
/// to pay for their pass: below it the second pass of vertices costs more
/// than the blended fragments the cores spare. Rects of 12 device pixels,
/// cores of 50, lose 4 ns a quad to their cores (Metal, overlapping about
/// three deep); of 18 (cores of 128) they gain 9 ns, of 36 (578) 95 ns.
const CORE_PIXELS: f32 = 80.0;

/// The most quads of a run [`cores_pay`] reads, spread over it.
const CORE_SAMPLES: usize = 64;

/// Whether the quad run `command` draws from `quads` gains by drawing its
/// opaque cores first ([`cores_cover`]) at the run's place and `density`.
/// A translucent quad has no core.
fn cores_pay(quads: &[QuadInstance], command: &DrawCommand, density: [f32; 2]) -> bool {
    let Geometry::Generated { count } = command.geometry else {
        return false;
    };
    let start = command.instance_offset / QUAD_STRIDE;
    let Some(run) = quads.get(start..start + count as usize) else {
        return true;
    };
    let bytes = command.uniforms.as_bytes();
    let word = |i: usize| {
        bytes
            .get(i * 4..i * 4 + 4)
            .map_or(0.0, |w| f32::from_ne_bytes([w[0], w[1], w[2], w[3]]))
    };
    // Device pixels a point spans, the place's axes taken together.
    let det = (word(4) * word(7) - word(5) * word(6)).abs();
    cores_cover(run, (det * density[0] * density[1]).sqrt())
}

/// Whether the cores of the quads of `run` it samples cover [`CORE_PIXELS`]
/// each on average at `per` device pixels a point, as the core pipeline
/// insets them.
fn cores_cover(run: &[QuadInstance], per: f32) -> bool {
    if per <= 0.0 {
        return false;
    }
    let step = (run.len() / CORE_SAMPLES).max(1);
    let (mut area, mut seen) = (0.0, 0.0);
    for q in run.iter().step_by(step) {
        seen += 1.0;
        if q.color[3] < 1.0 {
            continue;
        }
        let half = [q.rect_size[0] * 0.5, q.rect_size[1] * 0.5];
        let k = (2.0 * q.radius).min(half[0].min(half[1]));
        let m = q.border_width + 1.0 / per;
        let inset = m
            .max(k * (1.0 - std::f32::consts::FRAC_1_SQRT_2) + m * std::f32::consts::FRAC_1_SQRT_2);
        let inner = [half[0] - inset, half[1] - inset];
        if inner[0] > 0.0 && inner[1] > 0.0 {
            area += 4.0 * inner[0] * inner[1] * per * per;
        }
    }
    area >= CORE_PIXELS * seen
}

impl QuadDepth {
    /// `command`, a run of quads in a pass with a depth of its own, as its
    /// cores, unless `cores` is false, and then itself over them, ordered
    /// after the `order` quads the pass drew so before; as it is where it
    /// cannot be (a rounded clip, the pass out of depths). `pixels` is the
    /// device area the run may touch. Without cores the run still draws as
    /// the edge, whose coverage is worked out a vertex rather than a pixel.
    fn split(
        self,
        command: DrawCommand,
        pixels: Option<f32>,
        cores: bool,
        order: &mut u32,
    ) -> [Option<DrawCommand>; 2] {
        let Geometry::Generated { count } = command.geometry else {
            return [Some(command), None];
        };
        let bytes = command.uniforms.as_bytes();
        let word = |i: usize| {
            bytes
                .get(i * 4..i * 4 + 4)
                .map_or(0.0, |w| f32::from_ne_bytes([w[0], w[1], w[2], w[3]]))
        };
        // The clip rects' widths: a rounded clip keeps its blend.
        let clipped = word(10) > 0.0 || word(18) > 0.0;
        if clipped || bytes.len() < 36 || DEPTH_ORDERS - *order <= count {
            return [Some(command), None];
        }
        let mut ordered = [0u8; InlineUniforms::MAX];
        ordered[..bytes.len()].copy_from_slice(bytes);
        ordered[32..36].copy_from_slice(&(*order as f32).to_ne_bytes());
        let uniforms = InlineUniforms::new(&ordered[..bytes.len()]);
        *order += count;
        let thin = pixels.is_some_and(|p| p >= count as f32 * OCTAGON_PIXELS);
        [
            cores.then_some(DrawCommand {
                pipeline: if thin { self.octagon } else { self.core },
                uniforms,
                ..command
            }),
            Some(DrawCommand {
                pipeline: self.edge,
                uniforms,
                ..command
            }),
        ]
    }
}

/// How `format` stores color, as a gradient instance's dither code: 0 a
/// float target, which does not band, 1 sRGB bytes, 2 linear bytes, 3 sRGB
/// 5:6:5.
fn dither_store(format: TextureFormat) -> u32 {
    match format {
        TextureFormat::Bgra8UnormSrgb | TextureFormat::Rgba8UnormSrgb => 1,
        TextureFormat::Bgra8Unorm | TextureFormat::Rgba8Unorm => 2,
        TextureFormat::Rgb565Unorm => 3,
        _ => 0,
    }
}

/// Whether a backdrop capture lowers a draw of `kind` again at its own
/// origin rather than drawing the surface's: a program, which writes its
/// own uniforms, takes no place to shift it there.
fn lowered_in_capture(kind: SegmentKind) -> bool {
    matches!(kind, SegmentKind::Program { .. })
}

pub(crate) fn view_uniforms(
    viewport: [f32; 2],
    density: [f32; 2],
    place: Affine2,
    rounds: [Option<crate::transform::Round>; 2],
) -> InlineUniforms {
    let [(rect, radii, shape), (outer, outer_radii, outer_shape)] =
        rounds.map(|round| round.unwrap_or((Rect::ZERO, [0.0; 4], 1.0)));
    let words = [
        viewport[0],
        viewport[1],
        place.e,
        place.f,
        place.a,
        place.b,
        place.c,
        place.d,
        rect.x,
        rect.y,
        rect.w,
        rect.h,
        radii[0],
        radii[1],
        radii[2],
        radii[3],
        outer.x,
        outer.y,
        outer.w,
        outer.h,
        outer_radii[0],
        outer_radii[1],
        outer_radii[2],
        outer_radii[3],
        density[0],
        density[1],
        shape,
        outer_shape,
    ];
    let mut bytes = [0u8; 112];
    for (i, v) in words.into_iter().enumerate() {
        bytes[i * 4..i * 4 + 4].copy_from_slice(&v.to_ne_bytes());
    }
    InlineUniforms::new(&bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color_effect::{ColorEffect, ColorMatrix};
    use crate::primitive::{Border, ImageDraw, LayerClip, Quad, Rgba};
    use viso_gpu::{CpuRaster, RawWindowHandle};

    fn quad(x: f32, y: f32) -> Primitive {
        Primitive::Quad(Quad {
            rect: Rect {
                x,
                y,
                w: 10.0,
                h: 10.0,
            },
            color: Rgba {
                r: 1.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            },
            radius: 0.0,
            border: Border::NONE,
        })
    }

    /// A quad of an explicit size, used to place one child *inside* another so the
    /// two provably overlap without moving the group's content union — the shape a
    /// fixture needs when it is asserting isolation-pass geometry rather than the
    /// planner's fold.
    fn quad_sized(x: f32, y: f32, w: f32, h: f32) -> Primitive {
        Primitive::Quad(Quad {
            rect: Rect { x, y, w, h },
            color: Rgba {
                r: 1.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            },
            radius: 0.0,
            border: Border::NONE,
        })
    }

    fn layer(x: f32, y: f32, w: f32, h: f32) -> Primitive {
        Primitive::Layer(LayerClip {
            clip: Rect { x, y, w, h },
            opacity: 1.0,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        })
    }

    /// A translucent layer: same clip rect, but `opacity < 1` triggers offscreen
    /// compositing.
    fn layer_opacity(x: f32, y: f32, w: f32, h: f32, opacity: f32) -> Primitive {
        Primitive::Layer(LayerClip {
            clip: Rect { x, y, w, h },
            opacity,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        })
    }

    /// A layer whose color chain follows it in the stream: `clip`/`opacity` only,
    /// no blur, so any offscreen it gets is the color chain's doing.
    fn layer_color(clip: Rect, opacity: f32) -> Primitive {
        Primitive::Layer(LayerClip {
            clip,
            opacity,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        })
    }

    fn image(texture: TextureId) -> Primitive {
        Primitive::Image(ImageDraw::new(
            Rect {
                x: 0.0,
                y: 0.0,
                w: 8.0,
                h: 8.0,
            },
            texture,
        ))
    }

    #[test]
    fn a_texture_rewritten_where_it_lies_redraws_what_samples_it() {
        use crate::damage::Region;
        let mut gpu = testing::Gpu::new();
        let texture = gpu.texture();
        let scene = [image(texture), quad(40.0, 40.0)];
        gpu.upload(&scene);
        gpu.present();
        gpu.present();
        assert!(matches!(gpu.r.last_damage(), Region::Empty));
        gpu.r.texture_rewritten(texture);
        gpu.present();
        let Region::Rects(rects) = *gpu.r.last_damage() else {
            panic!("a partial redraw, not {:?}", gpu.r.last_damage());
        };
        let covered = rects.iter().fold(Rect::new(0.0, 0.0, 0.0, 0.0), |u, r| {
            if u.has_area() { u.union(*r) } else { *r }
        });
        assert!(
            covered.contains(1.0, 1.0) && covered.contains(7.0, 7.0),
            "{covered:?}"
        );
        assert!(!covered.contains(45.0, 45.0), "the quad is not redrawn");
        gpu.present();
        assert!(matches!(gpu.r.last_damage(), Region::Empty));
    }

    #[test]
    fn an_image_on_top_shows_where_its_clip_lets_it() {
        let mut gpu = testing::Gpu::new();
        let texture = gpu.texture();
        let top = |gpu: &mut testing::Gpu, scene: &[Primitive]| {
            gpu.upload(scene);
            gpu.r.topmost_image(texture, [testing::SIZE, testing::SIZE])
        };
        let whole = Some(TopImage {
            uv: Rect::new(0.0, 0.0, 1.0, 1.0),
            rect: Rect::new(0.0, 0.0, 8.0, 8.0),
        });
        assert_eq!(top(&mut gpu, &[image(texture)]), whole);
        // Something drawn after it elsewhere leaves it on top; over it, not.
        assert_eq!(top(&mut gpu, &[image(texture), quad(20.0, 20.0)]), whole);
        assert_eq!(top(&mut gpu, &[image(texture), quad(4.0, 4.0)]), None);
        assert_eq!(top(&mut gpu, &[quad(4.0, 4.0), image(texture)]), whole);
        // A sharp clip cuts what shows, and the texture's part with it.
        let clip = Rect::new(2.0, 2.0, 4.0, 4.0);
        assert_eq!(
            top(
                &mut gpu,
                &[layer_color(clip, 1.0), image(texture), Primitive::LayerEnd]
            ),
            Some(TopImage {
                uv: Rect::new(0.25, 0.25, 0.5, 0.5),
                rect: clip,
            })
        );
        // A fade draws it through a pass of its own; a tint changes it.
        assert_eq!(
            top(
                &mut gpu,
                &[layer_color(clip, 0.5), image(texture), Primitive::LayerEnd]
            ),
            None
        );
        let Primitive::Image(mut tinted) = image(texture) else {
            unreachable!()
        };
        tinted.tint.a = 0.5;
        assert_eq!(top(&mut gpu, &[Primitive::Image(tinted)]), None);
        let Primitive::Image(mut turned) = image(texture) else {
            unreachable!()
        };
        turned.turn = 0.5;
        assert_eq!(top(&mut gpu, &[Primitive::Image(turned)]), None);
    }

    #[test]
    fn a_turned_image_draws_turned_about_its_centre() {
        use viso_gpu::{FilterMode, SamplerDesc, TextureDesc, TextureFormat};
        let mut gpu = testing::Gpu::new();
        // Two texels: red on the left, blue on the right.
        let texture = gpu.gpu.create_texture(&TextureDesc {
            width: 2,
            height: 1,
            format: TextureFormat::Bgra8Unorm,
            render_target: false,
            label: "halves",
        });
        gpu.gpu
            .write_texture(texture, 0, 0, 2, 1, &[0, 0, 255, 255, 255, 0, 0, 255]);
        let draw = |turn: f32| {
            Primitive::Image(ImageDraw {
                sampler: SamplerDesc {
                    filter: FilterMode::Nearest,
                    ..SamplerDesc::LINEAR_CLAMP
                },
                turn,
                ..ImageDraw::new(Rect::new(40.0, 50.0, 40.0, 20.0), texture)
            })
        };
        let size = testing::SIZE as usize;
        // Which half of the texture pixel `(x, y)` shows: `r`, `b`, or `-`
        // for none of the image.
        let shows = |pixels: &[u8], x: usize, y: usize| {
            let at = (y * size + x) * 4;
            match (pixels[at + 2], pixels[at]) {
                (255, 0) => 'r',
                (0, 255) => 'b',
                (0, 0) => '-',
                other => panic!("({x}, {y}) is {other:?}"),
            }
        };
        let covered = |pixels: &[u8]| {
            let (mut min, mut max) = ([usize::MAX; 2], [0; 2]);
            for y in 0..size {
                for x in 0..size {
                    if shows(pixels, x, y) != '-' {
                        min = [min[0].min(x), min[1].min(y)];
                        max = [max[0].max(x + 1), max[1].max(y + 1)];
                    }
                }
            }
            [min[0], min[1], max[0], max[1]]
        };

        gpu.upload(&[draw(0.0)]);
        let upright = gpu.present();
        assert_eq!(covered(&upright), [40, 50, 80, 70]);
        assert_eq!(shows(&upright, 45, 60), 'r');
        assert_eq!(shows(&upright, 75, 60), 'b');

        // A quarter turn clockwise stands it on end about (60, 60), its
        // right edge at the bottom.
        gpu.upload(&[draw(std::f32::consts::FRAC_PI_2)]);
        let quarter = gpu.present();
        assert_eq!(covered(&quarter), [50, 40, 70, 80]);
        assert_eq!(shows(&quarter, 60, 45), 'r');
        assert_eq!(shows(&quarter, 60, 75), 'b');
        assert_eq!(shows(&quarter, 45, 60), '-');
        assert_eq!(shows(&quarter, 75, 60), '-');

        // A half turn swaps the halves in place.
        gpu.upload(&[draw(std::f32::consts::PI)]);
        let half = gpu.present();
        assert_eq!(covered(&half), [40, 50, 80, 70]);
        assert_eq!(shows(&half, 45, 60), 'b');
        assert_eq!(shows(&half, 75, 60), 'r');

        // Turned back upright, it draws exactly what it drew before.
        gpu.upload(&[draw(0.0)]);
        assert!(gpu.present() == upright);
    }

    /// Build a renderer over a headless surface, run `upload`, and return the
    /// resulting segments (plus the backend so callers can inspect textures).
    fn segments_for(prims: &[Primitive]) -> Vec<Segment> {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.upload(&mut gpu, prims);
        r.segments.clone()
    }

    /// A solid-filled *concave* path (a chevron/arrow with one reflex vertex,
    /// fill only, no stroke): the self-masked solid-fill case on the CPU
    /// raster, which fills by scanline coverage.
    fn solid_path(ox: f32, oy: f32) -> Primitive {
        use crate::primitive::Point as P;
        Primitive::Path(Box::new(crate::primitive::Path {
            cmds: vec![
                PathCmd::MoveTo(P::new(ox, oy)),
                PathCmd::LineTo(P::new(ox + 16.0, oy + 8.0)),
                PathCmd::LineTo(P::new(ox, oy + 16.0)),
                PathCmd::LineTo(P::new(ox + 6.0, oy + 8.0)), // reflex vertex
                PathCmd::Close,
            ],
            fill: Some(Rgba {
                r: 0.2,
                g: 0.4,
                b: 0.6,
                a: 1.0,
            }),
            stroke: None,
            shadow: None,
            paint: Default::default(),
        }))
    }

    /// A cold masked solid fill rasterizes its coverage once: exactly one mask
    /// build, and it lowers through the gradient lane's cover.
    #[test]
    fn cold_masked_solid_fill_builds_one_mask() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.upload(&mut gpu, &[solid_path(4.0, 4.0)]);
        assert_eq!(r.frame_stats().clip_mask_builds, 1);
        assert!(
            r.segments
                .iter()
                .any(|s| matches!(s.kind, SegmentKind::Gradient { .. })),
            "masked solid fill lowers as a gradient-cover draw"
        );
    }

    /// A stable path re-resolves to its retained slot with no re-raster: the
    /// second identical frame builds zero masks (the stable fast path).
    #[test]
    fn stable_masked_solid_fill_rebuilds_nothing() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.upload(&mut gpu, &[solid_path(4.0, 4.0)]);
        assert_eq!(r.frame_stats().clip_mask_builds, 1);
        r.upload(&mut gpu, &[solid_path(4.0, 4.0)]);
        assert_eq!(r.frame_stats().clip_mask_builds, 0);
    }

    /// A gradient stroke held still draws from its retained coverage without
    /// its outline tessellated again, and forgets its bounds once its
    /// coverage is reclaimed.
    #[test]
    fn a_held_gradient_stroke_keeps_its_coverage_and_bounds() {
        use crate::primitive::{GradientPaint, GradientStop, PathPaint, Point as P, Stroke};
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        let ramp = std::sync::Arc::new(GradientPaint::linear(
            P::new(4.0, 0.0),
            P::new(40.0, 0.0),
            vec![
                GradientStop {
                    offset: 0.0,
                    color: Rgba::new(1.0, 0.0, 0.0, 1.0),
                },
                GradientStop {
                    offset: 1.0,
                    color: Rgba::new(0.0, 0.0, 1.0, 1.0),
                },
            ],
        ));
        let ring = |width: f32| {
            Primitive::Path(Box::new(crate::primitive::Path {
                cmds: vec![
                    PathCmd::MoveTo(P::new(8.0, 8.0)),
                    PathCmd::LineTo(P::new(40.0, 8.0)),
                    PathCmd::LineTo(P::new(24.0, 40.0)),
                    PathCmd::Close,
                ],
                fill: None,
                stroke: Some(Stroke::new(width, Rgba::new(1.0, 1.0, 1.0, 1.0))),
                shadow: None,
                paint: PathPaint {
                    stroke: Some(ramp.clone()),
                    ..PathPaint::default()
                },
            }))
        };
        r.upload(&mut gpu, &[ring(4.0)]);
        assert_eq!(r.frame_stats().clip_mask_builds, 1);
        assert_eq!(r.painted_strokes.len(), 1);
        r.upload(&mut gpu, &[ring(4.0)]);
        assert_eq!(r.frame_stats().clip_mask_builds, 0);
        // A wider stroke is another shape; the narrow one's bounds go with
        // its coverage.
        r.upload(&mut gpu, &[ring(6.0)]);
        assert_eq!(r.frame_stats().clip_mask_builds, 1);
        r.upload(&mut gpu, &[ring(6.0)]);
        assert_eq!(r.painted_strokes.len(), 1);
    }

    /// A concave fill larger than the largest mask page still masks, at the
    /// resolution one page holds, rather than falling to a centroid fan
    /// that would fill its notch.
    #[test]
    fn oversize_masked_solid_fill_masks_at_a_page() {
        use crate::primitive::Point as P;
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        let s = 300.0;
        let path = Primitive::Path(Box::new(crate::primitive::Path {
            cmds: vec![
                PathCmd::MoveTo(P::new(0.0, 0.0)),
                PathCmd::LineTo(P::new(16.0 * s, 8.0 * s)),
                PathCmd::LineTo(P::new(0.0, 16.0 * s)),
                PathCmd::LineTo(P::new(6.0 * s, 8.0 * s)),
                PathCmd::Close,
            ],
            fill: Some(Rgba::new(0.2, 0.4, 0.6, 1.0)),
            stroke: None,
            shadow: None,
            paint: Default::default(),
        }));
        r.upload(&mut gpu, &[path]);
        assert_eq!(r.frame_stats().clip_mask_builds, 1);
        assert!(
            r.segments
                .iter()
                .any(|s| matches!(s.kind, SegmentKind::Gradient { .. })),
            "an oversize fill lowers as a masked draw"
        );
    }

    /// A mask the cache repacks onto another page keeps drawing from a page
    /// that still exists: the masks the last walk dropped are reclaimed before
    /// the next walk resolves any, so no draw it records samples a page given
    /// back.
    #[test]
    fn a_repack_never_leaves_a_draw_on_a_released_page() {
        use crate::primitive::Point as P;
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        let s = 300.0;
        let big = Primitive::Path(Box::new(crate::primitive::Path {
            cmds: vec![
                PathCmd::MoveTo(P::new(0.0, 0.0)),
                PathCmd::LineTo(P::new(16.0 * s, 8.0 * s)),
                PathCmd::LineTo(P::new(0.0, 16.0 * s)),
                PathCmd::LineTo(P::new(6.0 * s, 8.0 * s)),
                PathCmd::Close,
            ],
            fill: Some(Rgba::new(0.2, 0.4, 0.6, 1.0)),
            stroke: None,
            shadow: None,
            paint: Default::default(),
        }));
        // The big fill takes a page whole, so the small one opens another.
        r.upload(&mut gpu, &[big, solid_path(4.0, 4.0)]);
        assert_eq!(r.mask_cache.page_edges().len(), 2);
        // Then only the small one is drawn, frame after frame: once the big
        // one is dropped, it moves to the first page and the second goes.
        for _ in 0..3 {
            r.upload(&mut gpu, &[solid_path(4.0, 4.0)]);
            let mut drawn = 0;
            for seg in &r.segments {
                let SegmentKind::Gradient { bind_group } = seg.kind else {
                    continue;
                };
                let page = r
                    .blend_bindings
                    .iter()
                    .find(|bb| bb.bind_group == bind_group)
                    .map(|bb| bb.destination)
                    .expect("a masked draw binds a cached page");
                assert!(r.mask_pages.contains(page), "the draw samples a live page");
                drawn += 1;
            }
            assert_eq!(drawn, 1, "the fill draws through its page");
        }
        assert_eq!(r.mask_cache.page_edges().len(), 1);
        assert!(
            r.texture_bindings
                .iter()
                .all(|tb| r.mask_pages.contains(tb.texture))
                && r.blend_bindings
                    .iter()
                    .all(|bb| r.mask_pages.contains(bb.destination)),
            "no binding outlives its page"
        );
    }

    /// The same concave outline as `solid_path`, now carrying a drop shadow.
    fn shadowed_path(inner: bool) -> Primitive {
        use crate::primitive::{PathShadow, Point as P};
        Primitive::Path(Box::new(crate::primitive::Path {
            cmds: vec![
                PathCmd::MoveTo(P::new(4.0, 4.0)),
                PathCmd::LineTo(P::new(20.0, 12.0)),
                PathCmd::LineTo(P::new(4.0, 20.0)),
                PathCmd::LineTo(P::new(10.0, 12.0)),
                PathCmd::Close,
            ],
            fill: Some(Rgba {
                r: 0.2,
                g: 0.4,
                b: 0.6,
                a: 1.0,
            }),
            stroke: None,
            shadow: Some(PathShadow {
                color: Rgba {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 0.5,
                },
                offset: [3.0, 4.0],
                sigma: 2.0,
                spread: 0.0,
                inner,
            }),
            paint: Default::default(),
        }))
    }

    /// What `r`'s masked draws are, in submission order: a shadow (its
    /// cover dithered, as a soft ramp bands) or a fill.
    fn masked_draws(r: &Renderer) -> Vec<&'static str> {
        r.segments
            .iter()
            .filter(|s| matches!(s.kind, SegmentKind::Gradient { .. }))
            .flat_map(|s| &r.gradient_scratch[s.start as usize..(s.start + s.count) as usize])
            .map(|i| if i.extend >> 8 != 0 { "shadow" } else { "fill" })
            .collect()
    }

    /// An outer path shadow builds a second mask (distinct from the fill mask, so
    /// keyed apart by sigma) and draws it, offset by the drop, under the fill:
    /// both through the gradient lane's linear cover, in one draw.
    #[test]
    fn outer_path_shadow_builds_a_second_offset_mask() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.upload(&mut gpu, &[shadowed_path(false)]);
        // One build for the shadow silhouette, one for the fill: the sigma-folded
        // key keeps them from colliding on the same slot.
        assert_eq!(r.frame_stats().clip_mask_builds, 2);
        assert_eq!(masked_draws(&r), ["shadow", "fill"]);
    }

    /// An inner path shadow builds its own mask too, and draws over the fill.
    #[test]
    fn inner_path_shadow_draws_over_the_fill() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.upload(&mut gpu, &[shadowed_path(true)]);
        assert_eq!(r.frame_stats().clip_mask_builds, 2);
        assert_eq!(masked_draws(&r), ["fill", "shadow"]);
    }

    /// A stable shadowed path re-resolves both slots with no re-raster.
    #[test]
    fn stable_path_shadow_rebuilds_nothing() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.upload(&mut gpu, &[shadowed_path(false)]);
        assert_eq!(r.frame_stats().clip_mask_builds, 2);
        r.upload(&mut gpu, &[shadowed_path(false)]);
        assert_eq!(r.frame_stats().clip_mask_builds, 0);
    }

    /// Dropping a mask evicts it and leaves the survivor where it is, built
    /// once; bringing the dropped one back builds only it.
    #[test]
    fn eviction_keeps_the_survivors_in_place() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.upload(&mut gpu, &[solid_path(4.0, 4.0), solid_path(30.0, 30.0)]);
        assert_eq!(r.frame_stats().clip_mask_builds, 2);
        r.upload(&mut gpu, &[solid_path(4.0, 4.0)]);
        assert_eq!(r.frame_stats().clip_mask_builds, 0);
        r.upload(&mut gpu, &[solid_path(4.0, 4.0)]);
        assert_eq!(r.frame_stats().clip_mask_builds, 0);
        r.upload(&mut gpu, &[solid_path(4.0, 4.0), solid_path(30.0, 30.0)]);
        assert_eq!(r.frame_stats().clip_mask_builds, 1);
    }

    /// A stroked path is not a self-masked solid fill: it stays on the tessellated
    /// path lane and builds no mask.
    #[test]
    fn stroked_path_skips_mask_lane() {
        use crate::primitive::{Point as P, Stroke};
        let prim = Primitive::Path(Box::new(crate::primitive::Path {
            cmds: vec![
                PathCmd::MoveTo(P::new(4.0, 4.0)),
                PathCmd::LineTo(P::new(20.0, 4.0)),
                PathCmd::LineTo(P::new(12.0, 20.0)),
                PathCmd::Close,
            ],
            fill: Some(Rgba {
                r: 1.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            }),
            stroke: Some(Stroke::new(
                2.0,
                Rgba {
                    r: 0.0,
                    g: 0.0,
                    b: 0.0,
                    a: 1.0,
                },
            )),
            shadow: None,
            paint: Default::default(),
        }));
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.upload(&mut gpu, &[prim]);
        assert_eq!(r.frame_stats().clip_mask_builds, 0);
    }

    /// A convex straight-edge solid fill (a triangle) stays on the tessellated
    /// path lane where triangles are free, which fans it trivially and builds
    /// no mask; a backend that fills by scanline takes it as coverage.
    #[test]
    fn convex_solid_fill_follows_the_backends_path_lane() {
        use crate::primitive::Point as P;
        let prim = Primitive::Path(Box::new(crate::primitive::Path {
            cmds: vec![
                PathCmd::MoveTo(P::new(4.0, 4.0)),
                PathCmd::LineTo(P::new(20.0, 4.0)),
                PathCmd::LineTo(P::new(12.0, 20.0)),
                PathCmd::Close,
            ],
            fill: Some(Rgba {
                r: 0.2,
                g: 0.4,
                b: 0.6,
                a: 1.0,
            }),
            stroke: None,
            shadow: None,
            paint: Default::default(),
        }));
        for (coverage, masks) in [(false, 0), (true, 1)] {
            let mut gpu = CpuRaster::new();
            gpu.set_coverage_paths(coverage);
            let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
            let format = gpu.surface_format(surface);
            let mut r = Renderer::new(&mut gpu, format);
            r.upload(&mut gpu, std::slice::from_ref(&prim));
            assert_eq!(
                r.frame_stats().clip_mask_builds,
                masks,
                "coverage = {coverage}"
            );
        }
    }

    #[test]
    fn adjacent_unclipped_quads_share_one_segment() {
        let segs = segments_for(&[quad(0.0, 0.0), quad(20.0, 20.0)]);
        assert_eq!(segs.len(), 1);
        assert_eq!(segs[0].kind, SegmentKind::Quad);
        assert_eq!(segs[0].count, 2);
        assert_eq!(segs[0].clip, None);
    }

    #[test]
    fn layer_opens_a_clipped_segment_and_layer_end_restores() {
        let segs = segments_for(&[
            quad(0.0, 0.0),              // unclipped
            layer(5.0, 5.0, 30.0, 30.0), // push clip
            quad(10.0, 10.0),            // clipped
            Primitive::LayerEnd,         // pop
            quad(40.0, 40.0),            // unclipped again
        ]);
        assert_eq!(segs.len(), 3);
        assert_eq!(segs[0].clip, None);
        assert_eq!(
            segs[1].clip,
            Some(Rect {
                x: 5.0,
                y: 5.0,
                w: 30.0,
                h: 30.0,
            })
        );
        assert_eq!(segs[2].clip, None);
    }

    #[test]
    fn nested_layers_intersect_their_clips() {
        let segs = segments_for(&[
            layer(0.0, 0.0, 40.0, 40.0),
            layer(20.0, 10.0, 40.0, 40.0), // intersect → (20,10,20,30)
            quad(25.0, 15.0),
            Primitive::LayerEnd,
            Primitive::LayerEnd,
        ]);
        assert_eq!(segs.len(), 1);
        assert_eq!(
            segs[0].clip,
            Some(Rect {
                x: 20.0,
                y: 10.0,
                w: 20.0,
                h: 30.0,
            })
        );
    }

    #[test]
    fn image_between_quads_breaks_the_quad_run_and_preserves_order() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let tex = gpu.create_texture(&viso_gpu::TextureDesc {
            width: 2,
            height: 2,
            format: TextureFormat::Bgra8Unorm,
            render_target: false,
            label: "t",
        });
        let mut r = Renderer::new(&mut gpu, format);
        r.upload(&mut gpu, &[quad(0.0, 0.0), image(tex), quad(20.0, 20.0)]);
        // Quad, Image, Quad — three segments, order preserved, quad run split.
        assert_eq!(r.segments.len(), 3);
        assert_eq!(r.segments[0].kind, SegmentKind::Quad);
        assert!(matches!(r.segments[1].kind, SegmentKind::Image { .. }));
        assert_eq!(r.segments[2].kind, SegmentKind::Quad);
    }

    #[test]
    fn same_texture_reuses_one_bind_group() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let tex = gpu.create_texture(&viso_gpu::TextureDesc {
            width: 2,
            height: 2,
            format: TextureFormat::Bgra8Unorm,
            render_target: false,
            label: "t",
        });
        let mut r = Renderer::new(&mut gpu, format);
        r.upload(&mut gpu, &[image(tex), image(tex)]);
        // One cached bind group for the shared texture — and because the bind group
        // is part of the batch key, the two images are also one instanced draw
        // (bind-group batching), not two draws of the same resource.
        assert_eq!(r.texture_bindings.len(), 1);
        assert_eq!(r.segments.len(), 1);
        assert_eq!(r.segments[0].count, 2);
    }

    #[test]
    fn releasing_a_texture_drops_its_cached_bindings_only() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let desc = viso_gpu::TextureDesc {
            width: 2,
            height: 2,
            format: TextureFormat::Bgra8Unorm,
            render_target: false,
            label: "t",
        };
        let kept = gpu.create_texture(&desc);
        let retired = gpu.create_texture(&desc);
        let mut r = Renderer::new(&mut gpu, format);
        r.upload(&mut gpu, &[image(kept), image(retired)]);
        assert_eq!(r.texture_bindings.len(), 2);

        r.release_texture(&mut gpu, retired);
        assert_eq!(r.texture_bindings.len(), 1);
        assert_eq!(r.texture_bindings.iter().next().unwrap().texture, kept);
    }

    #[test]
    fn clip_to_scissor_clamps_to_viewport() {
        let s = clip_to_scissor(
            Rect {
                x: 50.0,
                y: 50.0,
                w: 100.0,
                h: 100.0,
            },
            [64.0, 64.0],
            1.0,
        );
        assert_eq!(s, (50, 50, 14, 14));

        let empty = clip_to_scissor(
            Rect {
                x: 200.0,
                y: 200.0,
                w: 10.0,
                h: 10.0,
            },
            [64.0, 64.0],
            1.0,
        );
        assert_eq!(empty.2, 0);
        assert_eq!(empty.3, 0);
        // In physical pixels at scale 2: the clip and the viewport both double.
        let doubled = clip_to_scissor(
            Rect {
                x: 10.25,
                y: 5.0,
                w: 20.0,
                h: 100.0,
            },
            [32.0, 32.0],
            2.0,
        );
        assert_eq!(doubled, (20, 10, 41, 54));
    }

    /// End-to-end headless glyph raster: a run painted onto a cleared surface
    /// must lay down ink where glyphs cover pixels and leave the background
    /// untouched far outside the text block. This exercises the full
    /// `SegmentKind::GlyphRun` path — A8 coverage sample → premultiplied blend —
    /// that the golden also covers, but with an explicit
    /// assertion on ink-vs-background so a regression names itself.
    /// Labels over a column of cards, with a translucent badge over the
    /// second label: the planner folds the cards and labels it can into one
    /// draw each, and what it draws matches the segments drawn in paint order
    /// pixel for pixel.
    #[test]
    fn planned_draws_composite_exactly_what_paint_order_does() {
        const W: u32 = 96;
        const H: u32 = 96;
        let tg = crate::test_glyphs([4.0, 2.0], 9.0);
        let card = |y: f32, g: f32| {
            Primitive::Quad(Quad {
                rect: Rect::new(0.0, y, 90.0, 22.0),
                color: Rgba::new(0.2, g, 0.6, 1.0),
                radius: 3.0,
                border: Border::NONE,
            })
        };
        let draw = |planned: bool| {
            let mut gpu = CpuRaster::new();
            let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
            let format = gpu.surface_format(surface);
            let mut r = Renderer::new(&mut gpu, format);
            let atlas = gpu.create_texture(&viso_gpu::TextureDesc {
                width: tg.atlas_size,
                height: tg.atlas_size,
                format: TextureFormat::R8Unorm,
                render_target: false,
                label: "glyph-atlas",
            });
            gpu.write_texture(atlas, 0, 0, tg.atlas_size, tg.atlas_size, &tg.atlas_pixels);
            let label = |y: f32| {
                let mut glyphs = tg.glyphs.clone();
                for g in &mut glyphs {
                    g.rect.y += y;
                }
                Primitive::GlyphRun(crate::GlyphRunDraw {
                    glyphs: glyphs.into(),
                    origin: crate::Point::ZERO,
                    atlas,
                    color: tg.color,
                    lane: crate::GlyphLane::CoverageA8,
                })
            };
            let mut prims = Vec::new();
            for i in 0..4 {
                let y = i as f32 * 24.0;
                prims.push(card(y, 0.1 * i as f32));
                prims.push(label(y));
                if i == 1 {
                    prims.push(Primitive::Quad(Quad {
                        rect: Rect::new(8.0, y + 4.0, 30.0, 10.0),
                        color: Rgba::new(0.9, 0.3, 0.1, 0.5),
                        radius: 0.0,
                        border: Border::NONE,
                    }));
                }
            }
            r.upload(&mut gpu, &prims);
            let counts = (r.segments.len(), r.draws.len());
            if !planned {
                r.draws = r.segments.clone();
            }
            r.submit(
                &mut gpu,
                surface,
                [0.0, 0.0, 0.0, 1.0],
                [W as f32, H as f32],
            );
            (gpu.read_pixels_bgra8(surface), counts)
        };
        let (planned, (segments, draws)) = draw(true);
        let (ordered, _) = draw(false);
        // The badge joins the next card's quad; the label it covers and the
        // one on that card keep their places, the rest fold.
        assert_eq!(segments, 8);
        assert_eq!(draws, 4);
        assert!(planned.iter().any(|&b| b > 200), "the labels drew ink");
        assert!(planned == ordered, "reordered draws changed pixels");
    }

    /// A label moved onto the next card, whose quad was drawn ahead of it,
    /// draws under the card as its paint order says, not over it.
    #[test]
    fn a_label_moved_past_where_it_was_planned_keeps_paint_order() {
        const W: u32 = 96;
        const H: u32 = 64;
        let tg = crate::test_glyphs([4.0, 2.0], 9.0);
        let frame = |gpu: &mut CpuRaster, atlas, shift: f32| {
            let label = |y: f32| {
                let mut glyphs = tg.glyphs.clone();
                for g in &mut glyphs {
                    g.rect.y += y;
                }
                Primitive::GlyphRun(crate::GlyphRunDraw {
                    glyphs: glyphs.into(),
                    origin: crate::Point::ZERO,
                    atlas,
                    color: tg.color,
                    lane: crate::GlyphLane::CoverageA8,
                })
            };
            let _ = gpu;
            let card = |y: f32| {
                Primitive::Quad(Quad {
                    rect: Rect::new(0.0, y, 90.0, 22.0),
                    color: Rgba::new(0.2, 0.3, 0.6, 1.0),
                    radius: 0.0,
                    border: Border::NONE,
                })
            };
            vec![card(0.0), label(shift), card(24.0), label(24.0)]
        };
        let setup = || {
            let mut gpu = CpuRaster::new();
            let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
            let format = gpu.surface_format(surface);
            let r = Renderer::new(&mut gpu, format);
            let atlas = gpu.create_texture(&viso_gpu::TextureDesc {
                width: tg.atlas_size,
                height: tg.atlas_size,
                format: TextureFormat::R8Unorm,
                render_target: false,
                label: "glyph-atlas",
            });
            gpu.write_texture(atlas, 0, 0, tg.atlas_size, tg.atlas_size, &tg.atlas_pixels);
            (gpu, surface, r, atlas)
        };
        let (mut gpu, surface, mut r, atlas) = setup();
        let before = frame(&mut gpu, atlas, 0.0);
        r.upload(&mut gpu, &before);
        assert_eq!(r.draws.len(), 2, "the second card joins the first");
        r.submit(
            &mut gpu,
            surface,
            [0.0, 0.0, 0.0, 1.0],
            [W as f32, H as f32],
        );
        let after = frame(&mut gpu, atlas, 16.0);
        assert!(r.patch(&mut gpu, &after, &[1]));
        r.submit(
            &mut gpu,
            surface,
            [0.0, 0.0, 0.0, 1.0],
            [W as f32, H as f32],
        );
        let patched = gpu.read_pixels_bgra8(surface);

        let (mut fresh_gpu, fresh_surface, mut fresh, atlas) = setup();
        let after = frame(&mut fresh_gpu, atlas, 16.0);
        fresh.upload(&mut fresh_gpu, &after);
        fresh.submit(
            &mut fresh_gpu,
            fresh_surface,
            [0.0, 0.0, 0.0, 1.0],
            [W as f32, H as f32],
        );
        assert!(patched == fresh_gpu.read_pixels_bgra8(fresh_surface));
    }

    /// Each draw that does not continue the one before it is counted once,
    /// by why: a rounded rect over a quad is two analytic families, a label
    /// over it another family, and a quad clipped apart a clip.
    #[test]
    fn a_frame_counts_why_its_draws_break() {
        let tg = crate::test_glyphs([4.0, 2.0], 9.0);
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 32, 32);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        let atlas = gpu.create_texture(&viso_gpu::TextureDesc {
            width: tg.atlas_size,
            height: tg.atlas_size,
            format: TextureFormat::R8Unorm,
            render_target: false,
            label: "glyph-atlas",
        });
        let card = Rect::new(2.0, 2.0, 20.0, 20.0);
        let quad = Primitive::Quad(Quad {
            rect: card,
            color: Rgba::new(0.2, 0.3, 0.6, 1.0),
            radius: 0.0,
            border: Border::NONE,
        });
        r.upload(
            &mut gpu,
            &[
                quad.clone(),
                Primitive::AnalyticRRect(crate::AnalyticRRect {
                    rect: card,
                    color: Rgba::new(0.6, 0.3, 0.2, 1.0),
                    radius: crate::Corners::uniform(3.0),
                    border: Border::NONE,
                }),
                Primitive::GlyphRun(crate::GlyphRunDraw {
                    glyphs: [crate::GlyphInstanceData {
                        rect: Rect::new(4.0, 4.0, 4.0, 5.0),
                        uv: tg.glyphs[0].uv,
                        turn: 0.0,
                        grow: 0.0,
                    }]
                    .into_iter()
                    .collect(),
                    origin: crate::Point::ZERO,
                    atlas,
                    color: tg.color,
                    lane: crate::GlyphLane::CoverageA8,
                }),
                quad.clone(),
                Primitive::Layer(LayerClip {
                    clip: Rect::new(0.0, 0.0, 8.0, 8.0),
                    opacity: 1.0,
                    blur_sigma: 0.0,
                    backdrop_sigma: 0.0,
                }),
                quad,
                Primitive::LayerEnd,
            ],
        );
        let stats = r.frame_stats();
        assert_eq!(
            stats.batch_breaks,
            BatchBreaks {
                analytic: 1,
                family: 2,
                clip: 1,
                ..BatchBreaks::default()
            }
        );
        assert_eq!(stats.batch_breaks.total() as usize + 1, stats.draw_calls);
    }

    /// A long column of labelled cards, a label growing by a glyph mid-page:
    /// the splice folds again only the chunk it touched, the draws stay few,
    /// and they composite what a fresh frame composites.
    #[test]
    fn a_spliced_label_replans_its_chunk_and_draws_what_a_fresh_frame_draws() {
        const W: u32 = 64;
        const ROWS: usize = 300;
        const H: u32 = (ROWS * 8) as u32;
        let tg = crate::test_glyphs([4.0, 2.0], 9.0);
        let uv = tg.glyphs[0].uv;
        let frame = |atlas, grown: usize| {
            let mut prims = Vec::new();
            for i in 0..ROWS {
                let y = i as f32 * 8.0;
                prims.push(Primitive::Quad(Quad {
                    rect: Rect::new(0.0, y, 60.0, 7.0),
                    color: Rgba::new(0.2, 0.3, 0.6, 1.0),
                    radius: 0.0,
                    border: Border::NONE,
                }));
                let n = if i == grown { 4 } else { 3 };
                prims.push(Primitive::GlyphRun(crate::GlyphRunDraw {
                    glyphs: (0..n)
                        .map(|g| crate::GlyphInstanceData {
                            rect: Rect::new(2.0 + g as f32 * 5.0, y + 1.0, 4.0, 5.0),
                            uv,
                            turn: 0.0,
                            grow: 0.0,
                        })
                        .collect(),
                    origin: crate::Point::ZERO,
                    atlas,
                    color: tg.color,
                    lane: crate::GlyphLane::CoverageA8,
                }));
            }
            prims
        };
        let setup = || {
            let mut gpu = CpuRaster::new();
            let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
            let format = gpu.surface_format(surface);
            let r = Renderer::new(&mut gpu, format);
            let atlas = gpu.create_texture(&viso_gpu::TextureDesc {
                width: tg.atlas_size,
                height: tg.atlas_size,
                format: TextureFormat::R8Unorm,
                render_target: false,
                label: "glyph-atlas",
            });
            gpu.write_texture(atlas, 0, 0, tg.atlas_size, tg.atlas_size, &tg.atlas_pixels);
            (gpu, surface, r, atlas)
        };
        let clear = [0.0, 0.0, 0.0, 1.0];
        let size = [W as f32, H as f32];

        let (mut gpu, surface, mut r, atlas) = setup();
        r.upload(&mut gpu, &frame(atlas, usize::MAX));
        assert_eq!(r.segments.len(), 2 * ROWS);
        let whole = r.draws.len();
        assert_eq!(
            whole,
            2 * (2 * ROWS).div_ceil(PLAN_CHUNK),
            "two draws for each chunk of segments"
        );
        r.submit(&mut gpu, surface, clear, size);
        let grown = 270;
        let at = (2 * grown + 1) as u32;
        let spliced = r.splice(
            &mut gpu,
            &frame(atlas, grown),
            &[Splice {
                at,
                removed: 1,
                inserted: 1,
            }],
        );
        assert!(spliced);
        assert!(r.draws.len() <= whole + 6, "{} draws", r.draws.len());
        let draws: u32 = r.draws.iter().map(|d| d.count).sum();
        let segments: u32 = r.segments.iter().map(|d| d.count).sum();
        assert_eq!(draws, segments, "every instance drawn once");
        r.submit(&mut gpu, surface, clear, size);
        let planned = gpu.read_pixels_bgra8(surface);

        let (mut fresh_gpu, fresh_surface, mut fresh, atlas) = setup();
        fresh.upload(&mut fresh_gpu, &frame(atlas, grown));
        fresh.submit(&mut fresh_gpu, fresh_surface, clear, size);
        assert!(planned == fresh_gpu.read_pixels_bgra8(fresh_surface));
    }

    /// Every fifth label of a long column changing in one splice: the chunks
    /// are planned again once, after all the runs, to what a fresh frame
    /// draws.
    #[test]
    fn a_splice_of_many_labels_plans_once_to_what_a_fresh_frame_draws() {
        const W: u32 = 64;
        const ROWS: usize = 100;
        const H: u32 = (ROWS * 8) as u32;
        let tg = crate::test_glyphs([4.0, 2.0], 9.0);
        let uv = tg.glyphs[0].uv;
        let frame = |atlas, n: usize| {
            let mut prims = Vec::new();
            for i in 0..ROWS {
                let y = i as f32 * 8.0;
                prims.push(Primitive::Quad(Quad {
                    rect: Rect::new(0.0, y, 60.0, 7.0),
                    color: Rgba::new(0.2, 0.3, 0.6, 1.0),
                    radius: 0.0,
                    border: Border::NONE,
                }));
                let n = if i % 5 == 0 { n } else { 1 };
                prims.push(Primitive::GlyphRun(crate::GlyphRunDraw {
                    origin: crate::Point::ZERO,
                    glyphs: (0..n + i % 3)
                        .map(|g| crate::GlyphInstanceData {
                            rect: Rect::new(2.0 + g as f32 * 5.0, y + 1.0, 4.0, 5.0),
                            uv,
                            turn: 0.0,
                            grow: 0.0,
                        })
                        .collect(),
                    atlas,
                    color: tg.color,
                    lane: crate::GlyphLane::CoverageA8,
                }));
            }
            prims
        };
        let setup = || {
            let mut gpu = CpuRaster::new();
            let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
            let format = gpu.surface_format(surface);
            let r = Renderer::new(&mut gpu, format);
            let atlas = gpu.create_texture(&viso_gpu::TextureDesc {
                width: tg.atlas_size,
                height: tg.atlas_size,
                format: TextureFormat::R8Unorm,
                render_target: false,
                label: "glyph-atlas",
            });
            gpu.write_texture(atlas, 0, 0, tg.atlas_size, tg.atlas_size, &tg.atlas_pixels);
            (gpu, surface, r, atlas)
        };
        let clear = [0.0, 0.0, 0.0, 1.0];
        let size = [W as f32, H as f32];

        let (mut gpu, surface, mut r, atlas) = setup();
        r.upload(&mut gpu, &frame(atlas, 1));
        r.submit(&mut gpu, surface, clear, size);
        let splices: Vec<Splice> = (0..ROWS)
            .step_by(5)
            .map(|i| Splice {
                at: (2 * i + 1) as u32,
                removed: 1,
                inserted: 1,
            })
            .collect();
        assert!(r.splice(&mut gpu, &frame(atlas, 2), &splices));
        assert!(r.holes > 0, "lowered in place");
        assert!(r.plan_chunks.iter().all(|c| !c.stale));
        let draws: u32 = r.draws.iter().map(|d| d.count).sum();
        let segments: u32 = r.segments.iter().map(|d| d.count).sum();
        assert_eq!(draws, segments, "every instance drawn once");
        let planned: u32 = r.plan_chunks.iter().map(|c| c.draws).sum();
        assert_eq!(planned as usize, r.draws.len());
        r.submit(&mut gpu, surface, clear, size);
        let spliced = gpu.read_pixels_bgra8(surface);

        let (mut fresh_gpu, fresh_surface, mut fresh, atlas) = setup();
        fresh.upload(&mut fresh_gpu, &frame(atlas, 2));
        fresh.submit(&mut fresh_gpu, fresh_surface, clear, size);
        assert!(spliced == fresh_gpu.read_pixels_bgra8(fresh_surface));
    }

    #[test]
    fn glyph_run_paints_ink_over_background() {
        const W: u32 = 96;
        const H: u32 = 48;
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);

        // Prepare a small run and upload its A8 coverage pool.
        let tg = crate::test_glyphs([8.0, 6.0], 24.0);
        let atlas = gpu.create_texture(&viso_gpu::TextureDesc {
            width: tg.atlas_size,
            height: tg.atlas_size,
            format: TextureFormat::R8Unorm,
            render_target: false,
            label: "glyph-atlas",
        });
        gpu.write_texture(atlas, 0, 0, tg.atlas_size, tg.atlas_size, &tg.atlas_pixels);
        assert!(!tg.glyphs.is_empty(), "test run produced glyphs");

        let run = crate::GlyphRunDraw {
            glyphs: tg.glyphs.clone().into(),
            origin: crate::Point::ZERO,
            atlas,
            color: tg.color,
            lane: crate::GlyphLane::CoverageA8,
        };
        r.upload(&mut gpu, &[Primitive::GlyphRun(run)]);
        // Opaque black clear so any glyph ink (near-white) is unmistakable.
        r.submit(
            &mut gpu,
            surface,
            [0.0, 0.0, 0.0, 1.0],
            [W as f32, H as f32],
        );
        let px = gpu.read_pixels_bgra8(surface);

        let luma_at = |x: u32, y: u32| -> u32 {
            let i = ((y * W + x) * 4) as usize;
            px[i] as u32 + px[i + 1] as u32 + px[i + 2] as u32
        };

        // Bottom-right corner is far below/right of the two-line block: pure
        // background (black clear).
        assert_eq!(luma_at(W - 1, H - 1), 0, "corner must stay background");

        // Somewhere inside the first glyph's rect there must be lit ink. Scan
        // the first glyph's screen rect for the brightest pixel and require it
        // to be clearly above background.
        let g = &tg.glyphs[0];
        let (rx, ry) = (g.rect.x as u32, g.rect.y as u32);
        let (rw, rh) = (g.rect.w as u32, g.rect.h as u32);
        let mut brightest = 0;
        for y in ry..(ry + rh).min(H) {
            for x in rx..(rx + rw).min(W) {
                brightest = brightest.max(luma_at(x, y));
            }
        }
        assert!(
            brightest > 300,
            "first glyph rect must contain lit ink, got max luma {brightest}"
        );
    }

    #[test]
    fn opaque_layer_stays_in_pass_with_no_offscreen() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.upload(
            &mut gpu,
            &[
                layer(5.0, 5.0, 30.0, 30.0), // opacity 1.0 → scissor clip
                quad(10.0, 10.0),
                Primitive::LayerEnd,
            ],
        );
        // No offscreen pass; the single clipped quad segment routes to the main
        // pass with a scissor, exactly as the Step 10a in-pass path.
        assert!(r.offscreen_passes.is_empty());
        assert_eq!(r.segments.len(), 1);
        assert_eq!(r.segments[0].target, PassTarget::Main);
        assert_eq!(
            r.segments[0].clip,
            Some(Rect {
                x: 5.0,
                y: 5.0,
                w: 30.0,
                h: 30.0,
            })
        );
    }

    #[test]
    fn translucent_layer_opens_offscreen_and_composites() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.upload(
            &mut gpu,
            &[
                layer_opacity(8.0, 8.0, 20.0, 20.0, 0.5),
                quad(10.0, 10.0),
                // Contained inside the first quad: the children overlap, so the
                // group opacity cannot fold and the layer really isolates.
                quad_sized(12.0, 12.0, 4.0, 4.0),
                Primitive::LayerEnd,
            ],
        );

        // Exactly one offscreen pass, sized to the tight content ROI — the 10×10
        // quad, not the 20×20 layer clip: the target never exceeds the
        // visible content. The *physical* target is the ROI's size class, since
        // it comes from the frame-local alias pool.
        assert_eq!(r.offscreen_passes.len(), 1);
        let pass = &r.offscreen_passes[0];
        assert_eq!(pass.used, [10, 10]);
        assert_eq!(pass.viewport, [16.0, 16.0]);
        assert_eq!(pass.opacity, 0.5);

        // The child quad routes to that offscreen pass, with its position shifted
        // into texture-local space (ROI top-left, = the quad's own corner,
        // subtracted → the origin).
        let child = r
            .segments
            .iter()
            .find(|s| s.target == PassTarget::Offscreen(0))
            .expect("child quad segment routes to the offscreen pass");
        assert_eq!(child.kind, SegmentKind::Quad);
        assert_eq!(r.quad_scratch[child.start as usize].rect_pos, [0.0, 0.0]);

        // The main pass carries exactly one composite: an Image segment sampling
        // the offscreen texture, tinted white with alpha == opacity, positioned at
        // the ROI's world rect.
        let composites: Vec<&Segment> = r
            .segments
            .iter()
            .filter(|s| s.target == PassTarget::Main)
            .collect();
        assert_eq!(composites.len(), 1);
        assert!(matches!(composites[0].kind, SegmentKind::Image { .. }));
        let inst = &r.image_scratch[composites[0].start as usize];
        assert_eq!(inst.rect_pos, [10.0, 10.0]);
        assert_eq!(inst.rect_size, [10.0, 10.0]);
        assert_eq!(inst.color, [1.0, 1.0, 1.0, 0.5]);
    }

    /// A plain clip nested in a translucent layer draws into that layer's pass
    /// and owns no target: closing it neither re-declares the pass nor
    /// composites the layer into itself, and what it drew still sizes the
    /// layer's target.
    #[test]
    fn an_in_pass_clip_inside_an_offscreen_layer_owns_no_pass() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([64.0, 64.0], 1.0);
        r.upload(
            &mut gpu,
            &[
                layer_opacity(0.0, 0.0, 64.0, 64.0, 0.5),
                quad(10.0, 10.0),
                quad_sized(12.0, 12.0, 4.0, 4.0),
                layer(20.0, 20.0, 20.0, 20.0),
                quad_sized(20.0, 20.0, 30.0, 30.0),
                Primitive::LayerEnd,
                Primitive::LayerEnd,
            ],
        );

        // One pass, sized to the outer quad and the clipped inner one.
        assert_eq!(r.offscreen_passes.len(), 1);
        assert_eq!(r.offscreen_passes[0].used, [30, 30]);
        assert_eq!(
            r.graph.passes().len(),
            2,
            "the layer's pass and the surface"
        );
        // Its one composite lands on the surface, none inside its own pass.
        let composites = r
            .segments
            .iter()
            .filter(|s| matches!(s.kind, SegmentKind::Image { .. }))
            .collect::<Vec<_>>();
        assert_eq!(composites.len(), 1);
        assert_eq!(composites[0].target, PassTarget::Main);
    }

    /// A small panel inside a large-but-onscreen clip sizes its offscreen target
    /// to the panel's content, not the clip and not the surface: the
    /// forbidden "small panel → full-screen target" shape never occurs. A second
    /// child placed outside a tight clip is culled at lowering.
    #[test]
    fn tight_roi_sizes_target_to_content_not_clip() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([64.0, 64.0], 1.0);
        // A translucent layer with a 4000×4000 clip, but only a 10×10 quad at
        // (10, 10). ROI = content(10,10,10,10) ∩ clip ∩ surface(64×64) = the quad.
        r.upload(
            &mut gpu,
            &[
                layer_opacity(0.0, 0.0, 4000.0, 4000.0, 0.5),
                quad(10.0, 10.0),
                quad_sized(12.0, 12.0, 4.0, 4.0),
                Primitive::LayerEnd,
            ],
        );

        // Sized to the panel, never the 4000×4000 clip nor the 64×64 surface. The
        // written region is exactly the ROI; the pooled texture behind it is the
        // ROI's size class, which is still far below the surface.
        assert_eq!(r.offscreen_passes.len(), 1);
        assert_eq!(r.offscreen_passes[0].used, [10, 10]);
        assert_eq!(r.offscreen_passes[0].viewport, [16.0, 16.0]);
        // The transient-target budget reflects the tight size.
        let bytes = r.frame_stats().transient_target_bytes;
        assert_eq!(bytes, 16 * 16 * 4);
        assert!(
            bytes < 64 * 64 * 4 / 4,
            "the pooled target stays a fraction of a full-surface one: {bytes}"
        );

        // Origin repatched to the ROI top-left (the quad's own corner), so the
        // child lands at the texture origin.
        let child = r
            .segments
            .iter()
            .find(|s| s.target == PassTarget::Offscreen(0))
            .expect("child routes to the offscreen pass");
        assert_eq!(r.quad_scratch[child.start as usize].rect_pos, [0.0, 0.0]);

        // Composite lands at the ROI's world rect.
        let composite = r
            .segments
            .iter()
            .find(|s| s.target == PassTarget::Main)
            .expect("composite in main pass");
        let inst = &r.image_scratch[composite.start as usize];
        assert_eq!(inst.rect_pos, [10.0, 10.0]);
        assert_eq!(inst.rect_size, [10.0, 10.0]);

        // Culling: a tight clip around one quad, with a second quad fully outside
        // it. The offscreen child that misses the ROI is dropped at lowering and
        // counted, so the pass sizes to the surviving quad alone.
        let mut r2 = Renderer::new(&mut gpu, format);
        r2.set_surface_size([64.0, 64.0], 1.0);
        r2.upload(
            &mut gpu,
            &[
                layer_opacity(10.0, 10.0, 10.0, 10.0, 0.5), // clip == first quad
                quad(10.0, 10.0),                           // inside the clip
                quad_sized(12.0, 12.0, 4.0, 4.0),           // overlaps it
                quad(40.0, 40.0),                           // outside → culled
                Primitive::LayerEnd,
            ],
        );
        assert_eq!(r2.frame_stats().culled_primitives, 1);
        assert_eq!(r2.offscreen_passes[0].used, [10, 10]);
        let offscreen_children = r2
            .segments
            .iter()
            .filter(|s| s.target == PassTarget::Offscreen(0))
            .count();
        assert_eq!(offscreen_children, 1, "the outside quad is not drawn");
    }

    /// End-to-end headless composite: an opaque quad inside a `opacity == 0.5`
    /// layer, over an opaque background, must land at half strength — the pixel
    /// equals `background * 0.5 + quad * 0.5` (premultiplied over-blend with the
    /// composite alpha).
    #[test]
    fn translucent_layer_blends_at_half_strength() {
        const W: u32 = 32;
        const H: u32 = 32;
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);

        // A green quad (fully opaque) filling the layer rect, composited at 0.5.
        let green = Primitive::Quad(Quad {
            rect: Rect {
                x: 8.0,
                y: 8.0,
                w: 12.0,
                h: 12.0,
            },
            color: Rgba {
                r: 0.0,
                g: 1.0,
                b: 0.0,
                a: 1.0,
            },
            radius: 0.0,
            border: Border::NONE,
        });
        r.upload(
            &mut gpu,
            &[
                layer_opacity(8.0, 8.0, 12.0, 12.0, 0.5),
                green,
                Primitive::LayerEnd,
            ],
        );
        // Opaque white background so the blend is unambiguous.
        r.submit(
            &mut gpu,
            surface,
            [1.0, 1.0, 1.0, 1.0],
            [W as f32, H as f32],
        );
        let px = gpu.read_pixels_bgra8(surface);

        // Center of the layer rect (14, 14): green over white at 0.5 → half
        // the light in red and blue, which the sRGB surface stores as 188.
        let i = ((14 * W + 14) * 4) as usize;
        let (b, g, red, a) = (px[i], px[i + 1], px[i + 2], px[i + 3]);
        assert!((183..=193).contains(&b), "blue channel {b}");
        assert!(g >= 250, "green channel {g}");
        assert!((183..=193).contains(&red), "red channel {red}");
        assert_eq!(a, 255, "background alpha stays opaque");

        // A corner well outside the layer is untouched (pure white background).
        let c = ((W + 1) * 4) as usize;
        assert_eq!(
            (px[c], px[c + 1], px[c + 2]),
            (255, 255, 255),
            "corner must stay background"
        );
    }

    /// A layer with `blur_sigma > 0` at `opacity == 1.0` still takes the offscreen
    /// path: the blur ladder needs the layer's content in a texture it can sample,
    /// so a blurred opaque layer opens exactly one offscreen pass where an unblurred
    /// opaque layer would have stayed inline.
    #[test]
    fn blurred_layer_forces_offscreen_at_full_opacity() {
        let opaque = Primitive::Layer(LayerClip {
            clip: Rect {
                x: 8.0,
                y: 8.0,
                w: 16.0,
                h: 16.0,
            },
            opacity: 1.0,
            blur_sigma: 0.0,
            backdrop_sigma: 0.0,
        });
        let blurred = Primitive::Layer(LayerClip {
            clip: Rect {
                x: 8.0,
                y: 8.0,
                w: 16.0,
                h: 16.0,
            },
            opacity: 1.0,
            blur_sigma: 3.0,
            backdrop_sigma: 0.0,
        });

        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);

        // Opaque, unblurred: no offscreen pass (the inline fast path).
        r.upload(&mut gpu, &[opaque, quad(10.0, 10.0), Primitive::LayerEnd]);
        assert_eq!(
            r.frame_stats().offscreen_passes,
            0,
            "an opaque unblurred layer stays inline"
        );
        assert_eq!(r.frame_stats().blur_passes, 0);

        // Opaque, blurred: one offscreen pass plus the separable ladder.
        r.upload(&mut gpu, &[blurred, quad(10.0, 10.0), Primitive::LayerEnd]);
        assert_eq!(
            r.frame_stats().offscreen_passes,
            1,
            "a blurred layer forces an offscreen pass even at full opacity"
        );
        assert!(
            r.frame_stats().blur_passes >= 2,
            "the ladder inserts at least a horizontal and a vertical pass"
        );
    }

    /// A small-radius blur (`ceil(3 * sigma) <= MAX_TAPS`) plans exactly two
    /// separable full-resolution passes: one horizontal, one vertical, each at the
    /// source extent, walking a single axis in normalized source texels.
    #[test]
    fn blur_plan_small_sigma_is_two_separable_passes() {
        let plan = blur_plan(4.0, 40, 24);
        assert_eq!(plan.steps.len(), 2, "small blur is two passes");

        let h = &plan.steps[0];
        let v = &plan.steps[1];
        // Both keep the full source extent.
        assert_eq!((h.width, h.height), (40, 24));
        assert_eq!((v.width, v.height), (40, 24));
        // ceil(3 * 4) = 12 taps each side, well under the 32 budget.
        assert_eq!(h.radius, 12.0);
        assert_eq!(v.radius, 12.0);
        // First pass walks x, second walks y, as unit axes — the renderer divides
        // by the *pooled* source extent when it builds the instance.
        assert_eq!(h.axis, [1.0, 0.0]);
        assert_eq!(v.axis, [0.0, 1.0]);
        assert_eq!(h.sigma, 4.0);
        assert_eq!(v.sigma, 4.0);
    }

    /// A large-radius blur downsamples first: a full-resolution `ceil(3 * sigma)`
    /// past the tap budget plans a four-step ladder — two resample passes that
    /// shrink the source by an integer factor, then a horizontal and vertical blur
    /// at the reduced extent whose radius fits the budget.
    #[test]
    fn blur_plan_large_sigma_downsamples() {
        // sigma 20 → full radius ceil(60) = 60 > 32, so it must downsample.
        let src_w = 200u32;
        let src_h = 120u32;
        let plan = blur_plan(20.0, src_w, src_h);
        assert_eq!(plan.steps.len(), 4, "large blur is a downsample pyramid");

        let down_h = &plan.steps[0];
        let down_v = &plan.steps[1];
        let blur_h = &plan.steps[2];
        let blur_v = &plan.steps[3];

        // The reduced extent is strictly smaller on both axes.
        assert!(blur_v.width < src_w && blur_v.height < src_h);
        // The two resample passes carry no Gaussian weight (plain bilinear taps).
        assert_eq!(down_h.sigma, 0.0);
        assert_eq!(down_v.sigma, 0.0);
        assert_eq!(down_h.radius, 0.0);
        assert_eq!(down_v.radius, 0.0);
        // The width collapses first (down_h), then the height (down_v), landing at
        // the reduced extent the two blur passes then share.
        assert_eq!(down_h.width, blur_h.width);
        assert_eq!(down_h.height, src_h);
        assert_eq!((down_v.width, down_v.height), (blur_h.width, blur_h.height));
        // The reduced-resolution blur radius is within budget.
        assert!(blur_h.radius as u32 <= BLUR_MAX_TAPS);
        assert!(blur_v.radius as u32 <= BLUR_MAX_TAPS);
        // The blur passes walk one axis each; the resamples walk none.
        assert_eq!(blur_h.axis, [1.0, 0.0]);
        assert_eq!(blur_v.axis, [0.0, 1.0]);
        assert_eq!(down_h.axis, [0.0, 0.0]);
        assert_eq!(down_v.axis, [0.0, 0.0]);
    }

    /// A sub-pixel blur (`sigma <= BLUR_MIN_SIGMA`) is a visual no-op: the plan is
    /// empty, so no ladder is inserted and the layer composites its base texture.
    /// A zero-extent source is likewise skipped.
    #[test]
    fn subpixel_blur_skips() {
        assert!(blur_plan(0.0, 40, 40).is_empty(), "zero sigma");
        assert!(blur_plan(1.0, 40, 40).is_empty(), "sigma at the floor");
        assert!(blur_plan(0.5, 40, 40).is_empty(), "sub-pixel sigma");
        assert!(!blur_plan(2.0, 40, 40).is_empty(), "above the floor blurs");
        assert!(blur_plan(4.0, 0, 40).is_empty(), "zero-width source");
        assert!(blur_plan(4.0, 40, 0).is_empty(), "zero-height source");
    }

    /// End-to-end headless blur: a hard black/white vertical edge inside a blurred
    /// layer composites as a monotonic ramp rather than a step. Sampling a row
    /// across the former edge, luminance must never decrease left-to-right and must
    /// climb through intermediate values the hard edge never produced.
    #[test]
    fn headless_blur_softens_a_hard_edge() {
        const W: u32 = 48;
        const H: u32 = 16;
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);

        // Left half black, right half white, filling the layer rect. The layer
        // spans the full surface and blurs its content horizontally/vertically.
        let black = Primitive::Quad(Quad {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                w: (W / 2) as f32,
                h: H as f32,
            },
            color: Rgba {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 1.0,
            },
            radius: 0.0,
            border: Border::NONE,
        });
        let white = Primitive::Quad(Quad {
            rect: Rect {
                x: (W / 2) as f32,
                y: 0.0,
                w: (W / 2) as f32,
                h: H as f32,
            },
            color: Rgba {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 1.0,
            },
            radius: 0.0,
            border: Border::NONE,
        });
        let blurred = Primitive::Layer(LayerClip {
            clip: Rect {
                x: 0.0,
                y: 0.0,
                w: W as f32,
                h: H as f32,
            },
            opacity: 1.0,
            blur_sigma: 4.0,
            backdrop_sigma: 0.0,
        });

        r.upload(&mut gpu, &[blurred, black, white, Primitive::LayerEnd]);
        r.submit(
            &mut gpu,
            surface,
            [0.0, 0.0, 0.0, 1.0],
            [W as f32, H as f32],
        );
        let px = gpu.read_pixels_bgra8(surface);

        // Read the middle row's blue channel (grayscale, so any channel works)
        // across the transition band around the former edge. Away from the layer's
        // own boundaries (where uv clamping thins the tap window), the ramp must be
        // non-decreasing and pass through mid-gray that a hard step would skip.
        let row = H / 2;
        let edge = W / 2;
        let band = 8u32; // ceil(3 * sigma) taps, kept inside the surface margins.
        let lo = edge - band;
        let hi = edge + band;
        let mut prev = 0i32;
        let mut saw_midtone = false;
        for x in lo..=hi {
            let i = ((row * W + x) * 4) as usize;
            let v = px[i] as i32;
            assert!(
                v + 2 >= prev,
                "luminance must not fall across a blurred edge: x={x} {v} < {prev}"
            );
            if (64..=192).contains(&v) {
                saw_midtone = true;
            }
            prev = v;
        }
        assert!(
            saw_midtone,
            "a blurred edge produces mid-tones a hard step never would"
        );

        // The blurred result is bounded by the source: black on the far left,
        // white on the far right, so the edge genuinely softened between them.
        let left = px[((row * W + lo) * 4) as usize] as i32;
        let right = px[((row * W + hi) * 4) as usize] as i32;
        assert!(left < 64, "left of the edge stays near black: {left}");
        assert!(right > 192, "right of the edge stays near white: {right}");
    }

    /// The blur scratch textures are pooled: a steady scene that blurs the same
    /// layer every frame claims its ladder targets from the pool on later frames
    /// rather than creating fresh ones, so the transient target byte count is
    /// stable and no new GPU textures are minted at steady state.
    #[test]
    fn steady_state_blur_reuses_pooled_targets() {
        let scene = |sigma: f32| {
            [
                Primitive::Layer(LayerClip {
                    clip: Rect {
                        x: 4.0,
                        y: 4.0,
                        w: 24.0,
                        h: 24.0,
                    },
                    opacity: 1.0,
                    blur_sigma: sigma,
                    backdrop_sigma: 0.0,
                }),
                quad(8.0, 8.0),
                Primitive::LayerEnd,
            ]
        };

        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);

        r.upload(&mut gpu, &scene(4.0));
        let first = r.frame_stats();
        assert!(first.blur_passes >= 2);
        assert!(
            first.transient_target_allocations > 0,
            "the first frame has to mint its ladder's textures"
        );

        r.upload(&mut gpu, &scene(4.0));
        let second = r.frame_stats();
        assert_eq!(
            second.blur_passes, first.blur_passes,
            "an identical blurred scene plans the same ladder"
        );
        assert_eq!(
            second.blur_target_bytes, first.blur_target_bytes,
            "the blur scratch footprint is stable at steady state"
        );
        assert_eq!(
            second.transient_target_allocations, 0,
            "the second identical frame mints no new pooled textures"
        );
        assert_eq!(
            second.transient_targets, first.transient_targets,
            "and the pool neither grows nor shrinks"
        );
    }

    /// The compiled plan is what the backend sees: one pass per offscreen layer,
    /// one per blur rung, one surface pass — and nothing merged or culled, since
    /// every pass in a real frame writes a distinct attachment that something
    /// downstream samples.
    #[test]
    fn the_pass_plan_counts_every_attachment_the_frame_writes() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([64.0, 64.0], 1.0);

        r.upload(&mut gpu, &[quad(4.0, 4.0)]);
        let flat = r.frame_stats();
        assert_eq!(
            flat.render_passes, 1,
            "a frame with no layers is the surface pass alone"
        );

        r.upload(
            &mut gpu,
            &[
                Primitive::Layer(LayerClip {
                    clip: Rect {
                        x: 4.0,
                        y: 4.0,
                        w: 24.0,
                        h: 24.0,
                    },
                    opacity: 1.0,
                    blur_sigma: 4.0,
                    backdrop_sigma: 0.0,
                }),
                quad(8.0, 8.0),
                Primitive::LayerEnd,
            ],
        );
        let blurred = r.frame_stats();
        assert_eq!(
            blurred.render_passes,
            blurred.offscreen_passes
                + blurred.blur_passes as usize
                + blurred.color_transform_passes as usize
                + 1,
            "every layer, every rung, every unfused color op, and the surface each get a pass"
        );
        assert_eq!(blurred.render_pass_merges, 0);
        assert_eq!(blurred.culled_render_passes, 0);

        // The same identity holds when a color chain is what forces the
        // offscreen, including the split case that does earn extra passes.
        r.upload(
            &mut gpu,
            &[
                layer_color(
                    Rect {
                        x: 4.0,
                        y: 4.0,
                        w: 24.0,
                        h: 24.0,
                    },
                    1.0,
                ),
                Primitive::ColorEffect(Box::new(ColorEffect::Brightness(1.4))),
                Primitive::ColorEffect(Box::new(ColorEffect::Gamma(2.2))),
                Primitive::ColorEffect(Box::new(ColorEffect::Saturation(0.3))),
                quad(8.0, 8.0),
                Primitive::LayerEnd,
            ],
        );
        let split = r.frame_stats();
        assert_eq!(split.color_transform_passes, 1);
        assert_eq!(
            split.render_passes,
            split.offscreen_passes
                + split.blur_passes as usize
                + split.color_transform_passes as usize
                + 1,
        );
    }

    /// The headline property of color-op fusion: three mergeable effects are one
    /// fused op, that op rides the composite the layer already draws, and the
    /// frame therefore costs **one** offscreen pass and **zero** extra
    /// render-target passes — not three.
    #[test]
    fn a_mergeable_color_chain_costs_no_extra_passes() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([64.0, 64.0], 1.0);

        let clip = Rect {
            x: 4.0,
            y: 4.0,
            w: 24.0,
            h: 24.0,
        };
        r.upload(
            &mut gpu,
            &[
                layer_color(clip, 1.0),
                Primitive::ColorEffect(Box::new(ColorEffect::Brightness(1.2))),
                Primitive::ColorEffect(Box::new(ColorEffect::Contrast(0.8))),
                Primitive::ColorEffect(Box::new(ColorEffect::Saturation(0.5))),
                quad(8.0, 8.0),
                Primitive::LayerEnd,
            ],
        );
        let s = r.frame_stats();
        assert_eq!(s.color_effect_ops, 1, "three mergeable effects fuse to one");
        assert_eq!(
            s.color_transform_passes, 0,
            "the one op rides the composite: no extra render-target pass"
        );
        assert_eq!(s.offscreen_passes, 1, "the chain forces exactly one layer");
        assert_eq!(s.blur_passes, 0);
        assert_eq!(
            s.render_passes, 2,
            "the layer and the surface, nothing else"
        );

        // The composite draws through the color-transform pipeline rather than
        // the plain image one — same quad, one extra matrix in the fragment.
        let batches = r.inspect_batches();
        assert_eq!(
            batches
                .batches
                .iter()
                .filter(|b| b.pipeline == crate::inspect::BatchPipeline::ColorTransform)
                .count(),
            1,
            "the composite is the single color-transform draw"
        );
        assert!(
            !batches
                .batches
                .iter()
                .any(|b| b.pipeline == crate::inspect::BatchPipeline::Image),
            "a recolored composite never also emits a plain image draw"
        );
    }

    /// Length is not what splits a chain — expressibility is. All nine affine
    /// effects at once still fuse to one op and zero extra passes.
    #[test]
    fn a_long_mergeable_chain_still_costs_no_extra_passes() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([64.0, 64.0], 1.0);

        let clip = Rect {
            x: 4.0,
            y: 4.0,
            w: 24.0,
            h: 24.0,
        };
        r.upload(
            &mut gpu,
            &[
                layer_color(clip, 1.0),
                Primitive::ColorEffect(Box::new(ColorEffect::Brightness(1.1))),
                Primitive::ColorEffect(Box::new(ColorEffect::Contrast(1.2))),
                Primitive::ColorEffect(Box::new(ColorEffect::Saturation(0.9))),
                Primitive::ColorEffect(Box::new(ColorEffect::HueRotate(0.4))),
                Primitive::ColorEffect(Box::new(ColorEffect::Grayscale(0.25))),
                Primitive::ColorEffect(Box::new(ColorEffect::Sepia(0.3))),
                Primitive::ColorEffect(Box::new(ColorEffect::Invert(0.1))),
                Primitive::ColorEffect(Box::new(ColorEffect::ColorMatrix(
                    ColorMatrix::brightness(0.95),
                ))),
                Primitive::ColorEffect(Box::new(ColorEffect::Tint {
                    color: [0.2, 0.4, 0.9],
                    amount: 0.35,
                })),
                quad(8.0, 8.0),
                Primitive::LayerEnd,
            ],
        );
        let s = r.frame_stats();
        assert_eq!(s.color_effect_ops, 1, "nine mergeable effects are one op");
        assert_eq!(s.color_transform_passes, 0);
        assert_eq!(s.render_passes, 2);
    }

    /// Only the stage the fused form cannot express earns a pass: a gamma in the
    /// middle of two affine runs splits the chain exactly once, so the frame pays
    /// one extra render-target pass — not one per effect.
    #[test]
    fn only_a_non_expressible_stage_earns_a_pass() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([64.0, 64.0], 1.0);

        let clip = Rect {
            x: 4.0,
            y: 4.0,
            w: 24.0,
            h: 24.0,
        };
        r.upload(
            &mut gpu,
            &[
                layer_color(clip, 1.0),
                Primitive::ColorEffect(Box::new(ColorEffect::Brightness(1.2))),
                Primitive::ColorEffect(Box::new(ColorEffect::Contrast(0.8))),
                Primitive::ColorEffect(Box::new(ColorEffect::Gamma(2.2))),
                Primitive::ColorEffect(Box::new(ColorEffect::Saturation(0.5))),
                Primitive::ColorEffect(Box::new(ColorEffect::Invert(0.2))),
                quad(8.0, 8.0),
                Primitive::LayerEnd,
            ],
        );
        let s = r.frame_stats();
        assert_eq!(
            s.color_effect_ops, 2,
            "five effects around one gamma are two ops"
        );
        assert_eq!(
            s.color_transform_passes, 1,
            "the earlier op gets a pass; the last still rides the composite"
        );
        assert_eq!(s.offscreen_passes, 1);
        assert_eq!(
            s.render_passes, 3,
            "the layer, the one unfused op, and the surface"
        );
    }

    /// A chain of neutral parameters computes nothing, so it must not force an
    /// offscreen at all: the layer stays a plain in-pass scissor clip.
    #[test]
    fn a_neutral_color_chain_forces_no_offscreen() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([64.0, 64.0], 1.0);

        let clip = Rect {
            x: 4.0,
            y: 4.0,
            w: 24.0,
            h: 24.0,
        };
        r.upload(
            &mut gpu,
            &[
                layer_color(clip, 1.0),
                Primitive::ColorEffect(Box::new(ColorEffect::Brightness(1.0))),
                Primitive::ColorEffect(Box::new(ColorEffect::Gamma(1.0))),
                Primitive::ColorEffect(Box::new(ColorEffect::Grayscale(0.0))),
                quad(8.0, 8.0),
                Primitive::LayerEnd,
            ],
        );
        let s = r.frame_stats();
        assert_eq!(s.color_effect_ops, 0);
        assert_eq!(s.color_transform_passes, 0);
        assert_eq!(
            s.offscreen_passes, 0,
            "nothing to compute, nothing to build"
        );
        assert_eq!(s.render_passes, 1, "the surface pass alone");
    }

    /// Two identical frames plan the same graph and reuse the same pooled
    /// scratch: a split color chain is steady-state stable.
    #[test]
    fn steady_state_color_chain_reuses_pooled_targets() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([64.0, 64.0], 1.0);

        let clip = Rect {
            x: 4.0,
            y: 4.0,
            w: 24.0,
            h: 24.0,
        };
        let scene = [
            layer_color(clip, 0.75),
            Primitive::ColorEffect(Box::new(ColorEffect::Saturation(0.4))),
            Primitive::ColorEffect(Box::new(ColorEffect::Gamma(1.8))),
            Primitive::ColorEffect(Box::new(ColorEffect::Brightness(1.3))),
            quad(8.0, 8.0),
            Primitive::LayerEnd,
        ];

        r.upload(&mut gpu, &scene);
        let first = r.frame_stats();
        r.upload(&mut gpu, &scene);
        let second = r.frame_stats();

        assert_eq!(first.color_effect_ops, 2);
        assert_eq!(first.color_transform_passes, 1);
        assert_eq!(second.color_effect_ops, first.color_effect_ops);
        assert_eq!(
            second.color_transform_passes, first.color_transform_passes,
            "an identical frame plans an identical chain"
        );
        assert_eq!(second.render_passes, first.render_passes);
        assert_eq!(second.draw_calls, first.draw_calls);
        assert_eq!(
            second.transient_target_allocations, 0,
            "the second frame allocates no new scratch"
        );
        assert_eq!(
            second.render_graph_compiles, 0,
            "the topology hash hits, so the graph is not recompiled"
        );
    }

    /// The markers are an annotation on the layer, not a primitive of their own:
    /// a `ColorEffect` outside a layer open is inert, and a run that follows a
    /// layer stops at the first non-marker primitive.
    #[test]
    fn color_effect_markers_only_bind_to_the_layer_they_follow() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([64.0, 64.0], 1.0);

        // Markers with no layer to annotate: no ops, no passes, no draws beyond
        // the quad itself.
        r.upload(
            &mut gpu,
            &[
                Primitive::ColorEffect(Box::new(ColorEffect::Invert(1.0))),
                quad(4.0, 4.0),
                Primitive::ColorEffect(Box::new(ColorEffect::Invert(1.0))),
            ],
        );
        let loose = r.frame_stats();
        assert_eq!(loose.color_effect_ops, 0);
        assert_eq!(loose.offscreen_passes, 0);
        assert_eq!(loose.render_passes, 1);

        // A marker after the layer's content is past the run and does not join it.
        let clip = Rect {
            x: 4.0,
            y: 4.0,
            w: 24.0,
            h: 24.0,
        };
        r.upload(
            &mut gpu,
            &[
                layer_color(clip, 1.0),
                Primitive::ColorEffect(Box::new(ColorEffect::Invert(1.0))),
                quad(8.0, 8.0),
                Primitive::ColorEffect(Box::new(ColorEffect::Gamma(2.2))),
                Primitive::LayerEnd,
            ],
        );
        let s = r.frame_stats();
        assert_eq!(
            s.color_effect_ops, 1,
            "only the leading run fuses; the trailing marker is inert"
        );
        assert_eq!(s.color_transform_passes, 0);
    }

    /// Layer opacity rides the fused op's alpha row instead of a second tint, so
    /// a translucent recolored layer still costs one offscreen and no extra pass.
    #[test]
    fn layer_opacity_folds_into_the_fused_op() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([64.0, 64.0], 1.0);

        let clip = Rect {
            x: 4.0,
            y: 4.0,
            w: 24.0,
            h: 24.0,
        };
        r.upload(
            &mut gpu,
            &[
                layer_color(clip, 0.5),
                Primitive::ColorEffect(Box::new(ColorEffect::Grayscale(1.0))),
                quad(8.0, 8.0),
                Primitive::LayerEnd,
            ],
        );
        let s = r.frame_stats();
        assert_eq!(s.color_effect_ops, 1);
        assert_eq!(s.color_transform_passes, 0);
        assert_eq!(s.offscreen_passes, 1);

        let op = r.offscreen_passes[0]
            .color
            .expect("a recolored layer carries its fused op");
        assert_eq!(
            op.matrix.rows[3],
            [0.0, 0.0, 0.0, 0.5, 0.0],
            "the alpha row carries the layer opacity"
        );
    }

    /// A blur and a color chain on one layer compose rather than fight: the
    /// ladder runs on the layer's content and the fused op recolors its result,
    /// still with no extra color pass.
    #[test]
    fn a_blur_and_a_color_chain_share_one_offscreen() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([64.0, 64.0], 1.0);

        r.upload(
            &mut gpu,
            &[
                Primitive::Layer(LayerClip {
                    clip: Rect {
                        x: 4.0,
                        y: 4.0,
                        w: 24.0,
                        h: 24.0,
                    },
                    opacity: 1.0,
                    blur_sigma: 3.0,
                    backdrop_sigma: 0.0,
                }),
                Primitive::ColorEffect(Box::new(ColorEffect::Grayscale(1.0))),
                Primitive::ColorEffect(Box::new(ColorEffect::Brightness(1.2))),
                quad(8.0, 8.0),
                Primitive::LayerEnd,
            ],
        );
        let s = r.frame_stats();
        assert_eq!(s.offscreen_passes, 1);
        assert!(s.blur_passes >= 2, "the ladder still runs");
        assert_eq!(s.color_effect_ops, 1);
        assert_eq!(
            s.color_transform_passes, 0,
            "the fused op rides the composite of the blurred texture"
        );
    }

    /// Topology alone drives a recompile: a second identical frame reuses
    /// the plan, and so does a frame that only moves geometry, recolors it, resizes
    /// the surface, or nudges a sigma within its ladder tier — all of which change
    /// extents and payloads but not the pass graph.
    #[test]
    fn only_a_topology_change_recompiles_the_pass_plan() {
        let scene = |x: f32, sigma: f32| {
            vec![
                Primitive::Layer(LayerClip {
                    clip: Rect {
                        x,
                        y: 4.0,
                        w: 24.0,
                        h: 24.0,
                    },
                    opacity: 1.0,
                    blur_sigma: sigma,
                    backdrop_sigma: 0.0,
                }),
                quad(x + 4.0, 8.0),
                Primitive::LayerEnd,
            ]
        };

        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([64.0, 64.0], 1.0);

        r.upload(&mut gpu, &scene(4.0, 4.0));
        let first = r.frame_stats();
        assert_eq!(
            first.render_graph_compiles, 1,
            "the first frame has no cached plan to reuse"
        );

        r.upload(&mut gpu, &scene(4.0, 4.0));
        assert_eq!(
            r.frame_stats().render_graph_compiles,
            0,
            "an identical frame reuses the compiled plan"
        );

        r.upload(&mut gpu, &scene(10.0, 4.6));
        let moved = r.frame_stats();
        assert_eq!(
            moved.render_graph_compiles, 0,
            "a transform and a sigma tweak inside one ladder tier are parameters, not topology"
        );
        assert_eq!(moved.render_passes, first.render_passes);

        r.set_surface_size([48.0, 96.0], 1.0);
        r.upload(&mut gpu, &scene(4.0, 4.0));
        assert_eq!(
            r.frame_stats().render_graph_compiles,
            0,
            "a resize changes every extent and no dependency"
        );

        let mut two = scene(4.0, 4.0);
        two.extend(scene(34.0, 4.0));
        r.upload(&mut gpu, &two);
        let grown = r.frame_stats();
        assert_eq!(
            grown.render_graph_compiles, 1,
            "a second layer is a genuinely different graph"
        );
        assert!(grown.render_passes > first.render_passes);
    }

    /// A sigma large enough to enter the downsampling tier plans more rungs than a
    /// small one, which *is* a topology change — the plan-reuse contract covers
    /// parameter drift, not a different ladder shape.
    #[test]
    fn crossing_a_blur_ladder_tier_recompiles_the_pass_plan() {
        let scene = |sigma: f32| {
            [
                Primitive::Layer(LayerClip {
                    clip: Rect {
                        x: 0.0,
                        y: 0.0,
                        w: 64.0,
                        h: 64.0,
                    },
                    opacity: 1.0,
                    blur_sigma: sigma,
                    backdrop_sigma: 0.0,
                }),
                quad(8.0, 8.0),
                Primitive::LayerEnd,
            ]
        };

        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 64, 64);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([64.0, 64.0], 1.0);

        r.upload(&mut gpu, &scene(2.0));
        let small = r.frame_stats();
        r.upload(&mut gpu, &scene(40.0));
        let large = r.frame_stats();

        assert!(
            large.blur_passes > small.blur_passes,
            "the large sigma has to downsample, which adds rungs"
        );
        assert_eq!(
            large.render_graph_compiles, 1,
            "more rungs is a different pass graph"
        );
    }

    fn grey(rect: Rect, v: f32) -> Primitive {
        Primitive::Quad(Quad {
            rect,
            color: Rgba::new(v, v, v, 1.0),
            radius: 0.0,
            border: Border::NONE,
        })
    }

    /// What a renderer for a 32×32 surface stored in `format` presents of
    /// `frames`, frame by frame, with whether each redrew only part of it.
    fn present_in(format: TextureFormat, frames: &[&[Primitive]]) -> Vec<(Vec<u8>, bool)> {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 32, 32);
        gpu.set_surface_color_target(surface, format, ColorSpace::Srgb);
        let mut r = Renderer::for_surface(&mut gpu, surface);
        r.set_surface_size([32.0, 32.0], 1.0);
        frames
            .iter()
            .map(|scene| {
                r.upload(&mut gpu, scene);
                r.submit(&mut gpu, surface, [0.0, 0.0, 0.0, 1.0], [32.0, 32.0]);
                (
                    gpu.read_pixels_bgra8(surface),
                    matches!(r.last_damage(), Region::Rects(_)),
                )
            })
            .collect()
    }

    #[test]
    fn a_surface_that_cannot_encode_is_drawn_in_srgb_and_encoded_by_a_last_pass() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 32, 32);
        gpu.set_surface_color_target(surface, TextureFormat::Bgra8Unorm, ColorSpace::Srgb);
        let r = Renderer::for_surface(&mut gpu, surface);
        assert_eq!(r.surface_format(), TextureFormat::Bgra8Unorm);
        assert_eq!(r.target_format(), TextureFormat::Bgra8UnormSrgb);
        assert_eq!(r.intermediate_format(), TextureFormat::Bgra8UnormSrgb);

        let full = Rect::new(0.0, 0.0, 32.0, 32.0);
        let corner = Rect::new(4.0, 4.0, 4.0, 4.0);
        let first: &[Primitive] = &[grey(full, 0.5)];
        let second: &[Primitive] = &[grey(full, 0.5), grey(corner, 0.2)];
        let unorm = present_in(TextureFormat::Bgra8Unorm, &[first, second]);
        let srgb = present_in(TextureFormat::Bgra8UnormSrgb, &[first, second]);
        // Half the light is stored as sRGB encodes it, not as 128.
        let mid = (16 * 32 + 16) * 4;
        assert_eq!(&unorm[0].0[mid..mid + 3], &[188, 188, 188]);
        assert!(unorm[1].1, "the second frame redraws only the corner");
        assert_eq!(unorm, srgb, "the bytes an sRGB surface stores");
    }

    #[test]
    fn only_a_panel_the_backend_does_not_encode_takes_the_last_pass() {
        use output::working_format;
        let srgb = ColorSpace::Srgb;
        assert_eq!(
            working_format(TextureFormat::Rgb565Unorm, srgb, false),
            Some(TextureFormat::Bgra8UnormSrgb)
        );
        assert_eq!(working_format(TextureFormat::Rgb565Unorm, srgb, true), None);
        assert_eq!(
            working_format(TextureFormat::Bgra8UnormSrgb, srgb, false),
            None
        );
        assert_eq!(
            working_format(
                TextureFormat::Rgba16Float,
                ColorSpace::ExtendedLinearSrgb,
                false
            ),
            None
        );

        // The CPU raster encodes a 565 panel as it narrows.
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 8, 8);
        gpu.set_surface_color_target(surface, TextureFormat::Rgb565Unorm, srgb);
        let r = Renderer::for_surface(&mut gpu, surface);
        assert_eq!(r.target_format(), TextureFormat::Rgb565Unorm);
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn the_last_pass_encodes_on_a_device() {
        let mut gpu = viso_gpu::MetalBackend::new();
        let format = TextureFormat::Bgra8Unorm;
        let working = output::Working::for_surface(format, ColorSpace::Srgb, false, true, 1.0);
        let mut r = Renderer::for_target(&mut gpu, format, ColorSpace::Srgb, working);
        let target = gpu.create_texture(&TextureDesc {
            width: 32,
            height: 32,
            format,
            render_target: true,
            label: "unorm",
        });
        r.set_surface_size([32.0, 32.0], 1.0);
        r.upload(&mut gpu, &[grey(Rect::new(0.0, 0.0, 32.0, 32.0), 0.5)]);
        r.render_to_texture(&mut gpu, target, [0.0, 0.0, 0.0, 1.0], [32.0, 32.0]);
        let mid = (16 * 32 + 16) * 4;
        let pixels = gpu.read_texture(target);
        assert!(
            pixels[mid..mid + 3]
                .iter()
                .all(|&c| (187..=189).contains(&c)),
            "{:?}",
            &pixels[mid..mid + 4]
        );
    }

    #[cfg(target_vendor = "apple")]
    #[test]
    fn an_extended_target_keeps_a_color_past_srgb_on_a_device() {
        let mut gpu = viso_gpu::MetalBackend::new();
        let (format, space) = (TextureFormat::Rgba16Float, ColorSpace::ExtendedLinearSrgb);
        let working = output::Working::for_surface(format, space, false, true, 1.0);
        let mut r = Renderer::for_target(&mut gpu, format, space, working);
        assert_eq!(r.intermediate_format(), format);
        // A display that shows four times SDR white.
        r.set_headroom(4.0);
        let target = gpu.create_texture(&TextureDesc {
            width: 32,
            height: 32,
            format,
            render_target: true,
            label: "extended",
        });
        r.set_surface_size([32.0, 32.0], 1.0);
        let green = Rgba::new(-0.2253, 1.042, -0.0786, 1.0);
        let full = Rect::new(0.0, 0.0, 32.0, 32.0);
        let half = Rect::new(0.0, 16.0, 32.0, 16.0);
        r.upload(
            &mut gpu,
            &[
                Primitive::Quad(Quad {
                    rect: full,
                    color: green,
                    radius: 0.0,
                    border: Border::NONE,
                }),
                // Through an offscreen layer, its intermediate as wide.
                Primitive::Layer(LayerClip {
                    clip: half,
                    opacity: 0.5,
                    blur_sigma: 0.0,
                    backdrop_sigma: 0.0,
                }),
                grey(half, 3.0),
                Primitive::LayerEnd,
            ],
        );
        assert!(r.wants_extended_range());
        r.render_to_texture(&mut gpu, target, [0.0, 0.0, 0.0, 1.0], [32.0, 32.0]);
        let pixels = gpu.read_texture(target);
        let at = |x: usize, y: usize| {
            let i = (y * 32 + x) * 8;
            [0, 1, 2].map(|c| {
                viso_gpu::f16_to_f32(u16::from_le_bytes([
                    pixels[i + 2 * c],
                    pixels[i + 2 * c + 1],
                ]))
            })
        };
        let top = at(4, 4);
        assert!(
            (top[0] + 0.2253).abs() < 3e-3 && (top[1] - 1.042).abs() < 3e-3,
            "{top:?}"
        );
        // Half of three times SDR white over the green.
        let low = at(4, 28);
        assert!((low[1] - (1.5 + 0.521)).abs() < 1e-2, "{low:?}");
    }

    /// A 20×20 grid of small quads, the `hot` one red: separate primitives,
    /// one draw of 400 instances.
    fn quad_grid(hot: Option<usize>) -> Vec<Primitive> {
        (0..400)
            .map(|i| {
                let v = if hot == Some(i) { 0.9 } else { 0.4 };
                Primitive::Quad(Quad {
                    rect: Rect::new((i % 20) as f32 * 4.8, (i / 20) as f32 * 4.8, 3.0, 3.0),
                    color: Rgba::new(v, 0.4, 0.4, 1.0),
                    radius: 0.0,
                    border: Border::NONE,
                })
            })
            .collect()
    }

    #[test]
    fn a_partial_redraw_draws_only_the_run_of_instances_its_rect_reaches() {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 96, 96);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([96.0, 96.0], 1.0);
        let clear = [0.0, 0.0, 0.0, 1.0];
        r.upload(&mut gpu, &quad_grid(None));
        r.submit(&mut gpu, surface, clear, [96.0, 96.0]);
        r.upload(&mut gpu, &quad_grid(Some(210)));
        r.submit(&mut gpu, surface, clear, [96.0, 96.0]);
        assert!(matches!(r.last_damage(), Region::Rects(_)));
        let drawn: u32 = r
            .commands
            .iter()
            .filter(|c| c.pipeline == r.quad_pipeline)
            .map(|c| match c.geometry {
                Geometry::Generated { count } => count,
                _ => 0,
            })
            .sum();
        // Rows 9 to 11 around the red one, not all 400.
        assert!(drawn > 0 && drawn <= 60, "{drawn} instances drawn");
    }

    /// Draws `scene` on a fresh 32×32 surface cleared to `clear`, returning the
    /// renderer (holding the frame's commands and passes) and the pixels.
    fn presented(scene: &[Primitive], clear: [f32; 4]) -> (Renderer, Vec<u8>) {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, 32, 32);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([32.0, 32.0], 1.0);
        r.upload(&mut gpu, scene);
        r.submit(&mut gpu, surface, clear, [32.0, 32.0]);
        let pixels = gpu.read_pixels_bgra8(surface);
        (r, pixels)
    }

    fn backdrop(color: Rgba, radius: f32) -> Primitive {
        Primitive::Quad(Quad {
            rect: Rect::new(0.0, 0.0, 32.0, 32.0),
            color,
            radius,
            border: Border::NONE,
        })
    }

    #[test]
    fn a_bottom_quad_that_fills_the_surface_becomes_the_clear() {
        const CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
        let bg = Rgba {
            r: 0.2,
            g: 0.3,
            b: 0.4,
            a: 1.0,
        };
        let (r, folded) = presented(&[backdrop(bg, 0.0), quad(4.0, 4.0)], CLEAR);
        let surface = r.passes.last().unwrap();
        let LoadOp::Clear(fill) = surface.load else {
            panic!("the surface clears")
        };
        assert_ne!(fill, CLEAR, "the backdrop's color is the clear");
        assert_eq!(fill[3], 1.0);
        let drawn: Vec<_> = r.commands[surface.first_command as usize..]
            .iter()
            .collect();
        assert_eq!(drawn.len(), 1);
        assert!(matches!(
            drawn[0].geometry,
            Geometry::Generated { count: 1 }
        ));
        assert_eq!(
            drawn[0].instance_offset, QUAD_STRIDE,
            "the backdrop is not drawn"
        );

        // The same picture with the backdrop shaded: a transparent quad below
        // it keeps it from being the bottom draw.
        let clear_dot = Primitive::Quad(Quad {
            rect: Rect::new(0.0, 0.0, 1.0, 1.0),
            color: Rgba {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            },
            radius: 0.0,
            border: Border::NONE,
        });
        let (r, shaded) = presented(&[clear_dot, backdrop(bg, 0.0), quad(4.0, 4.0)], CLEAR);
        assert!(matches!(
            r.passes.last().unwrap().load,
            LoadOp::Clear(CLEAR)
        ));
        assert_eq!(folded, shaded);
    }

    #[test]
    fn a_rounded_or_translucent_backdrop_is_drawn() {
        const CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
        let bg = |a| Rgba {
            r: 0.2,
            g: 0.3,
            b: 0.4,
            a,
        };
        for scene in [[backdrop(bg(1.0), 3.0)], [backdrop(bg(0.5), 0.0)]] {
            let (r, _) = presented(&scene, CLEAR);
            assert!(matches!(
                r.passes.last().unwrap().load,
                LoadOp::Clear(CLEAR)
            ));
        }
    }

    /// What a frame's backdrop capture passes draw: their draws' instances
    /// and indices, the blur steps left out.
    fn captured(r: &Renderer) -> u32 {
        let surface = r.passes.len() - 1;
        r.passes[..surface]
            .iter()
            .flat_map(|p| &r.commands[p.command_range()])
            .filter(|c| c.pipeline != r.blur_pipeline)
            .map(|c| match c.geometry {
                Geometry::Generated { count } => count,
                Geometry::IndexedMesh { index_count, .. } => index_count,
                _ => 0,
            })
            .sum()
    }

    /// A capture draws the surface's own draws where they reach its region:
    /// of a large field of quads in a panned root only the run reaching the
    /// bar, of two meshes only the one under it.
    #[test]
    fn a_capture_draws_only_what_reaches_its_region() {
        let (w, h) = (256u32, 256u32);
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, w, h);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([w as f32, h as f32], 1.0);
        let square = |x: f32, y: f32| {
            let v = |px: f32, py: f32| MeshVertex {
                pos: [px, py],
                color: [0.2, 0.6, 0.3, 1.0],
                edge: 1.0,
                extrude: [0.0, 0.0],
            };
            Primitive::Mesh(crate::primitive::Mesh::new(
                vec![
                    v(x, y),
                    v(x + 40.0, y),
                    v(x + 40.0, y + 40.0),
                    v(x, y + 40.0),
                ],
                vec![0, 1, 2, 0, 2, 3],
            ))
        };
        // Rows of quads down the root, a row every 4 points.
        let field: Vec<Quad> = (0..1024)
            .map(|i| Quad {
                rect: Rect::new((i % 16) as f32 * 16.0, (i / 16) as f32 * 4.0, 12.0, 3.0),
                color: Rgba::new(0.8, 0.3, 0.2, 1.0),
                radius: 0.0,
                border: Border::NONE,
            })
            .collect();
        let scene = vec![
            Primitive::Transform(crate::primitive::TransformSlot(0)),
            Primitive::Quads(crate::primitive::QuadBatch::new(field)),
            square(8.0, 8.0),
            square(8.0, 200.0),
            Primitive::TransformEnd,
            Primitive::Layer(LayerClip {
                clip: Rect::new(0.0, 0.0, w as f32, 24.0),
                opacity: 1.0,
                blur_sigma: 0.0,
                backdrop_sigma: 2.0,
            }),
            Primitive::LayerEnd,
        ];
        r.upload_with_transforms(&mut gpu, &scene, &[Affine2::IDENTITY]);
        r.submit(&mut gpu, surface, [0.0; 4], [w as f32, h as f32]);
        let still = captured(&r);
        // The bar reaches 30 points down: some eight rows of 16 quads and
        // the top square.
        assert!(still > 0 && still <= 16 * 10 + 6, "{still}");
        // Panned up by 180: the bottom square and other rows come under.
        assert_eq!(
            r.set_transforms(&[Affine2::translate(0.0, -180.0)]),
            TransformUpdate::Moved
        );
        r.submit(&mut gpu, surface, [0.0; 4], [w as f32, h as f32]);
        let panned = captured(&r);
        assert!(panned > 0 && panned <= 16 * 10 + 6, "{panned}");
    }

    #[test]
    fn many_small_quads_draw_no_cores_and_larger_ones_do() {
        let quads = |side: f32, alpha: f32| -> Vec<QuadInstance> {
            (0..500)
                .map(|i| QuadInstance {
                    rect_pos: [i as f32, 0.0],
                    rect_size: [side, side],
                    color: [1.0, 0.0, 0.0, alpha],
                    radius: side / 4.0,
                    border_width: 0.0,
                    border_color: [0.0; 4],
                })
                .collect()
        };
        assert!(!cores_cover(&quads(12.0, 1.0), 1.0), "cores of 50 pixels");
        assert!(
            cores_cover(&quads(12.0, 1.0), 2.0),
            "the same at twice the density"
        );
        assert!(cores_cover(&quads(18.0, 1.0), 1.0), "cores of 128 pixels");
        assert!(
            !cores_cover(&quads(60.0, 0.5), 1.0),
            "see-through quads have none"
        );
        assert!(
            !cores_cover(&quads(60.0, 1.0), 0.0),
            "nor quads drawn at no size"
        );
    }
}
