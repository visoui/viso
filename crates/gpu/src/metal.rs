//! `MetalBackend` — the native macOS Metal implementation of [`GpuBackend`].
//!
//! It is built directly on `objc2-metal` 0.3 / `objc2-quartz-core` 0.3 and
//! compiles only on macOS; other targets use [`CpuRaster`].
//!
//! ## Design decisions
//!
//! - **Buffers use `StorageModeShared`** (`contents()` + memcpy). On
//!   Apple-Silicon UMA this avoids explicit-flush bookkeeping. A write into a
//!   buffer a frame in flight still reads is staged in a shared upload buffer
//!   and blitted in ahead of the next pass, so the CPU never waits for it.
//! - **Sampled textures are shared where the device's memory is the CPU's**
//!   (Apple silicon), private elsewhere (Intel and discrete GPUs refuse
//!   shared textures). A shared one no command can read — a fresh one, or
//!   any while the GPU is idle — is written in place; every other write is
//!   staged like a buffer's and blitted in ahead of the next pass, in the
//!   order made, so a frame in flight keeps sampling the texels it was
//!   encoded against. A blit is not free even once: the first after a
//!   pause has the driver set up some 40 MiB of its own for about a second.
//!   A fresh texture is cleared to zero; read-back blits into a shared
//!   buffer.
//! - **No `MTLVertexDescriptor`.** The Quad vertex shader generates the four
//!   corner positions from `vertex_id` and reads per-instance data from a raw
//!   buffer bound at index 1 (the same convention as the RHI's `DrawCommand`).
//! - **Uniforms are inline** via `setVertexBytes:`/`setFragmentBytes:` — the
//!   renderer passes the surface `[width, height]` so the shader maps pixel-space
//!   rects to NDC. (Headless ignores uniforms; it works in pixel space.)
//! - Every frame's acquire/encode/present runs inside an `autoreleasepool` so the
//!   per-frame Metal autoreleased objects (drawable, command buffer, encoder) are
//!   drained each frame rather than piling up.
//!
//! Blend is premultiplied source-over (`src One`, `dst OneMinusSourceAlpha`,
//! op `Add`), matching the headless raster.

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use core::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};

use block2::RcBlock;
use objc2::msg_send;
use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2_core_foundation::{CFRetained, CGRect, CGSize};
use objc2_foundation::{NSRange, NSString};
use objc2_io_surface::IOSurfaceRef;
use objc2_metal::{
    MTLBlendFactor, MTLBlendOperation, MTLBlitCommandEncoder, MTLBuffer, MTLClearColor,
    MTLCommandBuffer, MTLCommandBufferError, MTLCommandBufferStatus, MTLCommandEncoder,
    MTLCommandQueue, MTLCommonCounterSetTimestamp, MTLCompareFunction, MTLCompileOptions,
    MTLComputeCommandEncoder, MTLComputePipelineState, MTLCounterSampleBuffer,
    MTLCounterSampleBufferDescriptor, MTLCounterSamplingPoint, MTLCounterSet,
    MTLCreateSystemDefaultDevice, MTLCullMode, MTLDepthStencilDescriptor, MTLDepthStencilState,
    MTLDevice, MTLGPUFamily, MTLIndexType, MTLLibrary, MTLLoadAction, MTLOrigin, MTLPixelFormat,
    MTLPrimitiveType, MTLRegion, MTLRenderCommandEncoder, MTLRenderPassDescriptor,
    MTLRenderPipelineDescriptor, MTLRenderPipelineState, MTLRenderStages, MTLResource,
    MTLResourceID, MTLResourceOptions, MTLResourceUsage, MTLSamplerAddressMode,
    MTLSamplerDescriptor, MTLSamplerMinMagFilter, MTLSamplerMipFilter, MTLSamplerState,
    MTLScissorRect, MTLSize, MTLStorageMode, MTLStoreAction, MTLTexture, MTLTextureDescriptor,
    MTLTextureUsage, MTLViewport, MTLWinding,
};
use objc2_quartz_core::{CAMetalDrawable, CAMetalLayer, CATransaction};
use viso_handle::{ExternalImage, RawWindowHandle};

use crate::backend::{
    Dispatch, DrawCommand, DrawList, Frame, Geometry, GpuBackend, HOST_PAGE, IndexFormat, LoadOp,
    QUAD_INDICES, RenderPass, RenderTarget,
};
use crate::instance::InstanceLayout;
use crate::pipeline_workers::PipelineWorkers;
use crate::program::{ProgramCode, ProgramCompiler, ProgramDesc};
use crate::resource::{
    AddressMode, BindGroupDesc, Binding, BlendMode, BufferDesc, BufferUsage, BuiltinShader, Caps,
    CompareFunction, ComputePipelineDesc, CullMode, FilterMode, OCTAGON_VARIANT, PipelineDesc,
    SampledFormats, SamplerDesc, ShaderCode, ShaderLang, TextureDesc, TextureFormat,
};
use crate::retire::{Epoch, Fence, ResourceKind, RetireQueue, Retired};
use crate::slots::SlotMap;
use crate::{
    BindGroupId, BufferId, MULTIVIEW_VARIANT, PipelineId, SamplerId, SurfaceId, TextureId,
};

/// A GPU buffer: a `StorageModeShared` `MTLBuffer` whose `contents()` we memcpy
/// into on `write_buffer`.
struct MetalBuffer {
    buffer: Retained<ProtocolObject<dyn MTLBuffer>>,
    /// Allocated size in bytes.
    len: usize,
    /// The latest epoch a draw read it in, or a staged write was copied
    /// into it in: a write while that frame may run is staged.
    read_at: Cell<u64>,
    /// Whether a draw or a staged copy ever used it.
    used: Cell<bool>,
    /// The end of the bytes the frames not yet finished read or copy into:
    /// a write past it changes nothing they see, and goes straight in.
    reach: Cell<usize>,
}

/// The end of the bytes `count` instances of `stride` from `offset` span:
/// the whole buffer for an unknown stride.
fn instances_end(offset: usize, stride: Option<usize>, count: u32) -> usize {
    stride.map_or(usize::MAX, |stride| offset + stride * count as usize)
}

/// A shared upload buffer the bytes of staged writes are copied out of.
struct Staging {
    buffer: Retained<ProtocolObject<dyn MTLBuffer>>,
    len: usize,
    /// The latest epoch whose copies read it; `None` once a wait saw every
    /// command before it complete.
    epoch: Cell<Option<u64>>,
    /// The latest epoch that staged a write in it.
    last: Cell<u64>,
}

impl Staging {
    /// Whether no command the GPU may still run reads it, the frames up to
    /// `done` finished.
    fn free(&self, done: u64) -> bool {
        self.epoch.get().is_none_or(|epoch| epoch < done)
    }
}

/// A staged write: `len` bytes from staging buffer `staging` at `from`, to
/// be copied into `to` before the next pass.
struct StagedCopy {
    staging: usize,
    from: usize,
    len: usize,
    to: CopyTo,
}

/// Where a staged write lands.
enum CopyTo {
    /// Buffer `id` at byte `offset`.
    Buffer {
        id: BufferId,
        dst: Retained<ProtocolObject<dyn MTLBuffer>>,
        offset: usize,
    },
    /// The `size` texels at `origin` of mip `level` of `dst`, read from rows
    /// `pitch` bytes apart.
    Texture {
        dst: Retained<ProtocolObject<dyn MTLTexture>>,
        level: usize,
        origin: MTLOrigin,
        size: MTLSize,
        pitch: usize,
    },
}

/// The smallest staging buffer made.
const STAGING_MIN: usize = 256 * 1024;

/// The largest staging buffer kept however long no frame writes it.
const STAGING_KEEP: usize = 4 * 1024 * 1024;

/// The most bytes of staging buffers up to [`STAGING_KEEP`] kept once no
/// frame reads them.
const STAGING_IDLE: usize = 8 * 1024 * 1024;

/// How many epochs a staging buffer larger than [`STAGING_KEEP`] is kept
/// after the last write it staged, for the like write of the frames after:
/// a large buffer rewritten while a frame reads it stages every frame.
const STAGING_LINGER: u64 = 4;

/// The most bytes of staging buffers larger than [`STAGING_KEEP`] kept once
/// no frame reads them.
const STAGING_LARGE_IDLE: usize = 64 * 1024 * 1024;

/// The bytes of the zeroed buffer a fresh sampled texture is cleared from,
/// a strip of rows at a time: two rows of the widest texture at least.
const ZEROS: usize = 1024 * 1024;

/// A GPU texture: the `MTLTexture` plus its format (to compute the row stride
/// on `write_texture`), and the IOSurface it samples when imported.
struct MetalTexture {
    texture: Retained<ProtocolObject<dyn MTLTexture>>,
    format: TextureFormat,
    external: Option<Adopted>,
    /// An array's layers, each a view of one of its slices; empty for a
    /// texture of one.
    layers: Vec<TextureId>,
}

/// An IOSurface a texture samples, marked in use — which keeps the pool it
/// came from from writing a new picture into it — until let go.
struct Adopted(CFRetained<IOSurfaceRef>);

impl Adopted {
    fn new(surface: CFRetained<IOSurfaceRef>) -> Adopted {
        surface.increment_use_count();
        Adopted(surface)
    }
}

impl Drop for Adopted {
    fn drop(&mut self) {
        self.0.decrement_use_count();
    }
}

/// An IOSurface and a texture sampling it.
/// A memoryless depth texture a 2D pass draws against.
type DepthTexture = Retained<ProtocolObject<dyn MTLTexture>>;

type SurfaceTexture = (
    CFRetained<IOSurfaceRef>,
    Retained<ProtocolObject<dyn MTLTexture>>,
);

/// How many IOSurfaces keep a texture over them: those a few videos' pools
/// cycle through.
const SURFACE_TEXTURES: usize = 16;

/// A sampler state object.
struct MetalSampler {
    state: Retained<ProtocolObject<dyn MTLSamplerState>>,
}

/// A bind group: the resolved bindings (texture/sampler ids), consulted at
/// encode time to bind the fragment texture @0 and sampler @0; a texture
/// table's also its table.
struct MetalBindGroup {
    bindings: Vec<Binding>,
    table: Option<MetalTable>,
}

/// A texture table: an argument buffer of one `MTLResourceID` an entry, the
/// textures it names (held, so an entry never outlives its texture), and
/// those as the resources a draw through it makes resident.
struct MetalTable {
    buffer: Retained<ProtocolObject<dyn MTLBuffer>>,
    textures: Vec<Option<Retained<ProtocolObject<dyn MTLTexture>>>>,
    /// The filled entries' textures, rebuilt when an entry changes.
    resident: Vec<Retained<ProtocolObject<dyn MTLTexture>>>,
    stale: bool,
}

/// A registered pipeline: its render pipeline state plus its built-in tag
/// (unused by Metal beyond debugging — Metal runs the compiled MSL).
struct MetalPipeline {
    state: PipelineState,
    #[allow(dead_code)]
    builtin: BuiltinShader,
    /// Its debug label, naming the passes it draws in when they are timed.
    label: Box<str>,
    /// The bind group's texture slots (bits `0..16`) and sampler slots
    /// (bits `16..32`) the vertex stage reads too.
    vertex_slots: u32,
    /// Its depth test, for a pipeline drawn against a depth attachment.
    depth: Option<Retained<ProtocolObject<dyn MTLDepthStencilState>>>,
    cull: CullMode,
    /// The bytes per instance its draws read; `None` for a program, whose
    /// draws are taken to read the whole instance buffer.
    stride: Option<usize>,
    octagon: bool,
}

impl MetalPipeline {
    /// The render pipeline state its draws bind: a standard pipeline still
    /// building is waited for, or built here if no worker has begun it.
    ///
    /// # Panics
    ///
    /// When the standard pipeline's MSL does not build.
    fn state(&self) -> &ProtocolObject<dyn MTLRenderPipelineState> {
        match &self.state {
            PipelineState::Ready(state) => state,
            PipelineState::Building(build) => build.state().as_ref().unwrap_or_else(|e| {
                panic!(
                    "the standard pipeline `{}` does not build: {e}",
                    build.label
                )
            }),
        }
    }
}

/// A pipeline's render pipeline state: built already, or a standard
/// pipeline building.
enum PipelineState {
    Ready(Retained<ProtocolObject<dyn MTLRenderPipelineState>>),
    Building(Arc<PipelineBuild>),
}

/// MSL compiled once into a library, by the first build that needs it; the
/// others wait for it.
struct LibrarySlot {
    msl: &'static str,
    library: OnceLock<Result<Retained<ProtocolObject<dyn MTLLibrary>>, String>>,
}

impl LibrarySlot {
    fn library(
        &self,
        device: &ProtocolObject<dyn MTLDevice>,
    ) -> &Result<Retained<ProtocolObject<dyn MTLLibrary>>, String> {
        self.library
            .get_or_init(|| compile_library(device, self.msl, &MTLCompileOptions::new()))
    }
}

/// `desc`'s kernel built on `device`, its library compile counted in
/// `compiles`; `None` where it is not MSL or does not build.
fn compute_state(
    device: &ProtocolObject<dyn MTLDevice>,
    compiles: &AtomicU64,
    desc: &ComputePipelineDesc,
) -> Option<MetalCompute> {
    let ShaderCode::Msl(msl) = desc.code else {
        return None;
    };
    let options = MTLCompileOptions::new();
    let library = device
        .newLibraryWithSource_options_error(&NSString::from_str(msl), Some(&options))
        .ok()?;
    compiles.fetch_add(1, Ordering::Relaxed);
    let function = library.newFunctionWithName(&NSString::from_str(desc.entry))?;
    let state = device
        .newComputePipelineStateWithFunction_error(&function)
        .ok()?;
    let threads = (desc.threads.max(1) as usize).min(state.maxTotalThreadsPerThreadgroup());
    Some(MetalCompute { state, threads })
}

/// A standard pipeline's render pipeline state, built by whichever comes
/// first: a compile worker, or the first draw that binds it.
struct PipelineBuild {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    library: Arc<LibrarySlot>,
    label: &'static str,
    entries: (&'static str, &'static str),
    color_format: TextureFormat,
    depth_format: Option<TextureFormat>,
    blend: BlendMode,
    views: usize,
    state: OnceLock<Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, String>>,
}

impl crate::pipeline_workers::PipelineBuild for PipelineBuild {
    fn build(&self) {
        let _ = self.state();
    }
}

impl PipelineBuild {
    fn state(&self) -> &Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, String> {
        self.state.get_or_init(|| {
            let library = self
                .library
                .library(&self.device)
                .as_ref()
                .map_err(Clone::clone)?;
            state_of(
                &self.device,
                library,
                self.entries,
                self.color_format,
                self.depth_format,
                self.blend,
                self.views,
            )
        })
    }
}

const OCTAGON_INDICES: [u16; 18] = [0, 1, 2, 0, 2, 3, 0, 3, 4, 0, 4, 5, 0, 5, 6, 0, 6, 7];

/// A compute pipeline and the threads of each of its groups.
struct MetalCompute {
    state: Retained<ProtocolObject<dyn MTLComputePipelineState>>,
    threads: usize,
}

/// A user program compiled off the render thread, ready to install.
pub struct MetalProgram {
    state: Retained<ProtocolObject<dyn MTLRenderPipelineState>>,
    vertex_textures: bool,
    label: Box<str>,
}

/// Compiles user programs on any thread: the device is thread-safe.
#[derive(Clone)]
pub struct MetalCompiler {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    library_compiles: Arc<AtomicU64>,
    /// [`Caps::depth_2d`]: a program draws in passes with a depth attachment.
    depth_2d: bool,
}

impl ProgramCompiler for MetalCompiler {
    type Program = MetalProgram;

    /// Compiles the program's MSL with IEEE-preserving math: programs are
    /// compared against the reference interpreter, so the compiler may not
    /// reassociate or flush.
    fn compile(&self, desc: &ProgramDesc<'_>) -> Result<MetalProgram, String> {
        desc.check_abi()?;
        let ProgramCode::Msl(msl) = desc.code else {
            return Err(format!(
                "{}: Metal compiles MSL, not {:?}",
                desc.label,
                desc.code.lang()
            ));
        };
        let options = MTLCompileOptions::new();
        // `mathMode`, the successor, needs a newer macOS than this backend
        // supports.
        #[allow(deprecated)]
        options.setFastMathEnabled(false);
        let state = build_state(
            &self.device,
            msl,
            (desc.vertex_entry, desc.fragment_entry),
            desc.color_format,
            self.depth_2d.then_some(TextureFormat::Depth32Float),
            desc.blend,
            &options,
        )?;
        self.library_compiles.fetch_add(1, Ordering::Relaxed);
        Ok(MetalProgram {
            state,
            vertex_textures: desc.abi.vertex_textures,
            label: desc.label.into(),
        })
    }
}

/// The texture slots (bits `0..16`) and sampler slots (bits `16..32`) the
/// MSL vertex function `entry` takes: those its signature, up to the body,
/// binds.
fn vertex_slots(msl: &str, entry: &str) -> u32 {
    let Some(at) = msl.find(&format!("vertex VOut {entry}(")) else {
        return 0;
    };
    let signature = &msl[at..];
    let signature = &signature[..signature.find('{').unwrap_or(signature.len())];
    let mut slots = 0;
    for (kind, shift) in [("[[texture(", 0), ("[[sampler(", 16)] {
        for (at, _) in signature.match_indices(kind) {
            let rest = &signature[at + kind.len()..];
            let digits = rest.find(')').map_or("", |end| &rest[..end]);
            if let Ok(k) = digits.parse::<u32>()
                && k < 16
            {
                slots |= 1 << (k + shift);
            }
        }
    }
    slots
}

/// MSL `msl` compiled into a library, or why it did not compile.
fn compile_library(
    device: &ProtocolObject<dyn MTLDevice>,
    msl: &str,
    options: &MTLCompileOptions,
) -> Result<Retained<ProtocolObject<dyn MTLLibrary>>, String> {
    let source = NSString::from_str(msl);
    device
        .newLibraryWithSource_options_error(&source, Some(options))
        .map_err(|e| e.localizedDescription().to_string())
}

/// A render pipeline state from MSL `msl`, or why it did not build.
fn build_state(
    device: &ProtocolObject<dyn MTLDevice>,
    msl: &str,
    entries: (&str, &str),
    color_format: TextureFormat,
    depth_format: Option<TextureFormat>,
    blend: BlendMode,
    options: &MTLCompileOptions,
) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, String> {
    let library = compile_library(device, msl, options)?;
    state_of(
        device,
        &library,
        entries,
        color_format,
        depth_format,
        blend,
        1,
    )
}

/// A render pipeline state from `library`'s entries, or why it did not
/// build.
fn state_of(
    device: &ProtocolObject<dyn MTLDevice>,
    library: &ProtocolObject<dyn MTLLibrary>,
    (vertex_entry, fragment_entry): (&str, &str),
    color_format: TextureFormat,
    depth_format: Option<TextureFormat>,
    blend: BlendMode,
    views: usize,
) -> Result<Retained<ProtocolObject<dyn MTLRenderPipelineState>>, String> {
    let vertex_fn = library
        .newFunctionWithName(&NSString::from_str(vertex_entry))
        .ok_or_else(|| format!("no vertex entry `{vertex_entry}`"))?;
    let fragment_fn = library
        .newFunctionWithName(&NSString::from_str(fragment_entry))
        .ok_or_else(|| format!("no fragment entry `{fragment_entry}`"))?;

    let pd = MTLRenderPipelineDescriptor::new();
    pd.setVertexFunction(Some(&vertex_fn));
    pd.setFragmentFunction(Some(&fragment_fn));
    if let Some(format) = depth_format {
        pd.setDepthAttachmentPixelFormat(pixel_format(format));
    }
    if views > 1 {
        // SAFETY: the device amplifies this many views
        // (`Caps::multiview`, checked when the caps were made); a layered
        // draw names its primitives' class.
        unsafe {
            pd.setMaxVertexAmplificationCount(views);
            pd.setInputPrimitiveTopology(objc2_metal::MTLPrimitiveTopologyClass::Triangle);
        }
    }

    // colorAttachments[0]: the target format + the blend.
    let color = pd.colorAttachments();
    // SAFETY: index 0 is a valid color-attachment slot.
    let attach = unsafe { color.objectAtIndexedSubscript(0) };
    attach.setPixelFormat(pixel_format(color_format));
    match blend {
        BlendMode::Replace => attach.setBlendingEnabled(false),
        BlendMode::PremultipliedOver => {
            attach.setBlendingEnabled(true);
            attach.setSourceRGBBlendFactor(MTLBlendFactor::One);
            attach.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
            attach.setRgbBlendOperation(MTLBlendOperation::Add);
            attach.setSourceAlphaBlendFactor(MTLBlendFactor::One);
            attach.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
            attach.setAlphaBlendOperation(MTLBlendOperation::Add);
        }
        BlendMode::DestinationOut => {
            attach.setBlendingEnabled(true);
            attach.setSourceRGBBlendFactor(MTLBlendFactor::Zero);
            attach.setDestinationRGBBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
            attach.setRgbBlendOperation(MTLBlendOperation::Add);
            attach.setSourceAlphaBlendFactor(MTLBlendFactor::Zero);
            attach.setDestinationAlphaBlendFactor(MTLBlendFactor::OneMinusSourceAlpha);
            attach.setAlphaBlendOperation(MTLBlendOperation::Add);
        }
        BlendMode::DestinationIn => {
            attach.setBlendingEnabled(true);
            attach.setSourceRGBBlendFactor(MTLBlendFactor::Zero);
            attach.setDestinationRGBBlendFactor(MTLBlendFactor::SourceAlpha);
            attach.setRgbBlendOperation(MTLBlendOperation::Add);
            attach.setSourceAlphaBlendFactor(MTLBlendFactor::Zero);
            attach.setDestinationAlphaBlendFactor(MTLBlendFactor::SourceAlpha);
            attach.setAlphaBlendOperation(MTLBlendOperation::Add);
        }
        BlendMode::Multiply => {
            attach.setBlendingEnabled(true);
            attach.setSourceRGBBlendFactor(MTLBlendFactor::Zero);
            attach.setDestinationRGBBlendFactor(MTLBlendFactor::SourceColor);
            attach.setRgbBlendOperation(MTLBlendOperation::Add);
            attach.setSourceAlphaBlendFactor(MTLBlendFactor::Zero);
            attach.setDestinationAlphaBlendFactor(MTLBlendFactor::SourceAlpha);
            attach.setAlphaBlendOperation(MTLBlendOperation::Add);
        }
        BlendMode::Filtered => {
            attach.setBlendingEnabled(true);
            attach.setSourceRGBBlendFactor(MTLBlendFactor::One);
            attach.setDestinationRGBBlendFactor(MTLBlendFactor::Source1Color);
            attach.setRgbBlendOperation(MTLBlendOperation::Add);
            attach.setSourceAlphaBlendFactor(MTLBlendFactor::One);
            attach.setDestinationAlphaBlendFactor(MTLBlendFactor::Source1Alpha);
            attach.setAlphaBlendOperation(MTLBlendOperation::Add);
        }
    }
    device
        .newRenderPipelineStateWithDescriptor_error(&pd)
        .map_err(|e| e.localizedDescription().to_string())
}

/// A surface: a `CAMetalLayer` hosted by the window's content view, plus
/// its current drawable size in device pixels.
struct MetalSurface {
    layer: Retained<CAMetalLayer>,
    /// The live content view whose point-space bounds determine layer geometry.
    view: *mut c_void,
    width: u32,
    height: u32,
    format: TextureFormat,
    /// The space the compositor reads its drawables through.
    space: crate::ColorSpace,
    /// The drawable acquired by `begin_frame`, consumed by `present`. Metal's
    /// `nextDrawable` is per-frame; we hold it across encode.
    current: Option<Retained<ProtocolObject<dyn objc2_quartz_core::CAMetalDrawable>>>,
    /// How long the last `nextDrawable` waited.
    waited: std::time::Duration,
    /// The drawables the layer may hold: two while frames keep up, so input
    /// reaches the screen a frame sooner, three after a frame waited on its
    /// drawable, so one late frame does not halve the rate.
    drawables: usize,
    /// When a frame last waited on its drawable.
    late_at: std::time::Instant,
    /// How long frames stay on time before two drawables are tried again:
    /// longer each time two soon waited, as they will again while the
    /// frame's cost holds.
    patience: std::time::Duration,
    /// When the layer last went to two drawables.
    two_at: std::time::Instant,
}

/// A drawable wait at least this long means the frames fell behind: the
/// frame waited about a refresh (up to 240 Hz), not for the compositor to
/// let go of the drawable it last showed, which takes about a millisecond.
const DRAWABLE_WAIT: std::time::Duration = std::time::Duration::from_millis(4);
/// How long frames stay on time before the layer first drops back to two
/// drawables. Times, not frame counts, so a faster display tries as often.
const ON_TIME: std::time::Duration = std::time::Duration::from_secs(2);
/// Two drawables that wait within this long did not hold.
const TWO_HELD: std::time::Duration = std::time::Duration::from_secs(1);
/// The longest wait before trying two drawables again.
const MAX_PATIENCE: std::time::Duration = std::time::Duration::from_secs(128);

/// The native Metal backend.
pub struct MetalBackend {
    device: Retained<ProtocolObject<dyn MTLDevice>>,
    queue: Retained<ProtocolObject<dyn MTLCommandQueue>>,
    buffers: SlotMap<MetalBuffer>,
    textures: SlotMap<MetalTexture>,
    /// Texture tables whose entries changed since a frame last encoded.
    stale_tables: Vec<BindGroupId>,
    samplers: SlotMap<MetalSampler>,
    bind_groups: SlotMap<MetalBindGroup>,
    pipelines: SlotMap<MetalPipeline>,
    /// The library compiled from each standard pipeline's MSL, by its text:
    /// a program's pipelines for other targets and blends reuse it.
    libraries: std::collections::HashMap<&'static str, Arc<LibrarySlot>>,
    /// Started at the first standard pipeline.
    workers: Option<PipelineWorkers<PipelineBuild>>,
    computes: SlotMap<MetalCompute>,
    surfaces: SlotMap<MetalSurface>,
    caps: Caps,
    /// Resources awaiting GPU completion before their storage slot is freed.
    retire_queue: RetireQueue,
    /// The epoch of the frame currently being built (the one a `destroy_*` call
    /// parks against). Advanced by `begin_frame`.
    current_epoch: Epoch,
    /// Highest epoch the GPU has finished, shared with the command-buffer
    /// completion handler. The handler runs on a background thread and raises
    /// this via `fetch_max`; `begin_frame` reads it to build a [`Fence`] and
    /// reclaim everything parked at or below it.
    completed: Arc<AtomicU64>,
    /// Set by a completion handler whose command buffer failed because the
    /// device was removed.
    lost: Arc<AtomicBool>,
    /// Reused across `begin_frame` calls to drain the retire queue without a
    /// per-frame heap allocation.
    reclaim_scratch: Vec<Retired>,
    /// A texture over each IOSurface imported lately, the latest last: a
    /// video's pool cycles through a few, so each is wrapped once.
    surface_textures: Vec<SurfaceTexture>,
    /// IOSurfaces an imported texture sampled before its latest, let go once
    /// the frame of the epoch each was replaced in completes.
    let_go: Vec<(Epoch, Adopted)>,
    /// How many times MSL has been asked to compile into a `MTLLibrary`.
    /// Every standard pipeline is asked for once at device init and built
    /// off the render thread; a well-formed frame never adds to this. A test snapshots it after prewarm and asserts a paint
    /// leaves it unchanged — the "no runtime shader compilation" contract.
    library_compiles: Arc<AtomicU64>,
    /// The last command buffer committed for each epoch the GPU may not have
    /// finished, oldest first: what a write into a buffer an unfinished
    /// frame reads waits on.
    committed: Vec<(u64, Retained<ProtocolObject<dyn MTLCommandBuffer>>)>,
    /// The command buffer the current frame's passes encode into, committed
    /// with its present: one submission a frame rather than one a pass.
    open: RefCell<Option<Retained<ProtocolObject<dyn MTLCommandBuffer>>>>,
    /// Upload buffers for every texture write, and for writes into buffers a
    /// frame in flight reads.
    staging: Vec<Staging>,
    /// The staging buffer the current writes fill, and how far.
    staging_at: Cell<Option<(usize, usize)>>,
    /// The staged writes not yet encoded, in the order they were made.
    copies: RefCell<Vec<StagedCopy>>,
    /// [`ZEROS`] zero bytes, made on the first sampled texture cleared.
    zeros: Option<Retained<ProtocolObject<dyn MTLBuffer>>>,
    /// [`QUAD_INDICES`]: the two triangles of a generated quad's four corners.
    quad_indices: Retained<ProtocolObject<dyn MTLBuffer>>,
    /// The GPU time of the latest frames, while a profiler times them.
    clock: Arc<FrameClock>,
    /// Each kind of pass's GPU time, with `VISO_GPU_PASSES` set.
    pass_times: Option<PassTimes>,
    /// The last epoch [`finished_frame_times`](GpuBackend::finished_frame_times)
    /// reported.
    clock_reported: u64,
    /// Whether a pass's depth lives in tile memory only, on a GPU that has it.
    memoryless_depth: bool,
    /// Whether the device's memory is the CPU's: its sampled textures are
    /// shared, written in place when no command can read them.
    unified: bool,
    /// The memoryless depth a 2D pass of each size draws against
    /// ([`Caps::depth_2d`]), the last used first.
    depths_2d: Vec<((u32, u32), DepthTexture)>,
    /// The depth state of a pipeline made without a depth test, in a pass
    /// with a depth attachment: every fragment passes and none is written.
    depth_ignored: Option<Retained<ProtocolObject<dyn MTLDepthStencilState>>>,
}

/// How many recent frames the clock keeps: more than are ever in flight.
const CLOCK_FRAMES: usize = 8;

/// With `VISO_GPU_PASSES=<frames>` set, where a frame's GPU time goes: each
/// render pass samples the GPU's clock where its vertex and fragment stages
/// begin and end, and every `<frames>` presents the mean a frame of each
/// stage of each kind of pass (its first draw's pipeline label and its
/// target's size), the most fragment time first, goes to stderr. The GPU
/// runs a pass's vertex stage ahead, beside the fragments of passes before
/// it, so the fragment times are what add up to a frame's. Compute dispatches
/// are not sampled.
struct PassTimes {
    every: u32,
    presents: u32,
    /// The device's timestamp counters.
    counters: Retained<ProtocolObject<dyn MTLCounterSet>>,
    /// Sample buffers no frame in flight holds.
    free: Vec<SampleBuffer>,
    /// The frame being encoded: its sample buffer and its passes' names.
    current: Option<(SampleBuffer, Vec<String>)>,
    /// Frames presented, by epoch, waiting for the GPU to finish them.
    sent: Vec<(u64, SampleBuffer, Vec<String>)>,
    /// Each name's total vertex and fragment milliseconds, and its passes.
    times: Vec<(String, f64, f64, u32)>,
    /// A CPU and GPU timestamp taken together at the start, which a later
    /// pair turns GPU ticks into nanoseconds by.
    origin: (u64, u64),
}

/// A frame's timestamps: four a pass.
type SampleBuffer = Retained<ProtocolObject<dyn MTLCounterSampleBuffer>>;

/// The passes a frame's timings hold, four samples each.
const TIMED_PASSES: usize = 512;

impl PassTimes {
    fn new(device: &ProtocolObject<dyn MTLDevice>) -> Option<PassTimes> {
        let every = std::env::var("VISO_GPU_PASSES").ok()?.parse::<u32>().ok()?;
        if every == 0 || !device.supportsCounterSampling(MTLCounterSamplingPoint::AtStageBoundary) {
            return None;
        }
        let sets = device.counterSets()?;
        // SAFETY: a framework constant, live for the process.
        let timestamp = unsafe { MTLCommonCounterSetTimestamp };
        let counters = sets
            .iter()
            .find(|set| set.name().isEqualToString(timestamp))?;
        Some(PassTimes {
            every,
            presents: 0,
            counters,
            free: Vec::new(),
            current: None,
            sent: Vec::new(),
            times: Vec::new(),
            origin: timestamps(device),
        })
    }

    /// Has `rpd`'s pass, called `name`, sample its stages into the frame's
    /// buffer, while it has room.
    fn sample(
        &mut self,
        device: &ProtocolObject<dyn MTLDevice>,
        rpd: &MTLRenderPassDescriptor,
        name: String,
    ) {
        if self.current.is_none() {
            let buffer = self.free.pop().or_else(|| {
                let desc = MTLCounterSampleBufferDescriptor::new();
                desc.setCounterSet(Some(&self.counters));
                desc.setStorageMode(MTLStorageMode::Shared);
                // SAFETY: a count the timestamp set takes, far below the
                // device's sample buffer limit.
                unsafe { desc.setSampleCount(4 * TIMED_PASSES) };
                device
                    .newCounterSampleBufferWithDescriptor_error(&desc)
                    .ok()
            });
            self.current = buffer.map(|b| (b, Vec::new()));
        }
        let Some((buffer, names)) = &mut self.current else {
            return;
        };
        if names.len() >= TIMED_PASSES {
            return;
        }
        let at = 4 * names.len();
        names.push(name);
        // SAFETY: attachment 0 of a pass descriptor always exists; the four
        // indices lie inside the buffer, each sampled once a frame.
        unsafe {
            let attach = rpd.sampleBufferAttachments().objectAtIndexedSubscript(0);
            attach.setSampleBuffer(Some(buffer));
            attach.setStartOfVertexSampleIndex(at);
            attach.setEndOfVertexSampleIndex(at + 1);
            attach.setStartOfFragmentSampleIndex(at + 2);
            attach.setEndOfFragmentSampleIndex(at + 3);
        }
    }

    /// The frame of `epoch` presented; the frames the GPU has finished, up
    /// to `completed`, read; and every `every` presents, the table written.
    fn presented(&mut self, device: &ProtocolObject<dyn MTLDevice>, epoch: u64, completed: u64) {
        if let Some((buffer, names)) = self.current.take() {
            self.sent.push((epoch, buffer, names));
        }
        let (cpu, gpu) = timestamps(device);
        let ns_per_tick = match gpu.saturating_sub(self.origin.1) {
            0 => 1.0,
            ticks => cpu.saturating_sub(self.origin.0) as f64 / ticks as f64,
        };
        let mut i = 0;
        while i < self.sent.len() {
            if self.sent[i].0 > completed {
                i += 1;
                continue;
            }
            let (_, buffer, names) = self.sent.swap_remove(i);
            // SAFETY: the range is the samples this frame's passes wrote, all
            // inside the buffer; the GPU has finished the frame.
            let data = unsafe { buffer.resolveCounterRange(NSRange::new(0, 4 * names.len())) };
            if let Some(data) = data {
                let bytes = data.to_vec();
                let ticks: Vec<u64> = bytes
                    .as_chunks::<8>()
                    .0
                    .iter()
                    .map(|b| u64::from_ne_bytes(*b))
                    .collect();
                for (name, s) in names.into_iter().zip(ticks.as_chunks::<4>().0) {
                    let stage = |a: u64, b: u64| match a != 0 && b != u64::MAX && b > a {
                        true => (b - a) as f64 * ns_per_tick / 1e6,
                        false => 0.0,
                    };
                    let (vertex, fragment) = (stage(s[0], s[1]), stage(s[2], s[3]));
                    match self.times.iter_mut().find(|t| t.0 == name) {
                        Some(t) => {
                            t.1 += vertex;
                            t.2 += fragment;
                            t.3 += 1;
                        }
                        None => self.times.push((name, vertex, fragment, 1)),
                    }
                }
            }
            self.free.push(buffer);
        }
        self.presents += 1;
        if !self.presents.is_multiple_of(self.every) {
            return;
        }
        let mut times = std::mem::take(&mut self.times);
        times.sort_by(|a, b| b.2.total_cmp(&a.2));
        let frames = f64::from(self.every);
        let fragment: f64 = times.iter().map(|t| t.2).sum::<f64>() / frames;
        eprintln!(
            "gpupasses: {fragment:.2} ms of fragments a frame, over {} frames",
            self.every
        );
        for (name, vertex, fragment, n) in &times {
            eprintln!(
                "gpupasses: {:>7.3} ms fragment {:>7.3} ms vertex {:>5.1}/frame  {name}",
                fragment / frames,
                vertex / frames,
                f64::from(*n) / frames
            );
        }
    }
}

/// The device's CPU and GPU clocks, read together: CPU nanoseconds and GPU
/// ticks.
fn timestamps(device: &ProtocolObject<dyn MTLDevice>) -> (u64, u64) {
    let (mut cpu, mut gpu) = (0u64, 0u64);
    // SAFETY: two writable timestamps, written before the call returns.
    unsafe {
        device.sampleTimestamps_gpuTimestamp(NonNull::from(&mut cpu), NonNull::from(&mut gpu))
    };
    (cpu, gpu)
}

/// When each recent frame's GPU work started and ended, in nanoseconds of
/// the host's media clock. A pass's completion handler, on a Metal thread,
/// widens its frame's slot; the UI thread opens each slot as its frame
/// begins and reads it once the frame after it completed.
struct FrameClock {
    on: AtomicBool,
    slots: [ClockSlot; CLOCK_FRAMES],
}

#[derive(Default)]
struct ClockSlot {
    epoch: AtomicU64,
    start: AtomicU64,
    end: AtomicU64,
}

impl FrameClock {
    fn slot(&self, epoch: u64) -> &ClockSlot {
        &self.slots[epoch as usize % CLOCK_FRAMES]
    }
}

/// The system default device and a command queue on it.
type Opened = (
    Retained<ProtocolObject<dyn MTLDevice>>,
    Retained<ProtocolObject<dyn MTLCommandQueue>>,
);

/// The device [`prewarm`] is opening on a thread of its own.
static OPENING: std::sync::Mutex<Option<std::thread::JoinHandle<Option<Opened>>>> =
    std::sync::Mutex::new(None);

/// Opens the system default device and its queue.
fn open_device() -> Option<Opened> {
    autoreleasepool(|_| {
        let device = MTLCreateSystemDefaultDevice()?;
        let queue = device.newCommandQueue()?;
        Some((device, queue))
    })
}

/// Starts opening the system default device on a thread of its own, for the
/// first [`MetalBackend::try_new`] to take: the driver loads while the main
/// thread brings the app and its first window up. A second call while one
/// is opening does nothing.
pub(crate) fn prewarm() {
    let Ok(mut opening) = OPENING.lock() else {
        return;
    };
    if opening.is_none() {
        *opening = std::thread::Builder::new()
            .name("viso-gpu-open".into())
            .spawn(open_device)
            .ok();
    }
}

/// The device [`prewarm`] opened, waiting for it to finish; `None` when none
/// was asked for, or it found no device.
fn take_opened() -> Option<Opened> {
    let opening = OPENING.lock().ok()?.take()?;
    opening.join().ok().flatten()
}

impl Default for MetalBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MetalBackend {
    /// Create the backend on the system default Metal device.
    ///
    /// # Panics
    /// Panics if no Metal device is available (Metal is required on the macOS
    /// path; there is no software fallback here — that is [`CpuRaster`]).
    pub fn new() -> Self {
        Self::try_new().expect("no system default Metal device with a command queue")
    }

    /// Create the backend on the system default Metal device, or `None` when
    /// there is none (an external GPU unplugged and no other present).
    pub fn try_new() -> Option<Self> {
        let (device, queue) = match take_opened() {
            Some(opened) => opened,
            None => open_device()?,
        };
        let pass_times = PassTimes::new(&device);
        let multiview = device.supportsVertexAmplificationCount(2);
        // A tile GPU keeps a pass's depth in tile memory: a 2D pass's own
        // costs no memory and no bandwidth.
        let depth_2d = device.supportsFamily(MTLGPUFamily::Apple1);
        let max_texture_size = 16384;
        let sampled = sampled_formats(&device);
        let quad_indices = device.newBufferWithLength_options(
            size_of_val(&QUAD_INDICES) + size_of_val(&OCTAGON_INDICES),
            MTLResourceOptions::StorageModeShared,
        )?;
        // SAFETY: a shared-storage buffer's bytes are CPU-visible through
        // `contents()`, it holds `QUAD_INDICES` then `OCTAGON_INDICES` exactly,
        // and no command reads it yet.
        unsafe {
            core::ptr::copy_nonoverlapping(
                QUAD_INDICES.as_ptr(),
                quad_indices.contents().as_ptr().cast::<u16>(),
                QUAD_INDICES.len(),
            );
            core::ptr::copy_nonoverlapping(
                OCTAGON_INDICES.as_ptr(),
                quad_indices
                    .contents()
                    .as_ptr()
                    .cast::<u16>()
                    .add(QUAD_INDICES.len()),
                OCTAGON_INDICES.len(),
            );
        };
        // A Metal 3 device reads an argument buffer of resource IDs written
        // straight from the CPU: texture tables.
        let bindless_texture_slots = if device.supportsFamily(MTLGPUFamily::Metal3) {
            viso_gpu_abi::TEXTURE_TABLE_SLOTS
        } else {
            0
        };
        let unified = device.hasUnifiedMemory();
        Some(Self {
            device,
            queue,
            buffers: SlotMap::new(),
            textures: SlotMap::new(),
            stale_tables: Vec::new(),
            samplers: SlotMap::new(),
            bind_groups: SlotMap::new(),
            pipelines: SlotMap::new(),
            libraries: std::collections::HashMap::new(),
            workers: None,
            computes: SlotMap::new(),
            surfaces: SlotMap::new(),
            caps: Caps {
                max_texture_size,
                presents_to_display: true,
                keeps_frames: false,
                // The device has compute; this backend exposes no dispatch
                // encoder, so nothing above it may plan one.
                compute_dispatch: true,
                bindless_texture_slots,
                indirect_draw: true,
                program_instance_align: 4,
                coverage_paths: false,
                encodes_packed: false,
                renders_half_float: true,
                texture_arrays: true,
                multiview,
                depth_2d,
                dual_source_blend: true,
                sampled,
            },
            retire_queue: RetireQueue::new(),
            current_epoch: Epoch::START,
            completed: Arc::new(AtomicU64::new(0)),
            reclaim_scratch: Vec::new(),
            surface_textures: Vec::new(),
            let_go: Vec::new(),
            library_compiles: Arc::new(AtomicU64::new(0)),
            committed: Vec::new(),
            open: RefCell::new(None),
            staging: Vec::new(),
            staging_at: Cell::new(None),
            copies: RefCell::new(Vec::new()),
            zeros: None,
            quad_indices,
            clock: Arc::new(FrameClock {
                on: AtomicBool::new(false),
                slots: Default::default(),
            }),
            clock_reported: 0,
            pass_times,
            lost: Arc::new(AtomicBool::new(false)),
            memoryless_depth: true,
            unified,
            depths_2d: Vec::new(),
            depth_ignored: None,
        })
    }

    /// Resolve a buffer handle, panicking on a stale/unknown one (an internal
    /// invariant break — a live handle always resolves in this backend).
    fn buffer(&self, id: BufferId) -> &MetalBuffer {
        self.buffers
            .get(id.into())
            .expect("buffer handle does not resolve")
    }

    /// [`buffer`](Self::buffer) for a draw of the current frame to read
    /// whole.
    fn bound(&self, id: BufferId) -> &MetalBuffer {
        self.bound_to(id, usize::MAX)
    }

    /// [`bound`](Self::bound), the draw reading only the bytes before `end`.
    fn bound_to(&self, id: BufferId, end: usize) -> &MetalBuffer {
        let buffer = self.buffer(id);
        self.reach(buffer, end);
        buffer.read_at.set(self.current_epoch.0);
        buffer.used.set(true);
        buffer
    }

    /// Note the current frame reads or writes `buffer` up to `end`.
    fn reach(&self, buffer: &MetalBuffer, end: usize) {
        let end = end.min(buffer.len);
        if buffer.read_at.get() < self.completed.load(Ordering::Acquire) {
            buffer.reach.set(end);
        } else {
            buffer.reach.set(buffer.reach.get().max(end));
        }
    }

    /// Room for `len` bytes in a staging buffer no command the GPU may run
    /// reads: the buffer and the offset, a multiple of 16, the bytes start at.
    fn staging_room(&mut self, len: usize) -> (usize, usize) {
        let epoch = self.current_epoch.0;
        let done = self.completed.load(Ordering::Acquire);
        let fits = |s: &Staging, at: usize| at + len <= s.len;
        let (staging, from) = match self.staging_at.get() {
            Some((s, at)) if fits(&self.staging[s], at) => (s, at),
            _ => {
                self.trim_staging();
                let copies = self.copies.get_mut();
                // The smallest that fits, so a small write leaves a large
                // buffer to the large write it is kept for.
                let free = (0..self.staging.len())
                    .filter(|&s| {
                        let st = &self.staging[s];
                        st.free(done) && fits(st, 0) && !copies.iter().any(|c| c.staging == s)
                    })
                    .min_by_key(|&s| self.staging[s].len);
                let s = match free {
                    Some(s) => s,
                    None => {
                        // Room for this write and as much again, up to the
                        // size kept; one larger holds its write alone, its
                        // size a power of two so a slightly larger write the
                        // next frame takes it too.
                        let size = if len > STAGING_KEEP {
                            len.next_power_of_two()
                        } else {
                            (len * 2)
                                .max(STAGING_MIN)
                                .next_power_of_two()
                                .min(STAGING_KEEP)
                        };
                        let buffer = self
                            .device
                            .newBufferWithLength_options(
                                size,
                                MTLResourceOptions::StorageModeShared,
                            )
                            .expect("failed to allocate a Metal staging buffer");
                        self.staging.push(Staging {
                            buffer,
                            len: size,
                            epoch: Cell::new(None),
                            last: Cell::new(epoch),
                        });
                        self.staging.len() - 1
                    }
                };
                (s, 0)
            }
        };
        self.staging[staging].epoch.set(Some(epoch));
        self.staging[staging].last.set(epoch);
        self.staging_at
            .set(Some((staging, (from + len).next_multiple_of(16))));
        (staging, from)
    }

    /// The `len` bytes at `from` of staging buffer `staging`, for the CPU to
    /// fill.
    fn staging_bytes(&mut self, staging: usize, from: usize, len: usize) -> &mut [u8] {
        let st = &self.staging[staging];
        debug_assert!(from + len <= st.len);
        // SAFETY: a shared-storage buffer's bytes are CPU-visible through
        // `contents()`; `from + len` lies within it (checked by
        // `staging_room`), and no command reads this region: it was free, or
        // past what this frame staged so far. The slice borrows `self`
        // mutably, so no other view of the bytes outlives it.
        unsafe {
            let base = st.buffer.contents().as_ptr().cast::<u8>();
            core::slice::from_raw_parts_mut(base.add(from), len)
        }
    }

    /// Let go of the staging buffers no command reads past what is worth
    /// keeping: each larger than [`STAGING_KEEP`] once no write staged in it
    /// for [`STAGING_LINGER`] epochs or past [`STAGING_LARGE_IDLE`] bytes,
    /// and the rest past [`STAGING_IDLE`] bytes. Nothing goes while a staged
    /// write is pending: its copy names its staging buffer by index.
    fn trim_staging(&mut self) {
        if !self.copies.get_mut().is_empty() {
            return;
        }
        let epoch = self.current_epoch.0;
        let done = self.completed.load(Ordering::Acquire);
        let (mut idle, mut large) = (0, 0);
        self.staging.retain(|s| {
            if !s.free(done) {
                return true;
            }
            if s.len > STAGING_KEEP {
                let keep = epoch.saturating_sub(s.last.get()) <= STAGING_LINGER
                    && large + s.len <= STAGING_LARGE_IDLE;
                large += if keep { s.len } else { 0 };
                return keep;
            }
            idle += s.len;
            idle <= STAGING_IDLE
        });
    }

    /// Copy `bytes` into a staging buffer and note the copy into buffer
    /// `id` at `offset`, for the next pass to encode first. A buffer a
    /// frame in flight reads is so written without waiting for the frame.
    fn stage(&mut self, id: BufferId, offset: usize, bytes: &[u8]) {
        let len = bytes.len();
        let (staging, from) = self.staging_room(len);
        self.staging_bytes(staging, from, len)
            .copy_from_slice(bytes);
        let epoch = self.current_epoch.0;
        let dst = self.buffer(id);
        self.reach(dst, offset + len);
        dst.read_at.set(epoch);
        dst.used.set(true);
        let dst = dst.buffer.clone();
        self.copies.get_mut().push(StagedCopy {
            staging,
            from,
            len,
            to: CopyTo::Buffer { id, dst, offset },
        });
    }

    /// Copy the `w × h` region at `(x, y)` that `bytes` hold, in rows
    /// `stride` bytes apart, into a staging buffer and note its copy into mip
    /// `level` of `texture`, for the next pass to encode first: behind every
    /// draw encoded before it, which keeps sampling the texels it was encoded
    /// against, and ahead of every draw after.
    fn stage_texture(
        &mut self,
        texture: Retained<ProtocolObject<dyn MTLTexture>>,
        format: TextureFormat,
        level: usize,
        (x, y, w, h): (u32, u32, u32, u32),
        stride: usize,
        bytes: &[u8],
    ) {
        let row = format.row_bytes(w);
        let rows = format.block_rows(h) as usize;
        // A blit reads rows a whole number of words apart.
        let pitch = row.next_multiple_of(4);
        let len = pitch * rows;
        let (staging, from) = self.staging_room(len);
        let dst = self.staging_bytes(staging, from, len);
        if pitch == stride {
            dst.copy_from_slice(&bytes[..len]);
        } else {
            for (r, out) in dst.chunks_exact_mut(pitch).enumerate() {
                out[..row].copy_from_slice(&bytes[r * stride..r * stride + row]);
            }
        }
        self.copies.get_mut().push(StagedCopy {
            staging,
            from,
            len,
            to: CopyTo::Texture {
                dst: texture,
                level,
                origin: MTLOrigin {
                    x: x as usize,
                    y: y as usize,
                    z: 0,
                },
                size: MTLSize {
                    width: w as usize,
                    height: h as usize,
                    depth: 1,
                },
                pitch,
            },
        });
    }

    /// Whether a write into buffer `id` now could change what the GPU reads:
    /// a staged write into it is not copied in yet, a pass not committed
    /// reads it, or the command buffer that last read it has not completed.
    fn in_use(&self, id: BufferId) -> bool {
        let buf = self.buffer(id);
        if !buf.used.get() {
            return false;
        }
        let staged =
            |c: &StagedCopy| matches!(c.to, CopyTo::Buffer { id: target, .. } if target == id);
        if self.copies.borrow().iter().any(staged) {
            return true;
        }
        let at = buf.read_at.get();
        if at < self.completed.load(Ordering::Acquire) {
            return false;
        }
        if at == self.current_epoch.0 && self.open.borrow().is_some() {
            return true;
        }
        self.committed
            .iter()
            .find(|(epoch, _)| *epoch == at)
            .is_some_and(|(_, cmd)| {
                !matches!(
                    cmd.status(),
                    MTLCommandBufferStatus::Completed | MTLCommandBufferStatus::Error
                )
            })
    }

    /// Encode the staged writes into `cmd`, ahead of whatever it encodes
    /// next.
    fn encode_copies(&self, cmd: &ProtocolObject<dyn MTLCommandBuffer>) {
        let mut copies = self.copies.borrow_mut();
        if copies.is_empty() {
            return;
        }
        let blit = cmd
            .blitCommandEncoder()
            .expect("failed to create a blit command encoder");
        // The copies run in this frame: what they read and write is in use
        // until it completes, and the next write stages afresh.
        let epoch = self.current_epoch.0;
        self.staging_at.set(None);
        for c in copies.drain(..) {
            let staging = &self.staging[c.staging];
            staging.epoch.set(Some(epoch));
            match c.to {
                CopyTo::Buffer { id, dst, offset } => {
                    if let Some(b) = self.buffers.get(id.into()) {
                        self.reach(b, offset + c.len);
                        b.read_at.set(epoch);
                    }
                    // SAFETY: both ranges lie within their buffers: the staged
                    // one by `staging_room`, the destination by
                    // `write_buffer`'s range check.
                    unsafe {
                        blit.copyFromBuffer_sourceOffset_toBuffer_destinationOffset_size(
                            &staging.buffer,
                            c.from,
                            &dst,
                            offset,
                            c.len,
                        );
                    }
                }
                CopyTo::Texture {
                    dst,
                    level,
                    origin,
                    size,
                    pitch,
                } => {
                    // SAFETY: the staged rows, `pitch` bytes apart (a
                    // multiple of the texel or block size, as is `from`),
                    // lie within the staging buffer by `staging_room`; the
                    // region lies within the level by `write_texture`'s clamp
                    // and `create_texture_mipped`'s level sizes. 0 bytes per
                    // image: a 2D texture has one.
                    unsafe {
                        blit.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                            &staging.buffer,
                            c.from,
                            pitch,
                            0,
                            size,
                            &dst,
                            0,
                            level,
                            origin,
                        );
                    }
                }
            }
        }
        blit.endEncoding();
    }

    /// Note `cmd`, just committed, as the latest of the current frame's.
    /// The epoch `completed` names stays: its present has finished, but work
    /// committed after the present in the same epoch, between frames, may not.
    fn committed(&mut self, cmd: Retained<ProtocolObject<dyn MTLCommandBuffer>>) {
        let epoch = self.current_epoch.0;
        let done = self.completed.load(Ordering::Acquire);
        self.committed.retain(|(at, _)| *at >= done && *at != epoch);
        self.committed.push((epoch, cmd));
    }

    /// Wait until the GPU has finished the frame of `epoch`, when it may not
    /// have: a frame still in flight reads the buffers it bound.
    fn finish(&mut self, epoch: u64) {
        // Strictly below: work committed before the first frame opened shares
        // epoch 0 with "nothing finished yet".
        if epoch < self.completed.load(Ordering::Acquire) {
            return;
        }
        if epoch == self.current_epoch.0 {
            self.submit_open();
        }
        if let Some((_, cmd)) = self.committed.iter().find(|(at, _)| *at == epoch) {
            cmd.waitUntilCompleted();
        }
    }

    /// The command buffer the current frame encodes into, opened on first use.
    fn frame_cmd(&self) -> Retained<ProtocolObject<dyn MTLCommandBuffer>> {
        let mut open = self.open.borrow_mut();
        if let Some(cmd) = &*open {
            self.encode_copies(cmd);
            return cmd.clone();
        }
        let cmd = self
            .queue
            .commandBuffer()
            .expect("failed to create a command buffer");
        if self.clock.on.load(Ordering::Relaxed) {
            let clock = Arc::clone(&self.clock);
            let epoch = self.current_epoch.0;
            let handler = RcBlock::new(move |cb: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                // SAFETY: Metal hands the handler the command buffer it
                // completed, live for the call.
                let cb = unsafe { cb.as_ref() };
                let nanos = |seconds: f64| (seconds * 1e9) as u64;
                let (start, end) = (nanos(cb.GPUStartTime()), nanos(cb.GPUEndTime()));
                let slot = clock.slot(epoch);
                if end > start && slot.epoch.load(Ordering::Acquire) == epoch {
                    slot.start.fetch_min(start, Ordering::Relaxed);
                    slot.end.fetch_max(end, Ordering::Release);
                }
            });
            // SAFETY: as for the present handler: a valid block of the
            // handler's signature, copied by Metal and invoked at most once;
            // it captures only an `Arc` of atomics, which is `Send`.
            unsafe {
                cmd.addCompletedHandler(RcBlock::as_ptr(&handler));
            }
        }
        self.encode_copies(&cmd);
        *open = Some(cmd.clone());
        cmd
    }

    /// What a timed pass is called: its first draw's pipeline and the size
    /// it draws at.
    fn pass_name(&self, pass: &RenderPass, commands: &[DrawCommand]) -> String {
        let label = commands
            .first()
            .and_then(|c| self.pipelines.get(c.pipeline.into()))
            .map_or("clear", |p| &p.label);
        let size = match pass.target {
            RenderTarget::Surface(frame) => {
                let s = self.surface(frame.surface);
                (s.width, s.height)
            }
            RenderTarget::Texture(id) | RenderTarget::Views(id) => {
                let t = &self.texture(id).texture;
                (t.width() as u32, t.height() as u32)
            }
        };
        format!("{label} {}x{}", size.0, size.1)
    }

    /// Commit the frame's open command buffer, when its passes have not
    /// gone with a present.
    fn submit_open(&mut self) {
        if let Some(cmd) = self.open.get_mut().take() {
            cmd.commit();
            self.committed(cmd);
        }
    }

    /// Clear `texture`, a fresh render target, to transparent black ahead of
    /// whatever the frame encodes next: a target reads zero until drawn, as
    /// on every backend.
    fn clear_target(&self, texture: &ProtocolObject<dyn MTLTexture>) {
        if self.is_lost() {
            return;
        }
        autoreleasepool(|_| {
            let rpd = MTLRenderPassDescriptor::renderPassDescriptor();
            // SAFETY: a render pass descriptor always has color attachment 0.
            let attach = unsafe { rpd.colorAttachments().objectAtIndexedSubscript(0) };
            attach.setTexture(Some(texture));
            attach.setLoadAction(MTLLoadAction::Clear);
            attach.setClearColor(MTLClearColor {
                red: 0.0,
                green: 0.0,
                blue: 0.0,
                alpha: 0.0,
            });
            attach.setStoreAction(MTLStoreAction::Store);
            let cmd = self.frame_cmd();
            cmd.renderCommandEncoderWithDescriptor(&rpd)
                .expect("failed to create a render command encoder")
                .endEncoding();
        });
    }

    /// Zero mip `level` of `texture`, `w × h` texels of `format`, ahead of
    /// whatever the frame encodes next: a sampled texture reads zero until
    /// written, as on every backend. Copies a strip of rows at a time out of
    /// [`ZEROS`] zero bytes.
    fn zero_level(
        &mut self,
        texture: &ProtocolObject<dyn MTLTexture>,
        format: TextureFormat,
        level: usize,
        (w, h): (u32, u32),
    ) {
        if self.is_lost() || w == 0 || h == 0 {
            return;
        }
        if texture.storageMode() == MTLStorageMode::Shared {
            // Nothing reads a fresh texture: zeroed in place, a strip of
            // rows at a time.
            let row = format.row_bytes(w);
            let (rows, block) = (format.block_rows(h), format.block().height);
            let strip = (ZEROS / row).clamp(1, rows as usize) as u32;
            let zeros = vec![0u8; row * strip as usize];
            let mut at = 0;
            while at < rows {
                let n = strip.min(rows - at);
                let y = at * block;
                write_in_place(
                    texture,
                    level,
                    (0, y, w, (n * block).min(h - y)),
                    row,
                    &zeros,
                );
                at += n;
            }
            return;
        }
        let device = &self.device;
        let zeros = self.zeros.get_or_insert_with(|| {
            let zeros = device
                .newBufferWithLength_options(ZEROS, MTLResourceOptions::StorageModeShared)
                .expect("failed to allocate a Metal buffer");
            // SAFETY: a shared-storage buffer's `ZEROS` bytes are CPU-visible
            // through `contents()`, and no command reads the new buffer yet.
            unsafe { core::ptr::write_bytes(zeros.contents().as_ptr().cast::<u8>(), 0, ZEROS) };
            zeros
        });
        let zeros = zeros.clone();
        // A blit reads rows a whole number of words apart.
        let pitch = format.row_bytes(w).next_multiple_of(4);
        let (rows, block) = (format.block_rows(h), format.block().height);
        let strip = (ZEROS / pitch).max(1) as u32;
        autoreleasepool(|_| {
            let cmd = self.frame_cmd();
            let blit = cmd
                .blitCommandEncoder()
                .expect("failed to create a blit command encoder");
            let mut row = 0;
            while row < rows {
                let n = strip.min(rows - row);
                let y = row * block;
                // SAFETY: `n` rows `pitch` bytes apart lie within the `ZEROS`
                // bytes (`strip` of them fit, and two of the widest row do);
                // the region lies within the level, its last strip cut at the
                // level's edge.
                unsafe {
                    blit.copyFromBuffer_sourceOffset_sourceBytesPerRow_sourceBytesPerImage_sourceSize_toTexture_destinationSlice_destinationLevel_destinationOrigin(
                        &zeros,
                        0,
                        pitch,
                        0,
                        MTLSize {
                            width: w as usize,
                            height: (n * block).min(h - y) as usize,
                            depth: 1,
                        },
                        texture,
                        0,
                        level,
                        MTLOrigin {
                            x: 0,
                            y: y as usize,
                            z: 0,
                        },
                    );
                }
                row += n;
            }
            blit.endEncoding();
        });
    }

    /// Lets go of the IOSurfaces no frame in flight samples any more.
    fn let_go_completed(&mut self) {
        let completed = Epoch(self.completed.load(Ordering::Acquire));
        self.let_go.retain(|(epoch, _)| *epoch > completed);
    }

    /// The IOSurface `image` names, retained, and a texture sampling it as
    /// sRGB-encoded BGRA, or as half floats for a surface of them: the one
    /// made for it lately, else a new one.
    fn surface_texture(&mut self, image: &ExternalImage) -> Option<SurfaceTexture> {
        let ExternalImage::IoSurface {
            surface,
            width,
            height,
        } = *image
        else {
            return None;
        };
        let surface = NonNull::new(surface.cast::<IOSurfaceRef>())?;
        // SAFETY: the image names a live IOSurface, as its producer
        // promises while it is handed over; retaining it keeps it alive.
        let surface = unsafe { CFRetained::retain(surface) };
        let at = self
            .surface_textures
            .iter()
            .position(|(s, _)| CFRetained::as_ptr(s) == CFRetained::as_ptr(&surface));
        if let Some(at) = at {
            let entry = self.surface_textures.remove(at);
            let texture = entry.1.clone();
            self.surface_textures.push(entry);
            if (texture.width(), texture.height()) == (width as usize, height as usize) {
                return Some((surface, texture));
            }
            self.surface_textures.pop();
        }
        // Half floats ('RGhA') hold linear light past sRGB, an HDR video's;
        // anything else is sRGB-encoded BGRA.
        let format = if surface.pixel_format() == 0x5247_6841 {
            MTLPixelFormat::RGBA16Float
        } else {
            MTLPixelFormat::BGRA8Unorm_sRGB
        };
        let td = MTLTextureDescriptor::new();
        td.setTextureType(objc2_metal::MTLTextureType::Type2D);
        td.setPixelFormat(format);
        td.setUsage(MTLTextureUsage::ShaderRead);
        td.setStorageMode(if self.device.hasUnifiedMemory() {
            objc2_metal::MTLStorageMode::Shared
        } else {
            objc2_metal::MTLStorageMode::Managed
        });
        // SAFETY: positive dimensions, the surface's own, and one mip level
        // on a fresh descriptor; plane 0 is the one plane of a BGRA surface.
        let texture = unsafe {
            td.setWidth(width as usize);
            td.setHeight(height as usize);
            td.setMipmapLevelCount(1);
            self.device
                .newTextureWithDescriptor_iosurface_plane(&td, &surface, 0)?
        };
        if self.surface_textures.len() == SURFACE_TEXTURES {
            self.surface_textures.remove(0);
        }
        self.surface_textures
            .push((surface.clone(), texture.clone()));
        Some((surface, texture))
    }

    /// Resolve a texture handle (see [`buffer`](Self::buffer) for the panic).
    fn texture(&self, id: TextureId) -> &MetalTexture {
        self.textures
            .get(id.into())
            .expect("texture handle does not resolve")
    }

    /// A 2D texture as `desc` describes, its texels not yet defined. It lives
    /// in GPU memory alone: the CPU writes it by blit from a staging buffer
    /// and reads it back by blit into a shared one, which keeps a render
    /// target's lossless compression on Apple GPUs and is the storage a
    /// discrete GPU permits. Sampled in the shaders; a render target also
    /// gets render usage.
    fn new_texture(&self, desc: &TextureDesc) -> Retained<ProtocolObject<dyn MTLTexture>> {
        let td = MTLTextureDescriptor::new();
        td.setTextureType(objc2_metal::MTLTextureType::Type2D);
        td.setPixelFormat(pixel_format(desc.format));
        // A pass's depth is transient, so on a tile GPU it is memoryless: it
        // exists in tile memory only, for the pass.
        let depth = desc.format == TextureFormat::Depth32Float;
        let memoryless = depth
            && desc.render_target
            && self.memoryless_depth
            && self.device.supportsFamily(MTLGPUFamily::Apple1);
        td.setStorageMode(if memoryless {
            objc2_metal::MTLStorageMode::Memoryless
        } else if desc.render_target {
            objc2_metal::MTLStorageMode::Private
        } else {
            self.sampled_storage()
        });
        let mut usage = if memoryless {
            MTLTextureUsage::empty()
        } else {
            MTLTextureUsage::ShaderRead
        };
        if desc.render_target {
            usage |= MTLTextureUsage::RenderTarget;
        }
        td.setUsage(usage);
        // SAFETY: setting positive, in-range dimensions and a single mip level on
        // a freshly-created descriptor upholds `MTLTextureDescriptor`'s invariants.
        unsafe {
            td.setWidth(desc.width as usize);
            td.setHeight(desc.height as usize);
            td.setMipmapLevelCount(1);
        }
        self.device
            .newTextureWithDescriptor(&td)
            .expect("failed to create a Metal texture")
    }

    /// Where a texture only sampled lives: in memory the CPU shares where
    /// the device's is the CPU's, so a write no command can read goes in
    /// place; in the GPU's alone elsewhere.
    fn sampled_storage(&self) -> MTLStorageMode {
        if self.unified {
            MTLStorageMode::Shared
        } else {
            MTLStorageMode::Private
        }
    }

    /// Whether no command can read a texture now: no pass is encoded and
    /// not committed, no staged write waits, and every command buffer
    /// committed has completed.
    fn reads_nothing(&self) -> bool {
        self.open.borrow().is_none()
            && self.copies.borrow().is_empty()
            && self.committed.iter().all(|(_, cmd)| {
                matches!(
                    cmd.status(),
                    MTLCommandBufferStatus::Completed | MTLCommandBufferStatus::Error
                )
            })
    }

    /// Resolve a sampler handle (see [`buffer`](Self::buffer)).
    fn sampler(&self, id: SamplerId) -> &MetalSampler {
        self.samplers
            .get(id.into())
            .expect("sampler handle does not resolve")
    }

    /// Resolve a pipeline handle (see [`buffer`](Self::buffer)).
    fn pipeline(&self, id: PipelineId) -> &MetalPipeline {
        self.pipelines
            .get(id.into())
            .expect("pipeline handle does not resolve")
    }

    /// Resolve a bind-group handle (see [`buffer`](Self::buffer)).
    fn bind_group(&self, id: BindGroupId) -> &MetalBindGroup {
        self.bind_groups
            .get(id.into())
            .expect("bind group handle does not resolve")
    }

    /// Resolve a surface handle for shared access (see [`buffer`](Self::buffer)).
    fn surface(&self, id: SurfaceId) -> &MetalSurface {
        self.surfaces
            .get(id.into())
            .expect("surface handle does not resolve")
    }

    /// Resolve a surface handle for mutation (see [`buffer`](Self::buffer)).
    fn surface_mut(&mut self, id: SurfaceId) -> &mut MetalSurface {
        self.surfaces
            .get_mut(id.into())
            .expect("surface handle does not resolve")
    }

    /// Number of resources parked in the retire queue awaiting GPU completion.
    /// The queue drains as frames finish; a bounded value across steady-state
    /// frames is the memory contract deferred destruction exists to keep.
    pub fn retired_count(&self) -> usize {
        self.retire_queue.len()
    }

    /// How many times MSL has been asked to compile into a `MTLLibrary` since
    /// this backend was created. The standard pipelines account for one each
    /// at device init; a steady-state frame adds none. Instrumentation for
    /// the no-runtime-compile test — not a hot-path value.
    pub fn library_compiles(&self) -> u64 {
        self.library_compiles.load(Ordering::Relaxed)
    }

    /// Free the storage slots of resources whose parking epoch the GPU has
    /// finished. Reads the shared completion counter into a [`Fence`], drains
    /// every entry at or below it, and removes each from its `SlotMap` — which
    /// bumps the slot's generation so any surviving handle now resolves to
    /// nothing rather than to whatever later reuses the slot.
    fn reclaim_completed(&mut self) {
        let fence = Fence::at(Epoch(self.completed.load(Ordering::Acquire)));
        self.reclaim_scratch.clear();
        self.retire_queue
            .drain_completed(fence, &mut self.reclaim_scratch);
        self.let_go_completed();
        for entry in self.reclaim_scratch.drain(..) {
            match entry.kind {
                ResourceKind::Buffer => {
                    self.buffers.remove(entry.id);
                }
                ResourceKind::Texture => {
                    self.textures.remove(entry.id);
                }
                ResourceKind::Sampler => {
                    self.samplers.remove(entry.id);
                }
                ResourceKind::Pipeline => {
                    self.pipelines.remove(entry.id);
                }
                ResourceKind::BindGroup => {
                    self.bind_groups.remove(entry.id);
                }
            }
        }
    }
}

/// CoreGraphics' opaque color space, which a `CGColorSpaceRef` points at.
#[repr(C)]
#[allow(dead_code, reason = "opaque: only pointed at, never made")]
struct CGColorSpace {
    _opaque: [u8; 0],
}

// SAFETY: a `CGColorSpaceRef` is a pointer to the C struct `CGColorSpace`,
// which the Objective-C runtime encodes `^{CGColorSpace=}`, as the layer's
// `setColorspace:` declares its argument.
unsafe impl objc2::encode::RefEncode for CGColorSpace {
    const ENCODING_REF: objc2::encode::Encoding =
        objc2::encode::Encoding::Pointer(&objc2::encode::Encoding::Struct("CGColorSpace", &[]));
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    static kCGColorSpaceSRGB: *const c_void;
    static kCGColorSpaceExtendedLinearSRGB: *const c_void;
    fn CGColorSpaceCreateWithName(name: *const c_void) -> *mut CGColorSpace;
    fn CGColorSpaceRelease(space: *mut CGColorSpace);
}

/// Tag the frames of `layer` as what its drawables hold: sRGB for
/// `BGRA8Unorm_sRGB`, extended linear sRGB for `RGBA16Float`, its values past
/// `[0, 1]` the colors outside sRGB and the light past SDR white. The
/// compositor then converts them to the display's color space rather than
/// showing their values in it unconverted, too saturated on a wide-gamut
/// display; an extended layer also asks for the display's headroom.
fn tag(layer: &CAMetalLayer, space: crate::ColorSpace) {
    let extended = space == crate::ColorSpace::ExtendedLinearSrgb;
    // SAFETY: both names are CoreGraphics' names of color spaces it always
    // has; the space is created at +1 and released once the layer, which
    // retains what it is given, holds it. `wantsExtendedDynamicRangeContent`
    // is a `BOOL` property of `CAMetalLayer` (macOS 10.11, iOS 16), asked
    // after `respondsToSelector:`.
    unsafe {
        let name = if extended {
            kCGColorSpaceExtendedLinearSRGB
        } else {
            kCGColorSpaceSRGB
        };
        let space = CGColorSpaceCreateWithName(name);
        if space.is_null() {
            return;
        }
        let _: () = msg_send![layer, setColorspace: space.cast_const()];
        CGColorSpaceRelease(space);
        let wants = objc2::sel!(setWantsExtendedDynamicRangeContent:);
        let responds: bool = msg_send![layer, respondsToSelector: wants];
        if responds {
            let _: () = msg_send![layer, setWantsExtendedDynamicRangeContent: extended];
        }
    }
}

/// How far past SDR white the screen showing `view` can light a pixel now:
/// `maximumExtendedDynamicRangeColorComponentValue` on macOS,
/// `currentEDRHeadroom` on iOS 16 and later, `1.0` off screen or before.
/// Either reads `1.0` until the screen shows light past SDR white, and
/// rises a moment after; drawing into `1.0` would never show any, so until
/// it rises the screen's potential headroom stands in
/// (`maximumPotentialExtendedDynamicRangeColorComponentValue`,
/// `potentialEDRHeadroom`), what it reaches at most.
fn headroom(view: *mut c_void) -> f32 {
    #[cfg(target_os = "macos")]
    let (now, potential) = (
        objc2::sel!(maximumExtendedDynamicRangeColorComponentValue),
        objc2::sel!(maximumPotentialExtendedDynamicRangeColorComponentValue),
    );
    #[cfg(not(target_os = "macos"))]
    let (now, potential) = (
        objc2::sel!(currentEDRHeadroom),
        objc2::sel!(potentialEDRHeadroom),
    );
    // SAFETY: `view` is the live content view the surface was made on (an
    // `NSView` or a `UIView`); `window` and `screen` are properties of the
    // view and of its window, each checked for nil, and each headroom getter
    // is a `CGFloat` property of the screen, sent after `respondsToSelector:`.
    unsafe {
        let view = &*(view as *const AnyObject);
        let window: *mut AnyObject = msg_send![view, window];
        if window.is_null() {
            return 1.0;
        }
        let screen: *mut AnyObject = msg_send![&*window, screen];
        if screen.is_null() {
            return 1.0;
        }
        let screen = &*screen;
        let responds: bool = msg_send![screen, respondsToSelector: now];
        if !responds {
            return 1.0;
        }
        #[cfg(target_os = "macos")]
        let current: f64 = msg_send![screen, maximumExtendedDynamicRangeColorComponentValue];
        #[cfg(not(target_os = "macos"))]
        let current: f64 = msg_send![screen, currentEDRHeadroom];
        if current > 1.0 {
            return current as f32;
        }
        let responds: bool = msg_send![screen, respondsToSelector: potential];
        if !responds {
            return 1.0;
        }
        #[cfg(target_os = "macos")]
        let value: f64 = msg_send![
            screen,
            maximumPotentialExtendedDynamicRangeColorComponentValue
        ];
        #[cfg(not(target_os = "macos"))]
        let value: f64 = msg_send![screen, potentialEDRHeadroom];
        (value as f32).max(1.0)
    }
}

/// Write the `w × h` region at `(x, y)` of mip `level` of `texture`, a
/// shared texture no command reads, from `bytes`, its rows `stride` bytes
/// apart: on the CPU, before this returns.
fn write_in_place(
    texture: &ProtocolObject<dyn MTLTexture>,
    level: usize,
    (x, y, w, h): (u32, u32, u32, u32),
    stride: usize,
    bytes: &[u8],
) {
    let region = MTLRegion {
        origin: MTLOrigin {
            x: x as usize,
            y: y as usize,
            z: 0,
        },
        size: MTLSize {
            width: w as usize,
            height: h as usize,
            depth: 1,
        },
    };
    // SAFETY: the region lies within the level (its callers cut it at the
    // texture's edge), and `bytes`, live for the call, holds its rows of
    // texels or blocks `stride` bytes apart, which the copy reads before it
    // returns; no command reads the shared texture meanwhile.
    unsafe {
        texture.replaceRegion_mipmapLevel_withBytes_bytesPerRow(
            region,
            level,
            NonNull::from(bytes).cast(),
            stride,
        );
    }
}

/// Keep the layer's point-space frame and pixel-space drawable synchronized.
///
/// `NSView::bounds` is expressed in logical points while the drawable uses
/// physical pixels. The view's backing conversion supplies the scale Core
/// Animation needs when it composites the drawable into the content area.
///
/// `width`/`height` are the target drawable size in **physical pixels**. Returns
/// `true` if the drawable size or the backing scale actually changed from what
/// the layer already carries — the caller uses that to skip redundant work
/// (resetting an unchanged `drawableSize` restarts the drawable pool for no
/// reason). The layer frame follows the view bounds on every call, since the
/// view may have moved without its pixel size changing.
///
/// # Safety
///
/// `view` must be the live NSView (macOS) or UIView (iOS) that hosts `layer`,
/// and this must run on its main thread.
unsafe fn configure_layer_geometry(
    layer: &CAMetalLayer,
    view: &AnyObject,
    width: u32,
    height: u32,
) -> bool {
    // SAFETY: the caller guarantees `view` is a live NSView.
    let bounds: CGRect = unsafe { msg_send![view, bounds] };
    // A hosted sublayer animates frame changes implicitly; the surface must
    // snap to the view's new bounds with the frame drawn for them.
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    layer.setFrame(bounds);
    CATransaction::commit();

    #[cfg(target_os = "macos")]
    let scale = {
        // SAFETY: the caller guarantees `view` is a live NSView.
        let backing_unit: CGSize = unsafe {
            msg_send![
                view,
                convertSizeToBacking: CGSize {
                    width: 1.0,
                    height: 1.0,
                }
            ]
        };
        backing_unit.width.max(backing_unit.height).max(1.0)
    };
    #[cfg(not(target_os = "macos"))]
    let scale = {
        // SAFETY: the caller guarantees `view` is a live UIView;
        // `contentScaleFactor` is a UIView property.
        let factor: f64 = unsafe { msg_send![view, contentScaleFactor] };
        factor.max(1.0)
    };
    let target = CGSize {
        width: width as f64,
        height: height as f64,
    };

    // Only touch the pixel-space geometry when it genuinely differs: each
    // `setDrawableSize`/`setContentsScale` invalidates and rebuilds the drawable
    // pool, so re-setting an unchanged value costs a needless reallocation.
    let current = layer.drawableSize();
    let size_changed = current.width != target.width || current.height != target.height;
    let scale_changed = layer.contentsScale() != scale;
    if scale_changed {
        layer.setContentsScale(scale);
    }
    if size_changed {
        layer.setDrawableSize(target);
    }
    size_changed || scale_changed
}

impl GpuBackend for MetalBackend {
    const SHADER_LANG: ShaderLang = ShaderLang::Msl;
    const TIMES_FRAMES: bool = true;

    type Compiler = MetalCompiler;

    fn program_compiler(&self) -> MetalCompiler {
        MetalCompiler {
            device: self.device.clone(),
            library_compiles: Arc::clone(&self.library_compiles),
            depth_2d: self.caps.depth_2d,
        }
    }

    fn install_program(&mut self, program: MetalProgram) -> PipelineId {
        self.pipelines
            .insert(MetalPipeline {
                state: PipelineState::Ready(program.state),
                builtin: BuiltinShader::Quad,
                label: program.label,
                vertex_slots: if program.vertex_textures { u32::MAX } else { 0 },
                depth: None,
                cull: CullMode::None,
                stride: None,
                octagon: false,
            })
            .into()
    }

    fn create_buffer(&mut self, desc: &BufferDesc) -> BufferId {
        // Shared storage: CPU-visible, coherent on UMA — no `didModifyRange:`.
        let len = desc.size.max(1);
        let buffer = self
            .device
            .newBufferWithLength_options(len, MTLResourceOptions::StorageModeShared)
            .expect("failed to allocate a Metal buffer");
        self.buffers
            .insert(MetalBuffer {
                buffer,
                len,
                read_at: Cell::new(0),
                used: Cell::new(false),
                reach: Cell::new(0),
            })
            .into()
    }

    fn create_texture(&mut self, desc: &TextureDesc) -> TextureId {
        let texture = self.new_texture(desc);
        if desc.format != TextureFormat::Depth32Float {
            if desc.render_target {
                self.clear_target(&texture);
            } else {
                self.zero_level(&texture, desc.format, 0, (desc.width, desc.height));
            }
        }
        self.textures
            .insert(MetalTexture {
                texture,
                format: desc.format,
                external: None,
                layers: Vec::new(),
            })
            .into()
    }

    fn create_texture_array(&mut self, desc: &TextureDesc, layers: u32) -> TextureId {
        let td = MTLTextureDescriptor::new();
        td.setTextureType(objc2_metal::MTLTextureType::Type2DArray);
        td.setPixelFormat(pixel_format(desc.format));
        td.setStorageMode(objc2_metal::MTLStorageMode::Private);
        let mut usage = MTLTextureUsage::ShaderRead;
        if desc.render_target {
            usage |= MTLTextureUsage::RenderTarget;
        }
        td.setUsage(usage);
        // SAFETY: positive, in-range dimensions, one level and at least one
        // slice on a freshly-created descriptor.
        unsafe {
            td.setWidth(desc.width.max(1) as usize);
            td.setHeight(desc.height.max(1) as usize);
            td.setMipmapLevelCount(1);
            td.setArrayLength(layers.max(1) as usize);
        }
        let texture = self
            .device
            .newTextureWithDescriptor(&td)
            .expect("failed to create a Metal texture array");
        let layers = (0..layers.max(1) as usize)
            .map(|k| {
                // SAFETY: level 0 and slice `k` lie within the array, viewed
                // in its own format as a 2D texture.
                let view = unsafe {
                    texture.newTextureViewWithPixelFormat_textureType_levels_slices(
                        pixel_format(desc.format),
                        objc2_metal::MTLTextureType::Type2D,
                        objc2_foundation::NSRange::new(0, 1),
                        objc2_foundation::NSRange::new(k, 1),
                    )
                }
                .expect("failed to view a Metal texture array's layer");
                self.textures
                    .insert(MetalTexture {
                        texture: view,
                        format: desc.format,
                        external: None,
                        layers: Vec::new(),
                    })
                    .into()
            })
            .collect();
        self.textures
            .insert(MetalTexture {
                texture,
                format: desc.format,
                external: None,
                layers,
            })
            .into()
    }

    fn texture_layer(&mut self, array: TextureId, layer: u32) -> TextureId {
        self.texture(array).layers[layer as usize]
    }

    fn create_texture_static(&mut self, desc: &TextureDesc, texels: &'static [u8]) -> TextureId {
        self.create_texture_filled(desc, texels)
    }

    fn create_texture_filled(&mut self, desc: &TextureDesc, texels: &[u8]) -> TextureId {
        // Every texel is written: nothing to clear first. A shared texture
        // is fresh, so nothing reads it yet.
        let texture = self.new_texture(desc);
        if texture.storageMode() == MTLStorageMode::Shared {
            let row = desc.format.row_bytes(desc.width);
            let rect = (0, 0, desc.width, desc.height);
            write_in_place(&texture, 0, rect, row, texels);
        }
        let shared = texture.storageMode() == MTLStorageMode::Shared;
        let id: TextureId = self
            .textures
            .insert(MetalTexture {
                texture,
                format: desc.format,
                external: None,
                layers: Vec::new(),
            })
            .into();
        if !shared {
            self.write_texture(id, 0, 0, desc.width, desc.height, texels);
        }
        id
    }

    fn create_texture_mipped(&mut self, desc: &TextureDesc, levels: &[&[u8]]) -> TextureId {
        let td = MTLTextureDescriptor::new();
        td.setTextureType(objc2_metal::MTLTextureType::Type2D);
        td.setPixelFormat(pixel_format(desc.format));
        // Written once, fresh: in place where shared, else each level
        // blitted in from a staging buffer.
        td.setStorageMode(self.sampled_storage());
        td.setUsage(MTLTextureUsage::ShaderRead);
        let count = levels.len().max(1);
        // SAFETY: positive dimensions and a level count no larger than the
        // chain's (the caller halves each level down from the base) on a
        // freshly-created descriptor.
        unsafe {
            td.setWidth(desc.width.max(1) as usize);
            td.setHeight(desc.height.max(1) as usize);
            td.setMipmapLevelCount(count);
        }
        let texture = self
            .device
            .newTextureWithDescriptor(&td)
            .expect("failed to create a Metal texture");
        let (mut w, mut h) = (desc.width.max(1), desc.height.max(1));
        // Levels from the first one short of its bytes on read zero.
        let mut whole = true;
        for k in 0..count {
            if k > 0 {
                (w, h) = ((w / 2).max(1), (h / 2).max(1));
            }
            let row = desc.format.row_bytes(w);
            match levels.get(k) {
                Some(bytes) if whole && bytes.len() >= desc.format.data_size(w, h) => {
                    if texture.storageMode() == MTLStorageMode::Shared {
                        write_in_place(&texture, k, (0, 0, w, h), row, bytes);
                    } else {
                        let texture = texture.clone();
                        self.stage_texture(texture, desc.format, k, (0, 0, w, h), row, bytes);
                    }
                }
                _ => {
                    whole = false;
                    self.zero_level(&texture, desc.format, k, (w, h));
                }
            }
        }
        self.textures
            .insert(MetalTexture {
                texture,
                format: desc.format,
                external: None,
                layers: Vec::new(),
            })
            .into()
    }

    fn import_external(&mut self, image: &ExternalImage) -> Option<TextureId> {
        self.let_go_completed();
        let (surface, texture) = self.surface_texture(image)?;
        Some(
            self.textures
                .insert(MetalTexture {
                    texture,
                    format: TextureFormat::Bgra8UnormSrgb,
                    external: Some(Adopted::new(surface)),
                    layers: Vec::new(),
                })
                .into(),
        )
    }

    fn adopt_external(&mut self, id: TextureId, image: &ExternalImage) -> bool {
        self.let_go_completed();
        let (width, height) = image.size();
        let Some(slot) = self.textures.get(id.into()) else {
            return false;
        };
        let Some(Adopted(current)) = &slot.external else {
            return false;
        };
        if (slot.texture.width(), slot.texture.height()) != (width as usize, height as usize) {
            return false;
        }
        let ExternalImage::IoSurface { surface, .. } = *image else {
            return false;
        };
        if std::ptr::eq(CFRetained::as_ptr(current).as_ptr(), surface.cast()) {
            return true;
        }
        let Some((surface, texture)) = self.surface_texture(image) else {
            return false;
        };
        let epoch = self.current_epoch;
        let Some(slot) = self.textures.get_mut(id.into()) else {
            return false;
        };
        slot.texture = texture;
        if let Some(old) = slot.external.replace(Adopted::new(surface)) {
            self.let_go.push((epoch, old));
        }
        true
    }

    fn create_sampler(&mut self, desc: &SamplerDesc) -> SamplerId {
        let sd = MTLSamplerDescriptor::new();
        // Min/mag texel filter, plus the mip filter for the trilinear variant.
        let (filter, mip) = match desc.filter {
            FilterMode::Nearest => (
                MTLSamplerMinMagFilter::Nearest,
                MTLSamplerMipFilter::NotMipmapped,
            ),
            FilterMode::Linear => (
                MTLSamplerMinMagFilter::Linear,
                MTLSamplerMipFilter::NotMipmapped,
            ),
            FilterMode::MipmapLinear => {
                (MTLSamplerMinMagFilter::Linear, MTLSamplerMipFilter::Linear)
            }
        };
        sd.setMinFilter(filter);
        sd.setMagFilter(filter);
        sd.setMipFilter(mip);
        let address = match desc.address {
            AddressMode::ClampToEdge => MTLSamplerAddressMode::ClampToEdge,
            AddressMode::Repeat => MTLSamplerAddressMode::Repeat,
            AddressMode::Mirror => MTLSamplerAddressMode::MirrorRepeat,
        };
        sd.setSAddressMode(address);
        sd.setTAddressMode(address);

        let state = self
            .device
            .newSamplerStateWithDescriptor(&sd)
            .expect("failed to create a Metal sampler state");
        self.samplers.insert(MetalSampler { state }).into()
    }

    fn create_pipeline(
        &mut self,
        desc: &PipelineDesc,
        layout: &InstanceLayout,
    ) -> Result<PipelineId, crate::instance::LayoutError> {
        // Registration-time layout check, identical to the headless path.
        layout.validate_against(&desc.instance_schema)?;

        let ShaderCode::Msl(msl) = desc.code else {
            panic!("the Metal backend compiles MSL, got {:?}", desc.code.lang());
        };
        // A program's pipelines (its targets' formats, blends, depths)
        // share its library: compiled once, the first time.
        let library = Arc::clone(self.libraries.entry(msl).or_insert_with(|| {
            self.library_compiles.fetch_add(1, Ordering::Relaxed);
            Arc::new(LibrarySlot {
                msl,
                library: OnceLock::new(),
            })
        }));
        // Built off this thread: device init asks for every standard
        // pipeline, and a frame waits only for those it draws with.
        let build = Arc::new(PipelineBuild {
            device: self.device.clone(),
            library,
            label: desc.label,
            entries: (desc.vertex_entry, desc.fragment_entry),
            color_format: desc.color_format,
            depth_format: desc.depth.map(|depth| depth.format).or((self.caps.depth_2d
                && desc.variant & MULTIVIEW_VARIANT == 0)
                .then_some(TextureFormat::Depth32Float)),
            blend: desc.blend,
            views: if desc.variant & MULTIVIEW_VARIANT != 0 {
                2
            } else {
                1
            },
            state: OnceLock::new(),
        });
        self.workers
            .get_or_insert_with(|| PipelineWorkers::new("viso-metal-pipelines"))
            .start(&build);
        let depth = desc.depth.map(|depth| {
            let dd = MTLDepthStencilDescriptor::new();
            dd.setDepthCompareFunction(compare_function(depth.compare));
            dd.setDepthWriteEnabled(depth.write);
            self.device
                .newDepthStencilStateWithDescriptor(&dd)
                .expect("failed to create a Metal depth-stencil state")
        });

        Ok(self
            .pipelines
            .insert(MetalPipeline {
                state: PipelineState::Building(build),
                builtin: desc.builtin,
                label: desc.label.into(),
                vertex_slots: vertex_slots(msl, desc.vertex_entry),
                depth,
                cull: desc.cull,
                stride: Some(layout.stride),
                octagon: desc.variant & OCTAGON_VARIANT != 0,
            })
            .into())
    }

    fn create_bind_group(&mut self, desc: &BindGroupDesc) -> BindGroupId {
        self.bind_groups
            .insert(MetalBindGroup {
                bindings: desc.bindings.clone(),
                table: None,
            })
            .into()
    }

    fn create_texture_table(&mut self, sampler: SamplerId) -> Option<BindGroupId> {
        if self.caps.bindless_texture_slots == 0 {
            return None;
        }
        let slots = viso_gpu_abi::TEXTURE_TABLE_SLOTS as usize;
        let buffer = self.device.newBufferWithLength_options(
            slots * core::mem::size_of::<MTLResourceID>(),
            MTLResourceOptions::StorageModeShared,
        )?;
        Some(
            self.bind_groups
                .insert(MetalBindGroup {
                    bindings: vec![Binding::Sampler(sampler)],
                    table: Some(MetalTable {
                        buffer,
                        textures: vec![None; slots],
                        resident: Vec::new(),
                        stale: false,
                    }),
                })
                .into(),
        )
    }

    fn set_table_texture(&mut self, table: BindGroupId, slot: u32, texture: Option<TextureId>) {
        let texture = texture.map(|t| self.texture(t).texture.clone());
        let group = self
            .bind_groups
            .get_mut(table.into())
            .expect("bind group handle does not resolve");
        let t = group.table.as_mut().expect("a texture table");
        let slot = slot as usize;
        assert!(slot < t.textures.len(), "table entry {slot} out of range");
        if let Some(texture) = &texture {
            let id = texture.gpuResourceID();
            // SAFETY: the buffer is shared storage of one `MTLResourceID` an
            // entry and `slot` is one of them; the caller changes only an entry
            // no frame in flight reads.
            unsafe {
                t.buffer
                    .contents()
                    .as_ptr()
                    .cast::<MTLResourceID>()
                    .add(slot)
                    .write(id);
            }
        }
        t.textures[slot] = texture;
        if !std::mem::replace(&mut t.stale, true) {
            self.stale_tables.push(table);
        }
    }

    fn create_compute_pipeline(&mut self, desc: &ComputePipelineDesc) -> Option<PipelineId> {
        let compute = compute_state(&self.device, &self.library_compiles, desc)?;
        Some(self.computes.insert(compute).into())
    }

    fn create_compute_pipelines(
        &mut self,
        descs: &[ComputePipelineDesc],
    ) -> Vec<Option<PipelineId>> {
        // The device compiles on any thread: each kernel on its own, at once.
        let (device, compiles) = (&self.device, &self.library_compiles);
        let built: Vec<Option<MetalCompute>> = std::thread::scope(|scope| {
            let builds: Vec<_> = descs
                .iter()
                .map(|desc| scope.spawn(move || compute_state(device, compiles, desc)))
                .collect();
            builds
                .into_iter()
                .map(|b| b.join().ok().flatten())
                .collect()
        });
        built
            .into_iter()
            .map(|compute| compute.map(|c| self.computes.insert(c).into()))
            .collect()
    }

    fn destroy_compute_pipeline(&mut self, id: PipelineId) {
        // A kernel holds no slot another frame reads past its command buffer:
        // the state is retained by the encoder that used it.
        self.computes.remove(id.into());
    }

    fn destroy_buffer(&mut self, id: BufferId) {
        if self.buffers.get(id.into()).is_some() {
            self.retire_queue
                .retire(ResourceKind::Buffer, id.into(), self.current_epoch);
        }
    }

    fn destroy_texture(&mut self, id: TextureId) {
        if let Some(t) = self.textures.get(id.into()) {
            let imported = (t.external.as_ref())
                .map(|Adopted(surface)| CFRetained::as_ptr(surface).as_ptr().cast_const());
            for &layer in &t.layers {
                self.retire_queue
                    .retire(ResourceKind::Texture, layer.into(), self.current_epoch);
            }
            self.retire_queue
                .retire(ResourceKind::Texture, id.into(), self.current_epoch);
            // A closed video's pool is let go of: the wrapped surfaces kept
            // are those another imported texture samples now.
            if let Some(gone) = imported {
                let live: Vec<*const IOSurfaceRef> = (self.textures.iter())
                    .filter_map(|t| t.external.as_ref())
                    .map(|Adopted(surface)| CFRetained::as_ptr(surface).as_ptr().cast_const())
                    .filter(|&surface| surface != gone)
                    .collect();
                self.surface_textures.retain(|(surface, _)| {
                    live.contains(&CFRetained::as_ptr(surface).as_ptr().cast_const())
                });
            }
        }
    }

    fn destroy_sampler(&mut self, id: SamplerId) {
        if self.samplers.get(id.into()).is_some() {
            self.retire_queue
                .retire(ResourceKind::Sampler, id.into(), self.current_epoch);
        }
    }

    fn destroy_pipeline(&mut self, id: PipelineId) {
        if self.pipelines.get(id.into()).is_some() {
            self.retire_queue
                .retire(ResourceKind::Pipeline, id.into(), self.current_epoch);
        }
    }

    fn destroy_bind_group(&mut self, id: BindGroupId) {
        if self.bind_groups.get(id.into()).is_some() {
            self.retire_queue
                .retire(ResourceKind::BindGroup, id.into(), self.current_epoch);
        }
    }

    fn write_buffer(&mut self, id: BufferId, offset: usize, bytes: &[u8]) {
        let buf = self.buffer(id);
        assert!(
            offset + bytes.len() <= buf.len,
            "write_buffer out of range: {} + {} > {}",
            offset,
            bytes.len(),
            buf.len
        );
        // A frame the GPU has not finished may read the buffer, or a staged
        // write may not yet be copied in: the bytes go after them, on the
        // GPU, unless past all they touch. A blit copies whole words.
        let read_at = buf.read_at.get();
        if offset < buf.reach.get() && self.in_use(id) {
            if (offset | bytes.len()).is_multiple_of(4) {
                return self.stage(id, offset, bytes);
            }
            // Bytes a blit cannot copy wait for the GPU, after the copies.
            if !self.copies.get_mut().is_empty() {
                self.frame_cmd();
            }
            self.finish(self.buffer(id).read_at.get().max(read_at));
        }
        let buf = self.buffer(id);
        assert!(
            offset + bytes.len() <= buf.len,
            "write_buffer out of range: {} + {} > {}",
            offset,
            bytes.len(),
            buf.len
        );
        // SAFETY: Shared-storage buffers expose their bytes via `contents()`; we
        // write within the validated range. No `didModifyRange:` needed.
        unsafe {
            let base = buf.buffer.contents().as_ptr() as *mut u8;
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), base.add(offset), bytes.len());
        }
    }

    unsafe fn import_host_buffer(
        &mut self,
        bytes: NonNull<u8>,
        len: usize,
        _usage: BufferUsage,
    ) -> Option<BufferId> {
        if len == 0
            || !len.is_multiple_of(HOST_PAGE)
            || !(bytes.as_ptr() as usize).is_multiple_of(HOST_PAGE)
        {
            return None;
        }
        // SAFETY: `bytes` is valid for `len` page-aligned bytes, kept
        // allocated and unwritten while the GPU may read them, as the caller
        // promises; with no deallocator Metal frees nothing.
        let buffer = unsafe {
            self.device
                .newBufferWithBytesNoCopy_length_options_deallocator(
                    bytes.cast(),
                    len,
                    MTLResourceOptions::StorageModeShared,
                    None,
                )
        }?;
        Some(
            self.buffers
                .insert(MetalBuffer {
                    buffer,
                    len,
                    read_at: Cell::new(0),
                    used: Cell::new(false),
                    reach: Cell::new(0),
                })
                .into(),
        )
    }

    fn buffer_busy(&self, id: BufferId) -> bool {
        self.buffers.get(id.into()).is_some() && self.in_use(id)
    }

    fn mapped_buffer(&mut self, id: BufferId) -> Option<NonNull<u8>> {
        // Every buffer is shared storage, its contents put for its life.
        Some(self.buffers.get(id.into())?.buffer.contents().cast())
    }

    fn write_texture(&mut self, id: TextureId, x: u32, y: u32, w: u32, h: u32, bytes: &[u8]) {
        let tex = self.texture(id);
        let format = tex.format;
        // A block format's rows are rows of blocks, and the region whole blocks.
        assert!(
            bytes.len() >= format.data_size(w, h),
            "write_texture: {} bytes < a {}x{} region of {:?}",
            bytes.len(),
            w,
            h,
            format
        );
        let (tw, th) = (tex.texture.width() as u32, tex.texture.height() as u32);
        debug_assert!(
            u64::from(x) + u64::from(w) <= u64::from(tw)
                && u64::from(y) + u64::from(h) <= u64::from(th),
            "write_texture out of range: {w}x{h} at ({x}, {y}) in a {tw}x{th} texture"
        );
        // What lies past the texture's edge is dropped; the rows keep their
        // stride.
        let (cw, ch) = (w.min(tw.saturating_sub(x)), h.min(th.saturating_sub(y)));
        if cw == 0 || ch == 0 {
            return;
        }
        if tex.texture.storageMode() == MTLStorageMode::Shared && self.reads_nothing() {
            write_in_place(&tex.texture, 0, (x, y, cw, ch), format.row_bytes(w), bytes);
            return;
        }
        // A frame in flight may sample the texture: the bytes go in on the
        // GPU, behind it.
        let texture = tex.texture.clone();
        self.stage_texture(
            texture,
            format,
            0,
            (x, y, cw, ch),
            format.row_bytes(w),
            bytes,
        );
    }

    fn create_surface(&mut self, raw: RawWindowHandle, width: u32, height: u32) -> SurfaceId {
        let view_ptr = match raw {
            #[cfg(target_os = "macos")]
            RawWindowHandle::AppKit { ns_view } => ns_view,
            #[cfg(not(target_os = "macos"))]
            RawWindowHandle::UiKit { ui_view } => ui_view,
            other => panic!("MetalBackend requires a native view handle, got {other:?}"),
        };

        let layer = CAMetalLayer::new();
        layer.setDevice(Some(&self.device));
        layer.setPixelFormat(MTLPixelFormat::BGRA8Unorm_sRGB);
        tag(&layer, crate::ColorSpace::Srgb);
        layer.setPresentsWithTransaction(false);
        layer.setMaximumDrawableCount(3);
        #[cfg(target_os = "macos")]
        layer.setDisplaySyncEnabled(true);

        // Attach the layer to the content view. viso-gpu does not depend on the
        // UI toolkit crates, so we message the opaque view pointer directly.
        // SAFETY: `view_ptr` is the live content view the platform layer handed
        // us — an `NSView` via `RawWindowHandle::AppKit` on macOS, a `UIView` via
        // `RawWindowHandle::UiKit` on iOS — and each selector exists on that
        // class (`layer` on UIView returns its non-nil backing CALayer).
        unsafe {
            let view = &*(view_ptr as *const AnyObject);
            #[cfg(target_os = "macos")]
            {
                let _: () = msg_send![view, setWantsLayer: true];
                let _: () = msg_send![view, setLayer: &*layer];
                // A window over a system material is not opaque: the layer
                // then composites its alpha over the material.
                let window: *mut AnyObject = msg_send![view, window];
                if !window.is_null() {
                    let opaque: bool = msg_send![&*window, isOpaque];
                    layer.setOpaque(opaque);
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                let host: *mut AnyObject = msg_send![view, layer];
                let _: () = msg_send![&*host, addSublayer: &*layer];
            }
            // Initial geometry: the return (whether it changed) is irrelevant on a
            // freshly created layer, which starts with no drawable pool.
            let _ = configure_layer_geometry(&layer, view, width, height);
        }

        self.surfaces
            .insert(MetalSurface {
                layer,
                view: view_ptr,
                width,
                height,
                format: TextureFormat::Bgra8UnormSrgb,
                space: crate::ColorSpace::Srgb,
                current: None,
                waited: std::time::Duration::ZERO,
                drawables: 3,
                late_at: std::time::Instant::now(),
                patience: ON_TIME,
                two_at: std::time::Instant::now(),
            })
            .into()
    }

    fn resize_surface(&mut self, id: SurfaceId, width: u32, height: u32) {
        let s = self.surface_mut(id);
        // A resize or DPI change may arrive while a drawable is still held (the
        // window can resize mid-frame). Drop it: it was sized for the old
        // geometry, and reconfiguring the layer rebuilds the drawable pool under
        // it. The next `begin_frame` acquires a correctly sized drawable.
        s.current = None;
        s.width = width;
        s.height = height;
        // SAFETY: the originating platform window outlives its GPU surface.
        let view = unsafe { &*(s.view as *const AnyObject) };
        // SAFETY: `view` is a live NSView and layer geometry is updated on the
        // platform thread that owns it. `configure_layer_geometry` no-ops the
        // pixel-space writes when the physical size and scale are unchanged.
        unsafe {
            configure_layer_geometry(&s.layer, view, width, height);
        }
    }

    fn destroy_surface(&mut self, id: SurfaceId) {
        // A held drawable drops with the entry; frames already committed keep
        // their own references, so there is nothing to wait for.
        let Some(s) = self.surfaces.remove(id.into()) else {
            return;
        };
        // SAFETY: `s.view` is the live view the layer was attached to in
        // `create_surface` (the platform destroys the surface before the
        // view), and both selectors exist on its class.
        unsafe {
            #[cfg(target_os = "macos")]
            {
                let view = &*(s.view as *const AnyObject);
                let none: *const AnyObject = std::ptr::null();
                let _: () = msg_send![view, setLayer: none];
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _: () = msg_send![&*s.layer, removeFromSuperlayer];
            }
        }
    }

    fn begin_frame(&mut self, surface: SurfaceId) -> Option<Frame> {
        if self.is_lost() {
            return None;
        }
        // Passes encoded since the last present belong to the epoch closing.
        self.submit_open();
        // Free slots parked by frames the GPU has since finished. (Reclamation is
        // gated by the completion fence, not the epoch, so it is safe to do before
        // knowing whether this acquire succeeds.)
        self.reclaim_completed();
        // The staging buffers no frame reads past what is kept are let go.
        self.trim_staging();

        let s = self.surface_mut(surface);
        // Acquire the next drawable; hold it for encode + present. A nil drawable
        // means the layer is momentarily out of date (mid-resize) or its pool is
        // exhausted — not an error. Return `None` and, crucially, leave the epoch
        // where it is: advancing it here would park a frame that `present` never
        // completes, stalling the fence and the retire queue behind it.
        let asked = std::time::Instant::now();
        let drawable = s.layer.nextDrawable();
        s.waited = asked.elapsed();
        s.current = Some(drawable?);
        let now = asked + s.waited;
        if s.waited >= DRAWABLE_WAIT {
            s.late_at = now;
            if s.drawables != 3 {
                // Two that soon waited cost a late frame each try: try later.
                if now - s.two_at < TWO_HELD {
                    s.patience = (s.patience * 4).min(MAX_PATIENCE);
                }
                s.drawables = 3;
                s.layer.setMaximumDrawableCount(3);
            }
        } else if s.drawables == 2 {
            if now - s.two_at >= TWO_HELD {
                s.patience = ON_TIME;
            }
        } else if now - s.late_at >= s.patience {
            s.drawables = 2;
            s.two_at = now;
            s.layer.setMaximumDrawableCount(2);
        }

        // A drawable is in hand: this is a real frame, so open its epoch. Any
        // `destroy_*` during it parks against this epoch and reclaims once the
        // matching `present` completes.
        self.current_epoch = self.current_epoch.next();
        if self.clock.on.load(Ordering::Relaxed) {
            let epoch = self.current_epoch.0;
            let slot = self.clock.slot(epoch);
            slot.start.store(u64::MAX, Ordering::Relaxed);
            slot.end.store(0, Ordering::Relaxed);
            slot.epoch.store(epoch, Ordering::Release);
        }
        Some(Frame {
            surface,
            drawable: 0,
        })
    }

    fn encode(&mut self, list: &DrawList<'_>) {
        if self.is_lost() {
            return;
        }
        // A table changed since its last frame makes its filled entries
        // resident anew.
        for table in std::mem::take(&mut self.stale_tables) {
            if let Some(t) = self
                .bind_groups
                .get_mut(table.into())
                .and_then(|g| g.table.as_mut())
            {
                t.resident = t.textures.iter().flatten().cloned().collect();
                t.stale = false;
            }
        }
        autoreleasepool(|_| {
            for (i, pass) in list.passes.iter().enumerate() {
                self.encode_dispatches(list.dispatches_before(i));
                self.encode_pass(pass, &list.commands[pass.command_range()]);
            }
            self.encode_dispatches(list.dispatches_before(list.passes.len()));
        });
    }

    fn present(&mut self, frame: Frame) {
        let epoch = self.current_epoch.0;
        if let Some(times) = &mut self.pass_times {
            times.presented(&self.device, epoch, self.completed.load(Ordering::Acquire));
        }
        let completed = Arc::clone(&self.completed);
        let lost = Arc::clone(&self.lost);
        if !self.copies.get_mut().is_empty() {
            self.frame_cmd();
        }
        let open = self.open.get_mut().take();
        let s = self.surface_mut(frame.surface);
        if let Some(drawable) = s.current.take() {
            let cmd = autoreleasepool(|_| {
                let cmd = open.unwrap_or_else(|| {
                    self.queue
                        .commandBuffer()
                        .expect("failed to create a command buffer for present")
                });
                // Raise the shared completion counter to this frame's epoch when
                // the GPU finishes it, and note a device removed under it. The
                // block runs on a Metal-owned background thread, so it may only
                // touch the atomics — `fetch_max` keeps the counter monotonic
                // under out-of-order handler invocation. The next `begin_frame`
                // reads it to reclaim parked slots.
                let handler =
                    RcBlock::new(move |cb: NonNull<ProtocolObject<dyn MTLCommandBuffer>>| {
                        // SAFETY: Metal hands the handler the command buffer it
                        // completed, live for the call.
                        let cb = unsafe { cb.as_ref() };
                        if cb.status() == MTLCommandBufferStatus::Error
                            && cb.error().is_some_and(|e| {
                                e.code() as usize == MTLCommandBufferError::DeviceRemoved.0
                            })
                        {
                            lost.store(true, Ordering::Release);
                        }
                        completed.fetch_max(epoch, Ordering::Release);
                    });
                // SAFETY: `handler` is a valid block matching `MTLCommandBufferHandler`
                // (`Fn(NonNull<ProtocolObject<dyn MTLCommandBuffer>>)`); Metal copies
                // it and invokes it at most once, after which the `RcBlock` here is
                // dropped. It captures only an `Arc<AtomicU64>` and an
                // `Arc<AtomicBool>`, which are `Send`.
                unsafe {
                    cmd.addCompletedHandler(RcBlock::as_ptr(&handler));
                }
                cmd.presentDrawable(ProtocolObject::from_ref(&*drawable));
                cmd.commit();
                cmd
            });
            self.committed(cmd);
        }
    }

    fn is_lost(&self) -> bool {
        self.lost.load(Ordering::Acquire)
    }

    fn acquire_wait(&self, surface: SurfaceId) -> std::time::Duration {
        self.surface(surface).waited
    }

    fn abandon_frame(&mut self, surface: SurfaceId) {
        self.submit_open();
        // Drop any drawable held between `begin_frame` and `present`: the present
        // that would have signalled its epoch will never run, so it must not be
        // returned to the compositor.
        self.surface_mut(surface).current = None;
        // Advance the shared completion counter to the current epoch so the frame
        // whose fence just went unsignalled — and every earlier one — is treated
        // as finished. Without this the retire queue would wait forever on a fence
        // no command buffer will ever raise, and parked slots would never reclaim.
        // `fetch_max` keeps it monotonic against any real completion handlers still
        // in flight. The next `begin_frame` reclaims cleanly and re-acquires a
        // fresh drawable; persistent resources are untouched by the loss.
        self.completed
            .fetch_max(self.current_epoch.0, Ordering::Release);
        self.reclaim_completed();
    }

    fn caps(&self) -> &Caps {
        &self.caps
    }

    fn surface_format(&self, surface: SurfaceId) -> TextureFormat {
        self.surface(surface).format
    }

    fn surface_color_space(&self, surface: SurfaceId) -> crate::ColorSpace {
        self.surface(surface).space
    }

    fn set_surface_color_space(&mut self, surface: SurfaceId, space: crate::ColorSpace) -> bool {
        let format = match space {
            crate::ColorSpace::Srgb => TextureFormat::Bgra8UnormSrgb,
            crate::ColorSpace::ExtendedLinearSrgb => TextureFormat::Rgba16Float,
            crate::ColorSpace::DisplayP3
            | crate::ColorSpace::ExtendedSrgb
            | crate::ColorSpace::ExtendedLinearDisplayP3 => {
                return false;
            }
        };
        let s = self.surface_mut(surface);
        if s.space != space {
            // A drawable in hand was made in the old format.
            s.current = None;
            s.layer.setPixelFormat(pixel_format(format));
            tag(&s.layer, space);
            s.format = format;
            s.space = space;
        }
        true
    }

    fn surface_headroom(&self, surface: SurfaceId) -> f32 {
        headroom(self.surface(surface).view)
    }

    fn time_frames(&mut self, on: bool) {
        if on && !self.clock.on.load(Ordering::Relaxed) {
            self.clock_reported = self.current_epoch.0;
        }
        self.clock.on.store(on, Ordering::Relaxed);
    }

    fn frame_epoch(&self) -> u64 {
        self.current_epoch.0
    }

    fn finished_frame_times(&mut self, out: &mut Vec<(u64, u64)>) {
        // A frame's passes may complete after the present that raised the
        // counter: a frame is read once the one after it completed too.
        let done = self.completed.load(Ordering::Acquire).saturating_sub(1);
        let from = (self.clock_reported + 1).max(done.saturating_sub(CLOCK_FRAMES as u64 - 1));
        for epoch in from..=done {
            let slot = self.clock.slot(epoch);
            if slot.epoch.load(Ordering::Acquire) != epoch {
                continue;
            }
            let (start, end) = (
                slot.start.load(Ordering::Relaxed),
                slot.end.load(Ordering::Acquire),
            );
            if end > start {
                out.push((epoch, end - start));
            }
        }
        self.clock_reported = self.clock_reported.max(done);
    }
}

impl MetalBackend {
    /// Read back a texture's full contents as raw bytes (row-major, tightly
    /// packed at the texture's native `bytes_per_texel`), blocking until the GPU
    /// has finished any prior work on this queue.
    ///
    /// This is a synchronous, allocating read used by offscreen verification and
    /// golden tests — never a steady-state frame path. It blits the texture
    /// into a shared buffer in a command buffer committed after every earlier
    /// one, the staged writes and open passes included, and waits for it: a
    /// serial queue completes it only after all earlier command buffers.
    pub fn read_texture(&self, id: TextureId) -> Vec<u8> {
        let tex = self.texture(id);
        let (w, h) = (tex.texture.width(), tex.texture.height());
        let row = tex.format.row_bytes(w as u32);
        let rows = tex.format.block_rows(h as u32) as usize;
        // A blit writes rows a whole number of words apart.
        let pitch = row.next_multiple_of(4);
        let read = self
            .device
            .newBufferWithLength_options(
                (pitch * rows).max(1),
                MTLResourceOptions::StorageModeShared,
            )
            .expect("failed to allocate a Metal read-back buffer");

        autoreleasepool(|_| {
            if !self.copies.borrow().is_empty() {
                self.frame_cmd();
            }
            let open = self.open.borrow_mut().take();
            if let Some(cmd) = &open {
                cmd.commit();
            }
            let cmd = self
                .queue
                .commandBuffer()
                .expect("failed to create a read-back command buffer");
            let blit = cmd
                .blitCommandEncoder()
                .expect("failed to create a blit command encoder");
            // SAFETY: the region is the whole of mip 0; `read` holds its
            // `rows` rows `pitch` bytes apart, a multiple of the texel or
            // block size. 0 bytes per image: a 2D texture has one.
            unsafe {
                blit.copyFromTexture_sourceSlice_sourceLevel_sourceOrigin_sourceSize_toBuffer_destinationOffset_destinationBytesPerRow_destinationBytesPerImage(
                    &tex.texture,
                    0,
                    0,
                    MTLOrigin { x: 0, y: 0, z: 0 },
                    MTLSize {
                        width: w,
                        height: h,
                        depth: 1,
                    },
                    &read,
                    0,
                    pitch,
                    0,
                );
            }
            blit.endEncoding();
            cmd.commit();
            cmd.waitUntilCompleted();
            if let Some(open) = open {
                open.waitUntilCompleted();
            }
        });
        // Every command buffer committed so far has completed: no staged
        // copy reads a staging buffer any more, though no frame epoch ends
        // where nothing presents.
        for s in &self.staging {
            s.epoch.set(None);
        }

        // SAFETY: the blit that wrote `read`'s `pitch * rows` shared bytes
        // has completed, and nothing else writes them.
        let staged = unsafe {
            core::slice::from_raw_parts(read.contents().as_ptr().cast::<u8>(), pitch * rows)
        };
        let mut out = vec![0u8; row * rows];
        for (dst, src) in out.chunks_exact_mut(row).zip(staged.chunks_exact(pitch)) {
            dst.copy_from_slice(&src[..row]);
        }
        out
    }

    /// Whether depth textures made from now on live in tile memory only
    /// (the default, on a GPU with it) or in device memory: for the test that
    /// holds the two to the same image.
    #[doc(hidden)]
    pub fn set_memoryless_depth(&mut self, on: bool) {
        self.memoryless_depth = on;
    }

    /// Whether 2D passes draw against a depth of their own
    /// ([`Caps::depth_2d`]), where the GPU has one; set before any pipeline
    /// is made: for the test that holds the two to the same image.
    #[doc(hidden)]
    pub fn set_depth_2d(&mut self, on: bool) {
        self.caps.depth_2d = on && self.device.supportsFamily(MTLGPUFamily::Apple1);
    }

    /// The bytes the device has allocated, every resource of the process's
    /// on it included.
    pub fn allocated_bytes(&self) -> u64 {
        self.device.currentAllocatedSize() as u64
    }

    /// How many staging buffers the backend keeps for its staged writes.
    /// Instrumentation for the bounded-upload test, not a hot-path value.
    pub fn staging_buffers(&self) -> usize {
        self.staging.len()
    }

    /// Encodes `dispatches` into one compute encoder of the frame's command
    /// buffer. Its buffers are tracked: Metal orders the encoder after the
    /// passes before it and the passes after it after it.
    fn encode_dispatches(&self, dispatches: &[Dispatch]) {
        if dispatches.is_empty() {
            return;
        }
        let cmd = self.frame_cmd();
        let encoder = cmd
            .computeCommandEncoder()
            .expect("failed to create a compute command encoder");
        for d in dispatches {
            let Some(kernel) = self.computes.get(d.pipeline.into()) else {
                continue;
            };
            encoder.setComputePipelineState(&kernel.state);
            for (slot, bound) in d.buffers.iter().enumerate() {
                if let Some((id, offset)) = *bound {
                    let b = self.bound(id);
                    // SAFETY: `b.buffer` is live and `slot` one of the
                    // kernel's `DISPATCH_BUFFERS` buffer slots.
                    unsafe { encoder.setBuffer_offset_atIndex(Some(&b.buffer), offset, slot) };
                }
            }
            let size = |n: u32| n.max(1) as usize;
            encoder.dispatchThreadgroups_threadsPerThreadgroup(
                MTLSize {
                    width: size(d.groups[0]),
                    height: size(d.groups[1]),
                    depth: size(d.groups[2]),
                },
                MTLSize {
                    width: kernel.threads,
                    height: 1,
                    depth: 1,
                },
            );
        }
        encoder.endEncoding();
    }

    /// Encode one render pass into the frame's command buffer. The color
    /// attachment is either the surface's drawable (main pass) or an offscreen
    /// texture (a translucent Layer's render-to-texture target); the viewport is
    /// sized to whichever is bound. A drawable target is kept alive by
    /// `MetalSurface::current` until `present`.
    /// The memoryless depth a 2D pass of `width` × `height` draws against:
    /// one a size, the few last used kept.
    fn depth_2d(&mut self, width: u32, height: u32) -> Retained<ProtocolObject<dyn MTLTexture>> {
        const KEPT: usize = 8;
        if let Some(at) = self
            .depths_2d
            .iter()
            .position(|(size, _)| *size == (width, height))
        {
            let kept = self.depths_2d.remove(at);
            let texture = kept.1.clone();
            self.depths_2d.insert(0, kept);
            return texture;
        }
        let td = MTLTextureDescriptor::new();
        td.setTextureType(objc2_metal::MTLTextureType::Type2D);
        td.setPixelFormat(pixel_format(TextureFormat::Depth32Float));
        td.setStorageMode(objc2_metal::MTLStorageMode::Memoryless);
        td.setUsage(MTLTextureUsage::RenderTarget);
        // SAFETY: positive, in-range dimensions and a single mip level on a
        // fresh descriptor uphold `MTLTextureDescriptor`'s invariants.
        unsafe {
            td.setWidth(width.max(1) as usize);
            td.setHeight(height.max(1) as usize);
            td.setMipmapLevelCount(1);
        }
        let texture = self
            .device
            .newTextureWithDescriptor(&td)
            .expect("failed to create a memoryless depth texture");
        self.depths_2d.insert(0, ((width, height), texture.clone()));
        self.depths_2d.truncate(KEPT);
        texture
    }

    fn encode_pass(&mut self, pass: &RenderPass, commands: &[DrawCommand]) {
        // Resolve the color attachment texture and its size. The drawable is only
        // ready after `begin_frame`; bail if the surface has none yet.
        let (color_tex, width, height) = match pass.target {
            RenderTarget::Surface(frame) => {
                let s = self.surface(frame.surface);
                match &s.current {
                    Some(d) => (d.texture(), s.width, s.height),
                    None => return,
                }
            }
            RenderTarget::Texture(id) | RenderTarget::Views(id) => {
                let tex = self.texture(id).texture.clone();
                let (w, h) = (tex.width() as u32, tex.height() as u32);
                (tex, w, h)
            }
        };
        let views = matches!(pass.target, RenderTarget::Views(_));

        let rpd = MTLRenderPassDescriptor::renderPassDescriptor();
        if views {
            rpd.setRenderTargetArrayLength(2);
        }
        // SAFETY: a render pass descriptor always has color attachment 0.
        let attach = unsafe { rpd.colorAttachments().objectAtIndexedSubscript(0) };
        attach.setTexture(Some(&color_tex));
        match pass.load {
            LoadOp::Clear([r, g, b, a]) => {
                attach.setLoadAction(MTLLoadAction::Clear);
                attach.setClearColor(MTLClearColor {
                    red: r as f64,
                    green: g as f64,
                    blue: b as f64,
                    alpha: a as f64,
                });
            }
            LoadOp::Load => attach.setLoadAction(MTLLoadAction::Load),
        }
        attach.setStoreAction(MTLStoreAction::Store);
        // A 2D pass draws against a depth of its own, in tile memory.
        let own_depth = pass.depth.is_none() && self.caps.depth_2d && !views;
        if let Some(depth) = pass.depth {
            let attach = rpd.depthAttachment();
            attach.setTexture(Some(&self.texture(depth.texture).texture));
            attach.setLoadAction(MTLLoadAction::Clear);
            attach.setClearDepth(f64::from(depth.clear));
            attach.setStoreAction(MTLStoreAction::DontCare);
        } else if own_depth {
            let texture = self.depth_2d(width, height);
            let attach = rpd.depthAttachment();
            attach.setTexture(Some(&texture));
            attach.setLoadAction(MTLLoadAction::Clear);
            attach.setClearDepth(1.0);
            attach.setStoreAction(MTLStoreAction::DontCare);
        }
        if own_depth && self.depth_ignored.is_none() {
            let dd = MTLDepthStencilDescriptor::new();
            dd.setDepthCompareFunction(MTLCompareFunction::Always);
            dd.setDepthWriteEnabled(false);
            self.depth_ignored = self.device.newDepthStencilStateWithDescriptor(&dd);
        }
        if self.pass_times.is_some() {
            let name = self.pass_name(pass, commands);
            if let Some(times) = &mut self.pass_times {
                times.sample(&self.device, &rpd, name);
            }
        }

        let cmd = self.frame_cmd();
        let encoder = cmd
            .renderCommandEncoderWithDescriptor(&rpd)
            .expect("failed to create a render command encoder");
        if views {
            // SAFETY: the device amplifies two views (`Caps::multiview`);
            // with no mappings, each draws into the layer its vertex stage
            // names.
            unsafe { encoder.setVertexAmplificationCount_viewMappings(2, core::ptr::null()) };
        }

        encoder.setViewport(MTLViewport {
            originX: 0.0,
            originY: 0.0,
            width: width as f64,
            height: height as f64,
            znear: 0.0,
            zfar: 1.0,
        });

        let ignored = if own_depth {
            self.depth_ignored.as_deref()
        } else {
            None
        };
        // Every program winds its front faces one way.
        encoder.setFrontFacingWinding(MTLWinding::CounterClockwise);
        let mut bound = EncoderState::default();
        for c in commands {
            self.encode_command(&encoder, c, width, height, ignored, &mut bound);
        }

        encoder.endEncoding();
    }

    /// Encode one draw command: set the optional scissor rect, bind pipeline,
    /// inline uniforms, then dispatch on [`Geometry`]. A [`Geometry::Generated`]
    /// draw binds the instance buffer @1 and issues an instanced indexed draw
    /// whose vertex shader generates four corners from `vertex_id`;
    /// a [`Geometry::IndexedMesh`] draw binds a real vertex buffer @0 and issues
    /// one `drawIndexedPrimitives`. `surface_w`/`surface_h` bound the scissor
    /// rect (Metal errors on an out-of-bounds `setScissorRect`).
    fn encode_command(
        &self,
        encoder: &ProtocolObject<dyn MTLRenderCommandEncoder>,
        c: &DrawCommand,
        surface_w: u32,
        surface_h: u32,
        ignored: Option<&ProtocolObject<dyn MTLDepthStencilState>>,
        bound: &mut EncoderState,
    ) {
        // A scissor of `None` means "full surface"; set the whole surface so a
        // prior command's scissor never leaks into this one within the pass.
        let (sx, sy, sw, sh) = match c.scissor {
            Some((x, y, w, h)) => {
                // Clamp into the surface: origin ≤ extent, width/height fit.
                let x = x.min(surface_w);
                let y = y.min(surface_h);
                let w = w.min(surface_w - x);
                let h = h.min(surface_h - y);
                (x, y, w, h)
            }
            None => (0, 0, surface_w, surface_h),
        };
        // What the draw before left bound is not set again.
        if bound.scissor != Some((sx, sy, sw, sh)) {
            bound.scissor = Some((sx, sy, sw, sh));
            encoder.setScissorRect(MTLScissorRect {
                x: sx as usize,
                y: sy as usize,
                width: sw as usize,
                height: sh as usize,
            });
        }

        let pipeline = self.pipeline(c.pipeline);
        if bound.pipeline != Some(c.pipeline) {
            bound.pipeline = Some(c.pipeline);
            encoder.setRenderPipelineState(pipeline.state());
        }
        if let Some(depth) = pipeline.depth.as_deref().or(ignored) {
            let at = core::ptr::from_ref(depth).addr();
            if bound.depth != Some(at) {
                bound.depth = Some(at);
                encoder.setDepthStencilState(Some(depth));
            }
        }
        if bound.cull != Some(pipeline.cull) {
            bound.cull = Some(pipeline.cull);
            encoder.setCullMode(match pipeline.cull {
                CullMode::None => MTLCullMode::None,
                CullMode::Back => MTLCullMode::Back,
                CullMode::Front => MTLCullMode::Front,
            });
        }
        // An instanced mesh reads its vertices at 0 and its instances at 1,
        // so its uniform blocks take 2 on, in order.
        let mut uniform_index = match c.geometry {
            Geometry::InstancedMesh { .. } | Geometry::InstancedMeshIndirect { .. } => 2,
            _ => 0,
        };

        // Bind the bind group's textures in order at `texture(0)`, `texture(1)`,
        // its samplers at `sampler(0)`, `sampler(1)`, as the MSL declares them,
        // and a uniform buffer at `buffer(0)` of both stages.
        if let Some(bg) = c.bind_group {
            let group = self.bind_group(bg);
            // A group of textures and samplers alone, bound by the draw
            // before for the same vertex stage, is still bound: nothing else
            // sets those slots. One with uniform buffers binds again, as
            // inline uniforms and vertex buffers share their slots.
            let sampled = (bg, pipeline.vertex_slots);
            let uniforms = group
                .bindings
                .iter()
                .any(|b| matches!(b, Binding::Uniform(_)));
            let skip = !uniforms && bound.sampled == Some(sampled);
            bound.sampled = (!uniforms).then_some(sampled);
            if let Some(table) = &group.table
                && bound.table != Some(bg)
            {
                bound.table = Some(bg);
                let resident: Vec<NonNull<ProtocolObject<dyn MTLResource>>> = table
                    .resident
                    .iter()
                    .map(|t| NonNull::from(ProtocolObject::<dyn MTLResource>::from_ref(&**t)))
                    .collect();
                // SAFETY: the table buffer is live and fragment buffer
                // `TEXTURE_TABLE_BUFFER` is the one the table program reads;
                // `resident` points at `resident.len()` live textures the table
                // holds, each read by the fragment stage.
                unsafe {
                    encoder.setFragmentBuffer_offset_atIndex(
                        Some(&table.buffer),
                        0,
                        viso_gpu_abi::TEXTURE_TABLE_BUFFER as usize,
                    );
                    if let Some(first) = NonNull::new(resident.as_ptr().cast_mut()) {
                        encoder.useResources_count_usage_stages(
                            first,
                            resident.len(),
                            MTLResourceUsage::Read,
                            MTLRenderStages::Fragment,
                        );
                    }
                }
            }
            let (mut texture_index, mut sampler_index) = (0, 0);
            for binding in group.bindings.iter().filter(|_| !skip) {
                match binding {
                    Binding::Texture(tid) => {
                        let t = self.texture(*tid);
                        // SAFETY: `t.texture` is a live texture and the index is
                        // one of the slots the program declares.
                        unsafe {
                            encoder.setFragmentTexture_atIndex(Some(&t.texture), texture_index);
                            if pipeline.vertex_slots >> texture_index.min(15) & 1 == 1 {
                                encoder.setVertexTexture_atIndex(Some(&t.texture), texture_index);
                            }
                        }
                        texture_index += 1;
                    }
                    Binding::Sampler(sid) => {
                        let s = self.sampler(*sid);
                        // SAFETY: `s.state` is a live sampler state at a slot the
                        // program declares.
                        unsafe {
                            encoder.setFragmentSamplerState_atIndex(Some(&s.state), sampler_index);
                            if pipeline.vertex_slots >> (16 + sampler_index.min(15)) & 1 == 1 {
                                encoder
                                    .setVertexSamplerState_atIndex(Some(&s.state), sampler_index);
                            }
                        }
                        sampler_index += 1;
                    }
                    Binding::Uniform(bid) => {
                        let b = self.bound(*bid);
                        if uniform_index == 1 {
                            bound.instances = None;
                        }
                        // SAFETY: `b.buffer` is a live buffer; `uniform_index` is
                        // the uniform block of a program drawn with no inline
                        // uniforms, or of an instanced mesh.
                        unsafe {
                            encoder.setVertexBuffer_offset_atIndex(
                                Some(&b.buffer),
                                0,
                                uniform_index,
                            );
                            encoder.setFragmentBuffer_offset_atIndex(
                                Some(&b.buffer),
                                0,
                                uniform_index,
                            );
                        }
                        uniform_index += 1;
                    }
                }
            }
        }

        match c.geometry {
            Geometry::Generated { count } => {
                // Inline uniforms at buffer index 0 (both stages): the quad/image
                // built-ins put the instance buffer at index 1 and uniforms at 0.
                let uniforms = c.uniforms.as_bytes();
                if !uniforms.is_empty() {
                    let ptr = NonNull::new(uniforms.as_ptr() as *mut c_void).unwrap();
                    // SAFETY: `ptr` points at `uniforms.len()` valid bytes for
                    // the duration of the call; Metal copies them immediately.
                    unsafe {
                        encoder.setVertexBytes_length_atIndex(ptr, uniforms.len(), 0);
                        encoder.setFragmentBytes_length_atIndex(ptr, uniforms.len(), 0);
                    }
                }

                // Per-instance data at buffer index 1 (both stages), offset into
                // the persistent instance buffer.
                let inst = self.bound_to(
                    c.instance_buffer,
                    instances_end(c.instance_offset, pipeline.stride, count),
                );
                let at = (core::ptr::from_ref(&*inst.buffer).addr(), c.instance_offset);
                if bound.instances != Some(at) {
                    // A run of the same buffer moves its offset alone.
                    let same = bound.instances.is_some_and(|(buffer, _)| buffer == at.0);
                    bound.instances = Some(at);
                    // SAFETY: the offset is within the allocated buffer (renderer
                    // guarantees `instance_offset + count*stride <= len`); index 1
                    // matches the MSL.
                    unsafe {
                        if same {
                            encoder.setVertexBufferOffset_atIndex(c.instance_offset, 1);
                            encoder.setFragmentBufferOffset_atIndex(c.instance_offset, 1);
                        } else {
                            encoder.setVertexBuffer_offset_atIndex(
                                Some(&inst.buffer),
                                c.instance_offset,
                                1,
                            );
                            encoder.setFragmentBuffer_offset_atIndex(
                                Some(&inst.buffer),
                                c.instance_offset,
                                1,
                            );
                        }
                    }
                }

                // Two triangles over four corners per instance (six over
                // eight for an octagon), the corner from `vertex_id`; each
                // corner is shaded once.
                let (indices, offset): (&[u16], usize) = if pipeline.octagon {
                    (&OCTAGON_INDICES, size_of_val(&QUAD_INDICES))
                } else {
                    (&QUAD_INDICES, 0)
                };
                // SAFETY: the index buffer holds `QUAD_INDICES` then
                // `OCTAGON_INDICES` as u16, and the instance count is positive.
                unsafe {
                    encoder
                        .drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferOffset_instanceCount(
                            MTLPrimitiveType::Triangle,
                            indices.len(),
                            MTLIndexType::UInt16,
                            &self.quad_indices,
                            offset,
                            count as usize,
                        );
                }
            }
            Geometry::IndexedMesh {
                vertex_buffer,
                index_buffer,
                index_format,
                index_offset,
                index_count,
            } => {
                // The mesh vertex buffer occupies vertex buffer index 0, so the
                // inline uniforms move to index 1 (the mesh MSL binds uniforms at
                // `[[buffer(1)]]`), for the fragment stage too, which reads the
                // clip from them. Only the vertex stage reads the mesh vertices.
                let uniforms = c.uniforms.as_bytes();
                if !uniforms.is_empty() {
                    let ptr = NonNull::new(uniforms.as_ptr() as *mut c_void).unwrap();
                    // SAFETY: `ptr` points at `uniforms.len()` valid bytes for
                    // the duration of the call; Metal copies them immediately.
                    unsafe {
                        encoder.setVertexBytes_length_atIndex(ptr, uniforms.len(), 1);
                        encoder.setFragmentBytes_length_atIndex(ptr, uniforms.len(), 1);
                    }
                    bound.instances = None;
                }

                // Real per-vertex geometry at vertex buffer index 0; the MSL
                // reads `verts[vertex_id]` from `[[buffer(0)]]`.
                let vtx = self.bound(vertex_buffer);
                // SAFETY: buffer id is valid; index 0 matches the mesh MSL.
                unsafe {
                    encoder.setVertexBuffer_offset_atIndex(Some(&vtx.buffer), 0, 0);
                }

                // One indexed triangle-list draw over this segment's index range.
                // `indexBufferOffset` is in bytes; each index is `index_format`
                // wide (2 for U16, 4 for U32).
                let (index_type, elem) = match index_format {
                    IndexFormat::U16 => (MTLIndexType::UInt16, 2usize),
                    IndexFormat::U32 => (MTLIndexType::UInt32, 4usize),
                };
                let byte_offset = index_offset as usize * elem;
                let idx = self.bound_to(index_buffer, byte_offset + index_count as usize * elem);
                // SAFETY: `index_offset + index_count` indices of `index_format`
                // width fit within the index buffer (renderer guarantees the
                // buffer size); `index_type` matches the buffer's element width.
                unsafe {
                    encoder
                        .drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferOffset(
                            MTLPrimitiveType::Triangle,
                            index_count as usize,
                            index_type,
                            &idx.buffer,
                            byte_offset,
                        );
                }
            }
            Geometry::InstancedMesh {
                vertex_buffer,
                index_buffer,
                index_format,
                index_offset,
                index_count,
                count,
            } => {
                let uniforms = c.uniforms.as_bytes();
                if !uniforms.is_empty() {
                    let ptr = NonNull::new(uniforms.as_ptr() as *mut c_void).unwrap();
                    // SAFETY: `ptr` points at `uniforms.len()` valid bytes for
                    // the duration of the call; Metal copies them immediately.
                    unsafe {
                        encoder.setVertexBytes_length_atIndex(ptr, uniforms.len(), 2);
                        encoder.setFragmentBytes_length_atIndex(ptr, uniforms.len(), 2);
                    }
                }
                let vtx = self.bound(vertex_buffer);
                let inst = self.bound_to(
                    c.instance_buffer,
                    instances_end(c.instance_offset, pipeline.stride, count),
                );
                bound.instances = None;
                // SAFETY: both buffers are live; indices 0 and 1 are the
                // vertices and instances the scene MSL reads, and the instance
                // offset is inside the buffer (the renderer sizes it).
                unsafe {
                    encoder.setVertexBuffer_offset_atIndex(Some(&vtx.buffer), 0, 0);
                    encoder.setVertexBuffer_offset_atIndex(
                        Some(&inst.buffer),
                        c.instance_offset,
                        1,
                    );
                }
                let index_type = match index_format {
                    IndexFormat::U16 => MTLIndexType::UInt16,
                    IndexFormat::U32 => MTLIndexType::UInt32,
                };
                let byte_offset = index_offset as usize * index_format.size();
                let idx = self.bound_to(
                    index_buffer,
                    byte_offset + index_count as usize * index_format.size(),
                );
                // SAFETY: the index range is inside the index buffer and of its
                // element width, and the instance count is positive.
                unsafe {
                    encoder.drawIndexedPrimitives_indexCount_indexType_indexBuffer_indexBufferOffset_instanceCount(
                        MTLPrimitiveType::Triangle,
                        index_count as usize,
                        index_type,
                        &idx.buffer,
                        byte_offset,
                        count as usize,
                    );
                }
            }
            Geometry::InstancedMeshIndirect {
                vertex_buffer,
                index_buffer,
                index_format,
                args,
                args_offset,
            } => {
                let uniforms = c.uniforms.as_bytes();
                if !uniforms.is_empty() {
                    let ptr = NonNull::new(uniforms.as_ptr() as *mut c_void).unwrap();
                    // SAFETY: `ptr` points at `uniforms.len()` valid bytes for
                    // the duration of the call; Metal copies them immediately.
                    unsafe {
                        encoder.setVertexBytes_length_atIndex(ptr, uniforms.len(), 2);
                        encoder.setFragmentBytes_length_atIndex(ptr, uniforms.len(), 2);
                    }
                }
                let vtx = self.bound(vertex_buffer);
                // The instances the arguments count are read from the offset
                // on: the whole buffer may be drawn.
                let inst = self.bound(c.instance_buffer);
                bound.instances = None;
                // SAFETY: both buffers are live; indices 0 and 1 are the
                // vertices and instances the scene MSL reads.
                unsafe {
                    encoder.setVertexBuffer_offset_atIndex(Some(&vtx.buffer), 0, 0);
                    encoder.setVertexBuffer_offset_atIndex(
                        Some(&inst.buffer),
                        c.instance_offset,
                        1,
                    );
                }
                let index_type = match index_format {
                    IndexFormat::U16 => MTLIndexType::UInt16,
                    IndexFormat::U32 => MTLIndexType::UInt32,
                };
                let idx = self.bound(index_buffer);
                let arguments = self.bound_to(args, args_offset + Geometry::INDIRECT_ARGS);
                // SAFETY: the arguments are `MTLDrawIndexedPrimitivesIndirectArguments`
                // (five `u32`s in that order) inside `args`, at an offset that
                // is a multiple of four; their index range is the renderer's
                // to keep inside the index buffer.
                unsafe {
                    encoder.drawIndexedPrimitives_indexType_indexBuffer_indexBufferOffset_indirectBuffer_indirectBufferOffset(
                        MTLPrimitiveType::Triangle,
                        index_type,
                        &idx.buffer,
                        0,
                        &arguments.buffer,
                        args_offset,
                    );
                }
            }
        }
    }
}

/// What a render command encoder holds bound, so a draw sets only what
/// changed since the draw before it.
#[derive(Default)]
struct EncoderState {
    scissor: Option<(u32, u32, u32, u32)>,
    pipeline: Option<PipelineId>,
    /// The depth-stencil state, by address.
    depth: Option<usize>,
    cull: Option<CullMode>,
    /// A bind group of textures and samplers alone, and the vertex slots of
    /// the pipeline it was bound for.
    sampled: Option<(BindGroupId, u32)>,
    /// The texture table bound, its textures made resident.
    table: Option<BindGroupId>,
    /// The buffer, by address, and offset of the instances at buffer 1 of
    /// both stages.
    instances: Option<(usize, usize)>,
}

/// The Metal compare function of `compare`.
fn compare_function(compare: CompareFunction) -> MTLCompareFunction {
    match compare {
        CompareFunction::Always => MTLCompareFunction::Always,
        CompareFunction::Less => MTLCompareFunction::Less,
        CompareFunction::LessEqual => MTLCompareFunction::LessEqual,
        CompareFunction::Greater => MTLCompareFunction::Greater,
        CompareFunction::GreaterEqual => MTLCompareFunction::GreaterEqual,
    }
}

/// Map a Viso [`TextureFormat`] to its Metal pixel format.
fn pixel_format(f: TextureFormat) -> MTLPixelFormat {
    match f {
        TextureFormat::Bgra8Unorm => MTLPixelFormat::BGRA8Unorm,
        // Metal stores raw channels either way — premultiplication is a content
        // convention, never a property of the pixel format — so a data plane and
        // a color plane of the same width share one Metal format here.
        TextureFormat::Rgba8Unorm | TextureFormat::Rgba8Data => MTLPixelFormat::RGBA8Unorm,
        TextureFormat::R8Unorm => MTLPixelFormat::R8Unorm,
        // Metal names packed formats from the low bits up: red sits high in
        // each, as Viso's 16-bit formats store it.
        TextureFormat::Rgb565Unorm => MTLPixelFormat::B5G6R5Unorm,
        TextureFormat::Rgba4444Unorm => MTLPixelFormat::ABGR4Unorm,
        TextureFormat::Rgba5551Unorm => MTLPixelFormat::A1BGR5Unorm,
        TextureFormat::Rgba16Float => MTLPixelFormat::RGBA16Float,
        TextureFormat::Rgba32Float => MTLPixelFormat::RGBA32Float,
        TextureFormat::Depth32Float => MTLPixelFormat::Depth32Float,
        TextureFormat::Bc1RgbaUnorm => MTLPixelFormat::BC1_RGBA,
        TextureFormat::Bc3RgbaUnorm => MTLPixelFormat::BC3_RGBA,
        TextureFormat::Bc4RUnorm => MTLPixelFormat::BC4_RUnorm,
        TextureFormat::Bc5RgUnorm => MTLPixelFormat::BC5_RGUnorm,
        TextureFormat::Bc7RgbaUnorm => MTLPixelFormat::BC7_RGBAUnorm,
        TextureFormat::Etc2Rgb8Unorm => MTLPixelFormat::ETC2_RGB8,
        TextureFormat::Etc2Rgb8A1Unorm => MTLPixelFormat::ETC2_RGB8A1,
        TextureFormat::Etc2Rgba8Unorm => MTLPixelFormat::EAC_RGBA8,
        TextureFormat::Astc4x4Unorm => MTLPixelFormat::ASTC_4x4_LDR,
        TextureFormat::Astc6x6Unorm => MTLPixelFormat::ASTC_6x6_LDR,
        TextureFormat::Astc8x8Unorm => MTLPixelFormat::ASTC_8x8_LDR,
        TextureFormat::Bgra8UnormSrgb => MTLPixelFormat::BGRA8Unorm_sRGB,
        TextureFormat::Rgba8UnormSrgb => MTLPixelFormat::RGBA8Unorm_sRGB,
        TextureFormat::Bc1RgbaUnormSrgb => MTLPixelFormat::BC1_RGBA_sRGB,
        TextureFormat::Bc3RgbaUnormSrgb => MTLPixelFormat::BC3_RGBA_sRGB,
        TextureFormat::Bc7RgbaUnormSrgb => MTLPixelFormat::BC7_RGBAUnorm_sRGB,
        TextureFormat::Etc2Rgb8UnormSrgb => MTLPixelFormat::ETC2_RGB8_sRGB,
        TextureFormat::Etc2Rgb8A1UnormSrgb => MTLPixelFormat::ETC2_RGB8A1_sRGB,
        TextureFormat::Etc2Rgba8UnormSrgb => MTLPixelFormat::EAC_RGBA8_sRGB,
        TextureFormat::Astc4x4UnormSrgb => MTLPixelFormat::ASTC_4x4_sRGB,
        TextureFormat::Astc6x6UnormSrgb => MTLPixelFormat::ASTC_6x6_sRGB,
        TextureFormat::Astc8x8UnormSrgb => MTLPixelFormat::ASTC_8x8_sRGB,
    }
}

/// The formats beyond the baseline `device` samples: ETC2 and ASTC on an
/// Apple GPU (every iOS device, Apple silicon Macs), BC where the device
/// reports it (every Mac, iPads with an M-series GPU). None of the packed
/// 16-bit ones: they have no sRGB variant to decode a sample.
fn sampled_formats(device: &ProtocolObject<dyn MTLDevice>) -> SampledFormats {
    let mut sampled = SampledFormats::empty();
    if device.supportsFamily(MTLGPUFamily::Apple2) {
        sampled |= SampledFormats::ETC2 | SampledFormats::ASTC;
    }
    #[cfg(target_os = "macos")]
    let bc = device.supportsBCTextureCompression();
    #[cfg(not(target_os = "macos"))]
    let bc = device.supportsFamily(MTLGPUFamily::Apple7) && device.supportsBCTextureCompression();
    if bc {
        sampled |= SampledFormats::BC;
    }
    sampled
}
