//! `D3D12Backend` — the Direct3D 12 implementation of [`GpuBackend`], the
//! Windows path.
//!
//! ## Design decisions
//!
//! - **Programs are HLSL (shader model 5.1)** ([`ShaderCode::Hlsl`]), compiled
//!   once per stage with `D3DCompile` at pipeline creation and cached by source,
//!   so pipelines that share a program (blend and format variants) compile it
//!   once. Attributes carry the semantic `ATTR<i>`; the uniforms are
//!   `ConstantBuffer<Uniforms>` at `b0`; `tex`/`dst_tex` sit at `t0`/`t1` and
//!   the sampler at `s0`. D3D's clip space, viewport and texture rows are all
//!   top-left like Metal's, so no coordinate is flipped.
//! - **One root signature** serves every pipeline: [`InlineUniforms::MAX`] bytes
//!   of root constants at `b0`, a two-SRV descriptor table at `t0` and a
//!   one-sampler table at `s0` — a draw's uniforms are one
//!   `SetGraphicsRoot32BitConstants`, and a bind group is two table offsets.
//! - **A user program has its own root signature**, built with its pipeline
//!   state by [`D3D12Compiler`] on any thread: the same three parameters (the
//!   uniforms as a root constant-buffer view when the block outgrows the root
//!   constants) and a root view of the instance array at `t0, space1`, set at
//!   the draw's instance offset — the structured buffer replaces the input
//!   layout. Drawing one switches the root signature and rebinds the tables.
//! - **One shader-visible heap per descriptor type** for the device's lifetime.
//!   A bind group owns one [`PROGRAM_TEXTURES`]-descriptor unit of the SRV heap
//!   (its last texture repeated to fill it), and a sampler owns one slot of the
//!   sampler heap; a group binding two samplers also holds a pair of adjacent
//!   slots, shared by every group naming the same two. Unit 0 holds null SRVs
//!   and slots 0–1 the default sampler, bound when a draw has no bind group.
//!   The heaps are set once per command list, never switched.
//! - **Buffers are persistently mapped**: in the GPU-upload heap (device-local,
//!   CPU-visible through resizable BAR) where the device supports it, otherwise
//!   the upload heap — `write_buffer` is a memcpy. A write into a buffer a
//!   submission not yet finished reads (or the open recording does) moves
//!   the buffer to a fresh mapping — a spare whose readers finished, or a
//!   new one — brought up to date from a CPU copy of its bytes, so the GPU
//!   never reads a half-written range and earlier draws keep the bytes they
//!   were recorded with. A buffer keeps that copy, and its spares, only once
//!   it has been so written.
//!   On a cache-coherent UMA device a `CPU_WRITE` buffer lies in write-back
//!   memory instead and is lent to the caller to write in place
//!   (`mapped_buffer`), waiting only for the fence of the last submission
//!   that read it (`buffer_busy`); write-combined memory is never lent, since
//!   a ring of lent buffers reads back what it wrote.
//! - **Textures are default-heap committed resources** that rest in
//!   `ALL_SHADER_RESOURCE` between commands; every operation needing another
//!   state (upload, render, read-back) transitions away and back inside the
//!   command list it records. Committed resources start zeroed; render targets
//!   are cleared explicitly once.
//! - **Two frame slots**, each with an *upload* and a *draw* allocator and
//!   command list and a staging arena. Texture uploads record into the upload
//!   list and passes into the draw list; both execute together (uploads first)
//!   at present, or at the end of an `encode` that ran with no frame open. One
//!   queue fence stamps every submission; a slot is reopened only after its
//!   value completes, which bounds the CPU to two frames ahead of the GPU.
//! - **Completion is read from the fence**: the retire queue is drained up to
//!   the oldest epoch any unfinished submission — or the open recording — still
//!   holds.
//! - **Swapchains are flip-discard** with three buffers, a maximum frame latency
//!   of one and its waitable object, waited on in `begin_frame` so input is
//!   sampled as late as the display allows. A resize rebuilds the buffers lazily
//!   at the next `begin_frame`.

use core::ffi::{CStr, c_void};
use core::mem::ManuallyDrop;
use core::ptr::NonNull;
use std::cell::Cell;
use std::ffi::CString;

use std::sync::{Arc, Mutex, OnceLock};

use viso_handle::{ExternalHold, ExternalHolds, ExternalImage, PresentFeedback, RawWindowHandle};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, RECT, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::Fxc::{
    D3DCOMPILE_OPTIMIZATION_LEVEL3, D3DCompile, D3DCreateBlob,
};
use windows::Win32::Graphics::Direct3D::{
    D3D_FEATURE_LEVEL_11_0, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob,
};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice2, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::System::Threading::{
    CreateEventW, INFINITE, WaitForSingleObject, WaitForSingleObjectEx,
};
use windows::core::{Interface, PCSTR, PCWSTR};

use crate::backend::{
    DISPATCH_BUFFERS, Dispatch, DrawCommand, DrawList, Frame, Geometry, GpuBackend, IndexFormat,
    InlineUniforms, LoadOp, QUAD_INDICES, RenderPass, RenderTarget,
};
use crate::instance::{AttrFormat, InstanceLayout, InstanceSchema};
use crate::pipeline_workers::PipelineWorkers;
use crate::program::{
    PROGRAM_SAMPLERS, PROGRAM_TEXTURES, ProgramCode, ProgramCompiler, ProgramDesc,
};
use crate::resource::{
    AddressMode, BindGroupDesc, Binding, BlendMode, BufferDesc, BufferUsage, BuiltinShader, Caps,
    CompareFunction, ComputePipelineDesc, CullMode, DepthState, FilterMode, PipelineDesc,
    SampledFormats, SamplerDesc, ShaderCode, ShaderLang, TextureDesc, TextureFormat,
};
use crate::retire::{Epoch, Fence, ResourceKind, RetireQueue, Retired};
use crate::scene::{self, SceneInstance};
use crate::slots::SlotMap;
use crate::{BindGroupId, BufferId, ColorSpace, PipelineId, SamplerId, SurfaceId, TextureId};

/// Frames the CPU may record ahead of the GPU.
const FRAMES_IN_FLIGHT: usize = 2;
/// The smallest staging chunk a frame slot allocates for texture uploads.
const STAGING_CHUNK: u64 = 4 << 20;
/// The light rounds in a row after which a frame slot's staging lets go of
/// what a large upload grew it by: some seconds of frames.
const STAGING_QUIET: u32 = 240;
/// Swapchain buffers: one on screen, one queued, one being drawn.
const SWAP_BUFFERS: u32 = 3;
/// Descriptor units in the shader-visible SRV heap (unit 0 is all null views).
const SRV_UNITS: u32 = 32768;
/// Views one unit holds: a bind group's textures, the last repeated to fill it.
const SRV_UNIT: u32 = PROGRAM_TEXTURES;
/// Slots in the shader-visible sampler heap (slot 0 is the default sampler);
/// 2048 is the D3D12 limit.
const SAMPLER_SLOTS: u32 = 2048;
/// Render-target views per CPU-only RTV heap; a full heap is followed by another.
const RTV_BLOCK: u32 = 256;
/// Root parameter indices; a user program's root signature appends the
/// instance array's view.
const ROOT_UNIFORMS: u32 = 0;
const ROOT_TEXTURES: u32 = 1;
const ROOT_SAMPLER: u32 = 2;
const ROOT_INSTANCES: u32 = 3;
/// The scene programs' root parameters: a constant-buffer view per uniform
/// slot, then the texture and the sampler tables.
const SCENE_ROOT_TEXTURES: u32 = scene::UNIFORM_SLOTS as u32;
const SCENE_ROOT_SAMPLERS: u32 = SCENE_ROOT_TEXTURES + 1;
/// SRV units a scene bind group's textures span.
const SCENE_SRV_UNITS: u32 = (scene::TEXTURE_SLOTS as u32).div_ceil(SRV_UNIT);
/// Textures and samplers the built-ins' tables read.
const BUILTIN_TEXTURES: u32 = 2;
const BUILTIN_SAMPLERS: u32 = 1;
/// Compile targets and the attribute semantic of the HLSL the shader crate emits.
const VERTEX_PROFILE: &CStr = c"vs_5_1";
const PIXEL_PROFILE: &CStr = c"ps_5_1";
const COMPUTE_PROFILE: &CStr = c"cs_5_1";

/// The states a buffer a kernel wrote is read in: indirect arguments,
/// indices, instances, and a later kernel's input.
const DEVICE_READ: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATES(
    D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT.0
        | D3D12_RESOURCE_STATE_INDEX_BUFFER.0
        | D3D12_RESOURCE_STATE_VERTEX_AND_CONSTANT_BUFFER.0
        | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0,
);
const ATTR_SEMANTIC: &CStr = c"ATTR";
/// Placement alignment of a texture copy's footprint in a buffer.
const PLACEMENT_ALIGN: u64 = D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT as u64;
/// Row-pitch alignment of a texture copy's footprint in a buffer.
const PITCH_ALIGN: u32 = D3D12_TEXTURE_DATA_PITCH_ALIGNMENT;
/// The state every texture rests in between commands.
const TEXTURE_REST: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_ALL_SHADER_RESOURCE;
/// The swapchain's format and flags (kept identical across `ResizeBuffers`).
/// A flip-model swapchain takes no sRGB format; its buffers' views are
/// [`SURFACE_FORMAT`], which encodes what the pipelines write.
const SWAP_FORMAT: DXGI_FORMAT = DXGI_FORMAT_B8G8R8A8_UNORM;
/// The format a surface reports and its buffers' render-target views take.
const SURFACE_FORMAT: TextureFormat = TextureFormat::Bgra8UnormSrgb;
/// An extended surface's buffers: scRGB, half floats of linear light in
/// sRGB's primaries, 1 standing for 80 nits.
const EXTENDED_SWAP_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;
/// The luminance scRGB's 1 stands for, in nits.
const SCRGB_WHITE_NITS: f32 = 80.0;
/// How often an extended surface reads its display's white level and peak
/// again: they follow the window across screens and the user's slider.
const DISPLAY_LIGHT_EVERY: std::time::Duration = std::time::Duration::from_secs(1);

/// The buffers' format for a surface in `space`, and the format its views
/// and pipelines take.
fn swap_formats(space: ColorSpace) -> (DXGI_FORMAT, TextureFormat) {
    match space {
        ColorSpace::ExtendedLinearSrgb => (EXTENDED_SWAP_FORMAT, TextureFormat::Rgba16Float),
        _ => (SWAP_FORMAT, SURFACE_FORMAT),
    }
}

/// The SDR white level, in nits, Windows shows SDR content at on the HDR
/// display whose GDI name is `device`; `None` where it cannot be read.
fn sdr_white_nits(device: &[u16; 32]) -> Option<f32> {
    use windows::Win32::Devices::Display::{
        DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
        DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
        DISPLAYCONFIG_SDR_WHITE_LEVEL, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QDC_ONLY_ACTIVE_PATHS,
        QueryDisplayConfig,
    };
    let (mut paths, mut modes) = (0u32, 0u32);
    // SAFETY: the counts are written into locals, then the arrays are made
    // that long for the query to fill; each device-info packet is a header
    // of its own size, as the API asks.
    unsafe {
        GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut paths, &mut modes)
            .ok()
            .ok()?;
        let mut path = vec![DISPLAYCONFIG_PATH_INFO::default(); paths as usize];
        let mut mode = vec![DISPLAYCONFIG_MODE_INFO::default(); modes as usize];
        QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut paths,
            path.as_mut_ptr(),
            &mut modes,
            mode.as_mut_ptr(),
            None,
        )
        .ok()
        .ok()?;
        path.truncate(paths as usize);
        for p in &path {
            let mut source = DISPLAYCONFIG_SOURCE_DEVICE_NAME {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                    size: size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                    adapterId: p.sourceInfo.adapterId,
                    id: p.sourceInfo.id,
                },
                ..Default::default()
            };
            if DisplayConfigGetDeviceInfo(&mut source.header) != 0
                || source.viewGdiDeviceName != *device
            {
                continue;
            }
            let mut white = DISPLAYCONFIG_SDR_WHITE_LEVEL {
                header: DISPLAYCONFIG_DEVICE_INFO_HEADER {
                    r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
                    size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
                    adapterId: p.targetInfo.adapterId,
                    id: p.targetInfo.id,
                },
                SDRWhiteLevel: 0,
            };
            if DisplayConfigGetDeviceInfo(&mut white.header) != 0 {
                return None;
            }
            // In thousandths of scRGB's 80 nits.
            return Some(white.SDRWhiteLevel as f32 / 1000.0 * SCRGB_WHITE_NITS);
        }
    }
    None
}

/// What the display showing a surface does with light: its SDR white and
/// its peak, in nits, as last read.
#[derive(Clone, Copy)]
struct DisplayLight {
    white: f32,
    peak: f32,
    read: std::time::Instant,
}
const SWAP_FLAGS: DXGI_SWAP_CHAIN_FLAG = DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT;
/// How long `begin_frame` waits for the swapchain before skipping the frame.
const FRAME_WAIT_MS: u32 = 1000;
/// How many shared textures stay open: a few players' slots.
const OPENED_SHARED: usize = 16;
/// How long a shared texture's copy waits for its writer's fence: far past
/// what a healthy writer takes, short enough that one that never signals
/// costs a dropped picture, not a stalled queue.
const SHARED_WAIT_MS: u32 = 50;

/// A buffer: a CPU-visible resource mapped for its lifetime, the one draws
/// bind now.
struct D3D12Buffer {
    /// Owns the memory `ptr` maps, released on drop.
    resource: ID3D12Resource,
    /// The persistent mapping, `len` bytes.
    ptr: *mut u8,
    len: usize,
    gpu_va: u64,
    /// The fence value of the last submission reading `resource`: the open
    /// recording's when it does.
    read_at: Cell<u64>,
    /// The mappings it was moved off, each with the bytes written since.
    spares: Vec<Spare>,
    /// The buffer's bytes, kept once it has been moved (empty before).
    shadow: Vec<u8>,
    /// For a buffer only the device writes, in the default heap and never
    /// mapped: the submission it was last moved in and the state it was left
    /// in. A buffer decays to the common state when a submission ends.
    device: Option<Cell<(u64, D3D12_RESOURCE_STATES)>>,
    /// Lent to the caller to write in place ([`GpuBackend::mapped_buffer`]):
    /// a `CPU_WRITE` buffer in write-back memory on a cache-coherent UMA
    /// device, so the caller may read back what it wrote at memory speed.
    lent: bool,
}

/// A mapping a buffer was moved off.
struct Spare {
    resource: ID3D12Resource,
    ptr: *mut u8,
    gpu_va: u64,
    /// As [`D3D12Buffer::read_at`].
    read_at: u64,
    /// The bytes written since it was left, `start >= end` for none.
    stale: core::ops::Range<usize>,
}

/// How many spares whose readers finished a buffer keeps.
const SPARES: usize = 2;

/// A texture: a default-heap resource and, for render targets, its view: a
/// render-target view, or for a depth target a depth-stencil view.
struct D3D12Texture {
    resource: ID3D12Resource,
    format: TextureFormat,
    width: u32,
    height: u32,
    rtv: Option<D3D12_CPU_DESCRIPTOR_HANDLE>,
    dsv: Option<D3D12_CPU_DESCRIPTOR_HANDLE>,
    /// Made by `import_external`: written only by copies of external images.
    external: bool,
}

/// A shared texture another device writes, opened on this one, with the
/// fence it signals; named by the holds on it, which it keeps alive.
struct Opened {
    holds: Arc<ExternalHolds>,
    resource: ID3D12Resource,
    fence: ID3D12Fence,
}

/// A registered pipeline and the vertex stride its input layout reads.
struct D3D12Pipeline {
    pso: Pso,
    stride: u32,
    /// The scene built-in, drawn under the scene root signature.
    scene: bool,
    /// A user program's own root signature; `None` for a built-in, drawn under
    /// the shared one.
    program: Option<ProgramRoot>,
    /// A compute kernel's root signature: its four buffers, each a root
    /// shader-resource or unordered-access view.
    compute: Option<ID3D12RootSignature>,
}

/// A pipeline's state object: built, or a standard pipeline building.
enum Pso {
    Ready(ID3D12PipelineState),
    Building(Arc<PsoBuild>),
}

impl Pso {
    /// The state object, built here unless it is built or building already.
    fn get(&self) -> &ID3D12PipelineState {
        match self {
            Pso::Ready(pso) => pso,
            Pso::Building(build) => build.pso(),
        }
    }
}

/// The stages compiled for standard pipelines, by source, entry and stage:
/// a vertex entry several pipelines share compiles once.
type StageCache = Mutex<Vec<CompiledStage>>;

/// A standard pipeline, built by whichever comes first: a build worker, or
/// the first draw that binds it.
struct PsoBuild {
    device: ID3D12Device,
    root: ID3D12RootSignature,
    stages: Arc<StageCache>,
    label: &'static str,
    source: &'static str,
    entries: (&'static str, &'static str),
    elements: Vec<InputElement>,
    fixed: Fixed,
    built: OnceLock<Result<ID3D12PipelineState, String>>,
}

impl crate::pipeline_workers::PipelineBuild for PsoBuild {
    fn build(&self) {
        self.built.get_or_init(|| self.make());
    }
}

impl PsoBuild {
    /// The state object, built here unless built already or building
    /// elsewhere.
    ///
    /// # Panics
    ///
    /// When it does not build.
    fn pso(&self) -> &ID3D12PipelineState {
        match self.built.get_or_init(|| self.make()) {
            Ok(pso) => pso,
            Err(e) => panic!(
                "failed to create the Direct3D 12 pipeline `{}`: {e}",
                self.label
            ),
        }
    }

    fn make(&self) -> Result<ID3D12PipelineState, String> {
        let vs = compile_cached(&self.stages, self.source, self.entries.0, false)?;
        let ps = compile_cached(&self.stages, self.source, self.entries.1, true)?;
        let elements: Vec<D3D12_INPUT_ELEMENT_DESC> = self
            .elements
            .iter()
            .enumerate()
            .map(|(index, e)| D3D12_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(ATTR_SEMANTIC.as_ptr().cast()),
                SemanticIndex: index as u32,
                Format: e.format,
                InputSlot: e.slot,
                AlignedByteOffset: e.offset,
                InputSlotClass: e.class,
                InstanceDataStepRate: e.step,
            })
            .collect();
        create_pso(&self.device, &self.root, &vs, &ps, &elements, self.fixed)
    }
}

/// One vertex input element, at the semantic index its place gives it.
#[derive(Clone, Copy)]
struct InputElement {
    format: DXGI_FORMAT,
    slot: u32,
    offset: u32,
    class: D3D12_INPUT_CLASSIFICATION,
    step: u32,
}

/// `source`'s `entry` compiled for its stage, once for every pipeline that
/// reads it.
fn compile_cached(
    stages: &StageCache,
    source: &'static str,
    entry: &'static str,
    pixel: bool,
) -> Result<ID3DBlob, String> {
    let key = |c: &CompiledStage| {
        c.source == source.as_ptr() as usize
            && c.entry == entry.as_ptr() as usize
            && c.pixel == pixel
    };
    let cached = stages
        .lock()
        .ok()
        .and_then(|stages| stages.iter().find(|c| key(c)).map(|c| c.blob.clone()));
    if let Some(blob) = cached {
        return Ok(blob);
    }
    let blob = compile_stage(source, entry, pixel)?;
    if let Ok(mut stages) = stages.lock()
        && !stages.iter().any(key)
    {
        stages.push(CompiledStage {
            source: source.as_ptr() as usize,
            entry: entry.as_ptr() as usize,
            pixel,
            blob: blob.clone(),
        });
    }
    Ok(blob)
}

/// The root signature a user program is drawn under.
struct ProgramRoot {
    signature: ID3D12RootSignature,
    /// Samplers the program reads: two read the bind group's sampler pair.
    samplers: u32,
    /// The uniforms are a root constant-buffer view on the bind group's uniform
    /// buffer rather than root constants.
    uniform_buffer: bool,
}

/// A sampler: its own heap slot and the description that filled it.
struct D3D12Sampler {
    slot: u32,
    desc: D3D12_SAMPLER_DESC,
}

/// Two samplers written side by side for a program's two-sampler table,
/// shared by every bind group naming the same pair.
struct SamplerPair {
    samplers: [SamplerId; 2],
    slot: u32,
    refs: u32,
}

/// A bind group: its SRV-heap unit and sampler-heap slots.
#[derive(Clone, Copy)]
struct D3D12BindGroup {
    /// 0 (the null pair) when the group binds no texture.
    srv_unit: u32,
    /// Owned by the group, returned to the free list when it is reclaimed.
    owns_unit: bool,
    /// The first sampler's own slot.
    sampler_slot: u32,
    /// The group's two samplers and the heap slots holding them side by side,
    /// for a program that reads both.
    sampler_pair: Option<([SamplerId; 2], u32)>,
    /// The uniform buffer a user program with a large uniform block reads.
    uniform: Option<BufferId>,
    /// A scene draw's slots.
    scene: Option<SceneGroup>,
}

/// A scene bind group's slots: its uniform buffers, the first of the SRV
/// units its textures span, and its samplers side by side.
#[derive(Clone, Copy)]
struct SceneGroup {
    uniforms: [Option<BufferId>; scene::UNIFORM_SLOTS],
    srv_unit: u32,
    samplers: ([SamplerId; scene::SAMPLER_SLOTS], u32),
}

/// A scene bind group's samplers written side by side, shared by every
/// group naming the same ones.
struct SamplerRun {
    samplers: [SamplerId; scene::SAMPLER_SLOTS],
    slot: u32,
    refs: u32,
}

/// A window surface and its swapchain.
struct D3D12Surface {
    swapchain: IDXGISwapChain3,
    /// Signalled when the swapchain can accept another frame.
    waitable: HANDLE,
    /// A wait on `waitable` has been consumed and no present has followed.
    waited: bool,
    buffers: Vec<ID3D12Resource>,
    rtvs: [D3D12_CPU_DESCRIPTOR_HANDLE; SWAP_BUFFERS as usize],
    /// The size the platform last asked for, in physical pixels.
    width: u32,
    height: u32,
    /// The size the buffers were built at.
    extent: (u32, u32),
    /// The buffers must be rebuilt before the next frame.
    stale: bool,
    /// Presents so far, and the present count at which each buffer was last
    /// presented (`0`: never since it was built): a flip-sequential buffer
    /// keeps what it showed, so the frame drawn into it next is that many
    /// presents newer.
    presents: u64,
    presented: [u64; SWAP_BUFFERS as usize],
    /// The composition tree showing a window over a system material, kept
    /// alive with the swapchain it shows.
    _composition: Option<Composition>,
    /// When the swapchain expects its next frame on screen, for the window.
    timing: PresentTiming,
    /// The space the compositor reads the buffers through.
    space: ColorSpace,
    /// The display's light, while the surface is extended.
    light: std::cell::Cell<Option<DisplayLight>>,
}

/// Reads a swapchain's frame statistics after each present and reports to
/// the window when its next frame is expected on screen.
struct PresentTiming {
    /// The window's report; null when it takes none. Alive as long as the
    /// window, which outlives the surface.
    feedback: *const PresentFeedback,
    /// Performance-counter ticks a second.
    freq: i64,
    /// The last vblank sample: its refresh count and counter time.
    sync: Option<(u32, i64)>,
    /// Counter ticks per refresh, smoothed over samples; `0.0` until two
    /// samples a refresh or more apart came.
    period: f64,
}

impl PresentTiming {
    fn new(feedback: *const PresentFeedback) -> Self {
        let mut freq = 0i64;
        // SAFETY: writes one `i64` through a live pointer.
        let _ =
            unsafe { windows::Win32::System::Performance::QueryPerformanceFrequency(&mut freq) };
        Self {
            feedback,
            freq,
            sync: None,
            period: 0.0,
        }
    }

    fn feedback(&self) -> Option<&PresentFeedback> {
        // SAFETY: a non-null report lives as long as its window, which
        // outlives the surface holding this.
        unsafe { self.feedback.as_ref() }
    }

    /// The statistics no longer follow from the last sample (a mode change,
    /// a new output): measure the refresh again.
    fn reset(&mut self) {
        self.sync = None;
        self.period = 0.0;
        if let Some(feedback) = self.feedback() {
            feedback.clear();
        }
    }

    /// Reads `swapchain`'s statistics right after a present and reports when
    /// the frame after it is expected on screen: the frames queued since the
    /// last one shown each take a refresh. A swapchain without statistics
    /// (one DWM composes in a window) reports nothing, and the frame clock
    /// samples at the frame's start.
    fn after_present(&mut self, swapchain: &IDXGISwapChain3) {
        if self.feedback.is_null() || self.freq <= 0 {
            return;
        }
        let mut stats = DXGI_FRAME_STATISTICS::default();
        // SAFETY: `stats` is a live out-parameter; querying a live swapchain
        // has no other preconditions.
        let read = unsafe { swapchain.GetFrameStatistics(&mut stats) }
            .and_then(|()| unsafe { swapchain.GetLastPresentCount() });
        let last = match read {
            Ok(last) => last,
            Err(e) if e.code() == DXGI_ERROR_FRAME_STATISTICS_DISJOINT => {
                self.reset();
                return;
            }
            Err(_) => {
                self.unknown();
                return;
            }
        };
        if stats.SyncQPCTime <= 0 || stats.PresentCount == 0 {
            self.unknown();
            return;
        }
        let sample = (stats.SyncRefreshCount, stats.SyncQPCTime);
        match self.sync {
            Some((refresh, qpc)) => {
                let refreshes = stats.SyncRefreshCount.wrapping_sub(refresh);
                // Samples a refresh or more apart measure it; nearer ones
                // keep the older sample for a longer baseline.
                if refreshes > 0 {
                    if refreshes < 1024 && stats.SyncQPCTime > qpc {
                        let measured = (stats.SyncQPCTime - qpc) as f64 / f64::from(refreshes);
                        self.period = match self.period {
                            p if p > 0.0 => p + (measured - p) * 0.125,
                            _ => measured,
                        };
                    }
                    self.sync = Some(sample);
                }
            }
            None => self.sync = Some(sample),
        }
        if self.period <= 0.0 {
            return;
        }
        // Frames presented after the one last shown, the next included.
        let queued = last.wrapping_add(1).wrapping_sub(stats.PresentCount) as i32;
        if !(1..=SWAP_BUFFERS as i32 + 1).contains(&queued) {
            self.unknown();
            return;
        }
        let refresh = stats.PresentRefreshCount.wrapping_add(queued as u32);
        let from_sync = refresh.wrapping_sub(stats.SyncRefreshCount) as i32;
        let target = stats.SyncQPCTime as f64 + f64::from(from_sync) * self.period;
        let ns = 1e9 / self.freq as f64;
        if let Some(feedback) = self.feedback() {
            feedback.publish((target * ns) as u64, (self.period * ns) as u64);
        }
    }

    fn unknown(&self) {
        if let Some(feedback) = self.feedback() {
            feedback.clear();
        }
    }
}

/// A DirectComposition visual holding a swapchain as a window's content: its
/// premultiplied alpha composites over what the compositor draws behind.
struct Composition {
    _device: IDCompositionDevice,
    _target: IDCompositionTarget,
    _visual: IDCompositionVisual,
}

/// Whether `hwnd` has no redirection surface: a window over a system
/// material, which shows its frames through DirectComposition.
fn composed(hwnd: HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, WS_EX_NOREDIRECTIONBITMAP,
    };
    // SAFETY: reading a live window's extended style.
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    style & WS_EX_NOREDIRECTIONBITMAP.0 != 0
}

/// An upload-heap buffer texture uploads are copied out of.
struct StagingChunk {
    resource: ID3D12Resource,
    ptr: *mut u8,
    size: u64,
}

/// A frame slot's upload arena: chunks filled front to back, rewound when the
/// slot is reopened (its previous submission has then finished reading them).
#[derive(Default)]
struct Staging {
    chunks: Vec<StagingChunk>,
    current: usize,
    cursor: u64,
    /// The rounds in a row that staged no more than one standard chunk.
    quiet: u32,
}

impl Staging {
    /// Rewinds the arena for the slot's next round, once the round before
    /// it has finished on the GPU. After [`STAGING_QUIET`] light rounds in a
    /// row, what a large upload grew it by goes: the chunks it hands back,
    /// all but a first one of the standard size.
    fn rewind(&mut self) -> Vec<StagingChunk> {
        let used = match self.chunks.get(self.current) {
            Some(_) => {
                self.chunks[..self.current]
                    .iter()
                    .map(|c| c.size)
                    .sum::<u64>()
                    + self.cursor
            }
            None => 0,
        };
        self.current = 0;
        self.cursor = 0;
        self.quiet = match used <= STAGING_CHUNK {
            true => self.quiet.saturating_add(1),
            false => 0,
        };
        let grown =
            self.chunks.len() > 1 || self.chunks.first().is_some_and(|c| c.size > STAGING_CHUNK);
        if self.quiet < STAGING_QUIET || !grown {
            return Vec::new();
        }
        self.quiet = 0;
        let keep = usize::from(self.chunks.first().is_some_and(|c| c.size == STAGING_CHUNK));
        self.chunks.split_off(keep)
    }
}

/// Everything one in-flight frame owns.
struct FrameSlot {
    upload_alloc: ID3D12CommandAllocator,
    draw_alloc: ID3D12CommandAllocator,
    upload: ID3D12GraphicsCommandList,
    draw: ID3D12GraphicsCommandList,
    /// `[upload, draw]` as base command lists, for `ExecuteCommandLists`.
    lists: [Option<ID3D12CommandList>; 2],
    /// The fence value the slot's last submission signals (0: none yet).
    fence_value: u64,
    /// The oldest epoch the last submission's commands were recorded in.
    epoch: Epoch,
    staging: Staging,
    /// Whether the open recording stamped its start in the clock.
    clocking: bool,
    /// The frame epoch the last submission timed, until its time is read.
    timed: Option<u64>,
}

/// The queue's timestamp queries, two per frame slot — where the slot's
/// recording began and where its last pass ended — resolved into a
/// readback buffer the CPU reads once the slot's fence passes.
struct Clock {
    heap: ID3D12QueryHeap,
    readback: ID3D12Resource,
    /// `readback`, mapped for as long as it lives.
    stamps: *const u64,
    /// Ticks per second.
    frequency: u64,
    on: bool,
    /// Frames timed and read, waiting for the profiler: epoch and ns.
    read: Vec<(u64, u64)>,
}

impl Clock {
    /// The most read times kept for a profiler that stopped asking.
    const KEPT: usize = 64;

    /// Reads the time slot `index` took, if its finished submission timed a
    /// frame.
    fn read(&mut self, slot: &mut FrameSlot, index: usize) {
        let Some(epoch) = slot.timed.take() else {
            return;
        };
        // SAFETY: the slot's submission resolved its two stamps into
        // `readback` and has completed; the mapping covers every slot's pair.
        let (start, end) = unsafe {
            (
                self.stamps.add(2 * index).read_volatile(),
                self.stamps.add(2 * index + 1).read_volatile(),
            )
        };
        if end > start && self.read.len() < Self::KEPT {
            let nanos = u128::from(end - start) * 1_000_000_000 / u128::from(self.frequency);
            self.read.push((epoch, nanos as u64));
        }
    }
}

/// Which root signature a pipeline draws under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Root {
    /// The built-ins' shared one, uniforms as root constants.
    Shared,
    /// The scene built-in's, uniforms as a root constant-buffer view.
    Scene,
    /// A user program's own.
    Program(PipelineId),
}

/// What a pass's recording has bound so far.
#[derive(Default)]
struct Bound {
    pipeline: Option<PipelineId>,
    /// The root signature this pass has set; `None` until its first draw, since
    /// the list still holds whichever one the pass before it left.
    root: Option<Root>,
    /// The bind group and whether its sampler pair is bound.
    group: Option<(BindGroupId, bool)>,
}

/// The frame between `begin_frame` and `present`.
#[derive(Debug, Clone, Copy)]
struct Acquired {
    surface: SurfaceId,
    image: u32,
    /// Whether the draw list has moved the back buffer to `RENDER_TARGET`.
    in_rt: bool,
}

/// A compiled shader stage, cached by the program text it came from.
struct CompiledStage {
    source: usize,
    entry: usize,
    pixel: bool,
    blob: ID3DBlob,
}

/// A shader-visible descriptor heap with its handle arithmetic.
struct GpuHeap {
    heap: ID3D12DescriptorHeap,
    cpu: D3D12_CPU_DESCRIPTOR_HANDLE,
    gpu: D3D12_GPU_DESCRIPTOR_HANDLE,
    increment: u32,
}

impl GpuHeap {
    fn cpu(&self, index: u32) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        D3D12_CPU_DESCRIPTOR_HANDLE {
            ptr: self.cpu.ptr + index as usize * self.increment as usize,
        }
    }

    fn gpu(&self, index: u32) -> D3D12_GPU_DESCRIPTOR_HANDLE {
        D3D12_GPU_DESCRIPTOR_HANDLE {
            ptr: self.gpu.ptr + index as u64 * self.increment as u64,
        }
    }
}

/// The Direct3D 12 backend.
pub struct D3D12Backend {
    factory: IDXGIFactory6,
    device: ID3D12Device,
    queue: ID3D12CommandQueue,
    info_queue: Option<ID3D12InfoQueue>,
    /// Errors the debug layer has reported, accumulated as they are drained.
    validation_errors: Cell<u32>,
    /// Set once a present reports the device removed or reset.
    lost: bool,
    /// The buffer of `QUAD_INDICES` generated draws index, made on first encode.
    quad_indices: Option<BufferId>,
    root_signature: ID3D12RootSignature,
    /// The scene built-in's root signature: the shared one with its uniforms
    /// a constant-buffer view on the bind group's uniform buffer.
    scene_root_signature: ID3D12RootSignature,
    /// The command signature an indirect indexed draw executes through.
    draw_indexed: ID3D12CommandSignature,
    srv_heap: GpuHeap,
    sampler_heap: GpuHeap,
    /// Both shader-visible heaps, as `SetDescriptorHeaps` takes them.
    heaps: [Option<ID3D12DescriptorHeap>; 2],
    srv_free: Vec<u32>,
    srv_next: u32,
    sampler_free: Vec<u32>,
    sampler_next: u32,
    rtv_heaps: Vec<ID3D12DescriptorHeap>,
    rtv_free: Vec<D3D12_CPU_DESCRIPTOR_HANDLE>,
    rtv_increment: u32,
    /// The damage rectangles of the present under way, reused.
    present_rects: Vec<RECT>,
    dsv_heaps: Vec<ID3D12DescriptorHeap>,
    dsv_free: Vec<D3D12_CPU_DESCRIPTOR_HANDLE>,
    dsv_increment: u32,
    /// Buffers live in the GPU-upload heap (resizable BAR) rather than the
    /// upload heap.
    gpu_upload_heap: bool,
    /// The device shares cache-coherent memory with the CPU: `CPU_WRITE`
    /// buffers lie in write-back memory, lent to be written in place.
    lends_buffers: bool,
    shader_cache: Arc<StageCache>,
    /// The threads building standard pipelines, started with the first.
    workers: Option<PipelineWorkers<PsoBuild>>,
    fence: ID3D12Fence,
    fence_event: HANDLE,
    /// The event a shared texture's copy waits on its writer's fence with.
    shared_event: HANDLE,
    /// The last value signalled on `fence`.
    fence_value: u64,
    slots: [FrameSlot; FRAMES_IN_FLIGHT],
    /// The slot being recorded or next to record.
    slot: usize,
    /// The epoch the open recording was begun in, if one is open.
    recording: Option<Epoch>,
    acquired: Option<Acquired>,
    buffers: SlotMap<D3D12Buffer>,
    textures: SlotMap<D3D12Texture>,
    /// Each sampler's slot in the sampler heap.
    samplers: SlotMap<D3D12Sampler>,
    sampler_pairs: Vec<SamplerPair>,
    /// Freed pair slots (the first of two adjacent slots).
    sampler_pair_free: Vec<u32>,
    sampler_runs: Vec<SamplerRun>,
    sampler_run_free: Vec<u32>,
    /// Freed spans of [`SCENE_SRV_UNITS`] units.
    srv_span_free: Vec<u32>,
    bind_groups: SlotMap<D3D12BindGroup>,
    pipelines: SlotMap<D3D12Pipeline>,
    surfaces: SlotMap<D3D12Surface>,
    caps: Caps,
    retire_queue: RetireQueue,
    current_epoch: Epoch,
    reclaim_scratch: Vec<Retired>,
    /// The frame clock, on a queue that takes timestamps.
    clock: Option<Clock>,
    /// The shared textures opened lately, the latest last.
    opened: Vec<Opened>,
    /// Holds on shared textures, each let go once the epoch it was copied
    /// in completes; the texture and fence the copy reads are kept alive as
    /// long, opened or not.
    held: Vec<(Epoch, ExternalHold, ID3D12Resource, ID3D12Fence)>,
}

/// A device and the factory it came from.
struct OpenedDevice {
    factory: IDXGIFactory6,
    device: ID3D12Device,
    /// Whether the debug layer was asked for, and whether it is on.
    debug: bool,
    debug_active: bool,
}

/// The device [`prewarm`] is opening on a thread of its own.
static OPENING: std::sync::Mutex<Option<std::thread::JoinHandle<Option<OpenedDevice>>>> =
    std::sync::Mutex::new(None);

/// Opens a device on the best adapter, with the debug layer if `debug` and
/// the layer is installed.
fn open_device(debug: bool) -> Option<OpenedDevice> {
    let mut debug_active = false;
    if debug {
        let mut layer: Option<ID3D12Debug> = None;
        // SAFETY: querying the debug interface has no preconditions; enabling
        // it before the device is created is the documented order.
        unsafe {
            if D3D12GetDebugInterface(&mut layer).is_ok()
                && let Some(layer) = &layer
            {
                layer.EnableDebugLayer();
                debug_active = true;
            }
        }
    }
    // SAFETY: factory creation has no preconditions; the debug flag needs
    // the debug DXGI runtime, so creation falls back without it.
    let factory: IDXGIFactory6 = unsafe {
        let flags = if debug_active {
            DXGI_CREATE_FACTORY_DEBUG
        } else {
            DXGI_CREATE_FACTORY_FLAGS(0)
        };
        CreateDXGIFactory2(flags)
            .or_else(|_| CreateDXGIFactory2(DXGI_CREATE_FACTORY_FLAGS(0)))
            .ok()?
    };
    let device = create_device(&factory)?;
    Some(OpenedDevice {
        factory,
        device,
        debug,
        debug_active,
    })
}

/// Starts opening the device on a thread of its own, for the first
/// [`D3D12Backend::try_new`] to take: the driver loads while the loop's
/// thread brings the app and its first window up. A second call while one is
/// opening does nothing.
#[cfg(not(any(feature = "headless", feature = "cpu")))]
pub(crate) fn prewarm() {
    let Ok(mut opening) = OPENING.lock() else {
        return;
    };
    if opening.is_none() {
        *opening = std::thread::Builder::new()
            .name("viso-gpu-open".into())
            .spawn(|| open_device(std::env::var_os("VISO_D3D12_DEBUG").is_some()))
            .ok();
    }
}

/// The device [`prewarm`] opened, waiting for it to finish; `None` when none
/// was asked for, or it found no device.
fn take_opened() -> Option<OpenedDevice> {
    let opening = OPENING.lock().ok()?.take()?;
    opening.join().ok().flatten()
}

impl Default for D3D12Backend {
    fn default() -> Self {
        Self::new()
    }
}

impl D3D12Backend {
    /// Create the backend on the best available Direct3D 12 adapter.
    ///
    /// # Panics
    /// Panics if no adapter (not even WARP) supports Direct3D 12.
    pub fn new() -> Self {
        Self::try_new().expect("no usable Direct3D 12 device")
    }

    /// Removes the device, as a driver reset would: the next present reports
    /// it removed and the backend [`is_lost`](GpuBackend::is_lost). For
    /// exercising the recovery on a real device.
    pub fn remove_device(&mut self) {
        if let Ok(device) = self.device.cast::<ID3D12Device5>() {
            // SAFETY: removing the device has no preconditions; every later
            // call on it fails with `DXGI_ERROR_DEVICE_REMOVED`, as after a
            // real removal.
            unsafe { device.RemoveDevice() };
        }
    }

    /// Create the backend, or `None` if Direct3D 12 is unavailable. Enables the
    /// debug layer when `VISO_D3D12_DEBUG` is set and the layer is installed.
    pub fn try_new() -> Option<Self> {
        Self::try_new_with(std::env::var_os("VISO_D3D12_DEBUG").is_some())
    }

    /// Create the backend, with the debug layer if `debug` and the layer is
    /// installed (the Graphics Tools optional feature). Errors it reports are
    /// counted by [`validation_errors`](Self::validation_errors).
    pub fn try_new_with(debug: bool) -> Option<Self> {
        let opened = match take_opened() {
            Some(opened) if opened.debug == debug => Some(opened),
            _ => None,
        };
        let OpenedDevice {
            factory,
            device,
            debug_active,
            ..
        } = match opened {
            Some(opened) => opened,
            None => open_device(debug)?,
        };

        let info_queue = if debug_active {
            device.cast::<ID3D12InfoQueue>().ok()
        } else {
            None
        };
        // SAFETY: plain object creation on a live device with descriptions that
        // borrow locals for the duration of each call.
        let (queue, fence, fence_event, shared_event) = unsafe {
            let queue: ID3D12CommandQueue = device
                .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                    Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                    ..Default::default()
                })
                .ok()?;
            let fence: ID3D12Fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).ok()?;
            let event = CreateEventW(None, false, false, PCWSTR::null()).ok()?;
            let shared = CreateEventW(None, false, false, PCWSTR::null()).ok()?;
            (queue, fence, event, shared)
        };
        let root_signature = create_root_signature(&device);
        let scene_root_signature = serialize_scene_root_signature(&device).unwrap_or_else(|e| {
            panic!("failed to create the Direct3D 12 scene root signature: {e}")
        });
        let draw_indexed = create_draw_indexed_signature(&device)?;
        let srv_heap = create_gpu_heap(
            &device,
            D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
            SRV_UNITS * SRV_UNIT,
        );
        let sampler_heap =
            create_gpu_heap(&device, D3D12_DESCRIPTOR_HEAP_TYPE_SAMPLER, SAMPLER_SLOTS);
        let heaps = [Some(srv_heap.heap.clone()), Some(sampler_heap.heap.clone())];
        // SAFETY: the null SRVs and the default sampler pair are written into
        // the first unit and slots of heaps just created with room for them.
        unsafe {
            let null = null_srv_desc();
            for i in 0..SRV_UNIT {
                device.CreateShaderResourceView(None, Some(&null), srv_heap.cpu(i));
            }
            for i in 0..2 {
                device.CreateSampler(
                    &sampler_desc(&SamplerDesc::LINEAR_CLAMP),
                    sampler_heap.cpu(i),
                );
            }
        }
        let gpu_upload_heap = supports_gpu_upload_heap(&device);
        let lends_buffers = is_cache_coherent_uma(&device);
        // SAFETY: querying a descriptor size has no preconditions.
        let (rtv_increment, dsv_increment) = unsafe {
            (
                device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_RTV),
                device.GetDescriptorHandleIncrementSize(D3D12_DESCRIPTOR_HEAP_TYPE_DSV),
            )
        };
        let slots = std::array::from_fn(|_| create_frame_slot(&device));
        let sampled = sampled_formats(&device);

        let mut backend = Self {
            factory,
            device,
            queue,
            info_queue,
            validation_errors: Cell::new(0),
            lost: false,
            quad_indices: None,
            root_signature,
            scene_root_signature,
            draw_indexed,
            srv_heap,
            sampler_heap,
            heaps,
            srv_free: Vec::new(),
            srv_next: 1,
            sampler_free: Vec::new(),
            sampler_next: 2,
            rtv_heaps: Vec::new(),
            rtv_free: Vec::new(),
            rtv_increment,
            present_rects: Vec::new(),
            dsv_heaps: Vec::new(),
            dsv_free: Vec::new(),
            dsv_increment,
            gpu_upload_heap,
            lends_buffers,
            shader_cache: Arc::default(),
            workers: None,
            fence,
            fence_event,
            shared_event,
            fence_value: 0,
            slots,
            slot: 0,
            recording: None,
            acquired: None,
            buffers: SlotMap::new(),
            textures: SlotMap::new(),
            samplers: SlotMap::new(),
            sampler_pairs: Vec::new(),
            sampler_pair_free: Vec::new(),
            sampler_runs: Vec::new(),
            sampler_run_free: Vec::new(),
            srv_span_free: Vec::new(),
            bind_groups: SlotMap::new(),
            pipelines: SlotMap::new(),
            surfaces: SlotMap::new(),
            caps: Caps {
                max_texture_size: D3D12_REQ_TEXTURE2D_U_OR_V_DIMENSION,
                presents_to_display: true,
                keeps_frames: true,
                compute_dispatch: true,
                bindless_texture_slots: 0,
                indirect_draw: true,
                program_instance_align: 4,
                coverage_paths: false,
                encodes_packed: false,
                renders_half_float: true,
                texture_arrays: false,
                multiview: false,
                depth_2d: false,
                dual_source_blend: true,
                sampled,
            },
            retire_queue: RetireQueue::new(),
            // Work recorded before the first frame belongs to epoch 1, so
            // "done through epoch 0" never covers work still in flight.
            current_epoch: Epoch::START.next(),
            reclaim_scratch: Vec::new(),
            clock: None,
            opened: Vec::new(),
            held: Vec::new(),
        };
        backend.clock = backend.create_clock();
        Some(backend)
    }

    /// The frame clock, if the queue takes timestamps.
    fn create_clock(&self) -> Option<Clock> {
        // SAFETY: querying a live queue has no preconditions.
        let frequency = unsafe { self.queue.GetTimestampFrequency() }.ok()?;
        if frequency == 0 {
            return None;
        }
        let count = 2 * FRAMES_IN_FLIGHT as u32;
        let mut heap: Option<ID3D12QueryHeap> = None;
        // SAFETY: the description borrows a local for the call.
        unsafe {
            self.device
                .CreateQueryHeap(
                    &D3D12_QUERY_HEAP_DESC {
                        Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP,
                        Count: count,
                        NodeMask: 0,
                    },
                    &mut heap,
                )
                .ok()?;
        }
        let readback = self.create_buffer_resource(
            D3D12_HEAP_TYPE_READBACK,
            D3D12_RESOURCE_STATE_COPY_DEST,
            u64::from(count) * 8,
        );
        let mut ptr: *mut c_void = core::ptr::null_mut();
        // SAFETY: a readback buffer may stay mapped while the GPU writes it;
        // the CPU reads a slot's stamps only after its fence passes.
        unsafe { readback.Map(0, None, Some(&mut ptr)) }.ok()?;
        Some(Clock {
            heap: heap?,
            readback,
            stamps: ptr.cast(),
            frequency,
            on: false,
            read: Vec::new(),
        })
    }

    /// How many errors the debug layer has reported (always 0 without it).
    /// Drains the layer's message queue, printing every message it held.
    pub fn validation_errors(&self) -> u32 {
        let Some(queue) = &self.info_queue else {
            return 0;
        };
        // SAFETY: each message is read into a buffer of the length the queue
        // reported for it, 8-byte aligned for `D3D12_MESSAGE`; the description
        // pointer and length it holds lie inside that buffer.
        unsafe {
            for i in 0..queue.GetNumStoredMessages() {
                let mut len = 0usize;
                if queue.GetMessage(i, None, &mut len).is_err() || len == 0 {
                    continue;
                }
                let mut storage = vec![0u64; len.div_ceil(8)];
                let msg = storage.as_mut_ptr().cast::<D3D12_MESSAGE>();
                if queue.GetMessage(i, Some(msg), &mut len).is_err() {
                    continue;
                }
                let m = &*msg;
                let text = core::slice::from_raw_parts(
                    m.pDescription,
                    m.DescriptionByteLength.saturating_sub(1),
                );
                if m.Severity == D3D12_MESSAGE_SEVERITY_ERROR
                    || m.Severity == D3D12_MESSAGE_SEVERITY_CORRUPTION
                {
                    self.validation_errors.set(self.validation_errors.get() + 1);
                }
                eprintln!("d3d12 debug layer: {}", String::from_utf8_lossy(text));
            }
            queue.ClearStoredMessages();
        }
        self.validation_errors.get()
    }

    /// Whether the debug layer is active on this backend.
    pub fn validation_enabled(&self) -> bool {
        self.info_queue.is_some()
    }

    /// Number of resources parked in the retire queue awaiting GPU completion.
    pub fn retired_count(&self) -> usize {
        self.retire_queue.len()
    }

    /// Read back a texture's full contents (row-major, tightly packed at the
    /// format's native texel size), blocking until the GPU has finished every
    /// earlier command. A verification path, never a frame path.
    ///
    /// # Panics
    /// Panics while a surface frame is open (its commands cannot be submitted
    /// before `present`).
    pub fn read_texture(&mut self, id: TextureId) -> Vec<u8> {
        assert!(
            self.acquired.is_none(),
            "read_texture between begin_frame and present"
        );
        self.ensure_recording();
        let t = self.texture(id);
        let (width, height) = (t.width, t.height);
        let resource = t.resource.clone();
        let row = t.format.row_bytes(width) as u32;
        let height = t.format.block_rows(height);
        let pitch = row.next_multiple_of(PITCH_ALIGN);
        let size = pitch as u64 * height as u64;
        let readback = self.create_buffer_resource(
            D3D12_HEAP_TYPE_READBACK,
            D3D12_RESOURCE_STATE_COPY_DEST,
            size,
        );
        let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: dxgi_format(self.texture(id).format),
                Width: width,
                Height: height,
                Depth: 1,
                RowPitch: pitch,
            },
        };
        let cmd = self.slots[self.slot].draw.clone();
        // SAFETY: `cmd` is recording; the texture rests in `TEXTURE_REST` and
        // returns to it; the read-back buffer holds the whole pitched footprint.
        unsafe {
            cmd.ResourceBarrier(&[transition(
                &resource,
                TEXTURE_REST,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            cmd.CopyTextureRegion(
                &placed_location(&readback, footprint),
                0,
                0,
                0,
                &subresource_location(&resource),
                None,
            );
            cmd.ResourceBarrier(&[transition(
                &resource,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
                TEXTURE_REST,
            )]);
        }
        let slot = self.slot;
        self.submit();
        self.wait_for(self.slots[slot].fence_value);
        let mut out = vec![0u8; row as usize * height as usize];
        // SAFETY: the submission that wrote the buffer has completed; the
        // mapping covers `size` bytes, of which each of the `height` rows reads
        // `row` bytes at its pitched offset.
        unsafe {
            let mut ptr: *mut c_void = core::ptr::null_mut();
            let range = D3D12_RANGE {
                Begin: 0,
                End: size as usize,
            };
            readback
                .Map(0, Some(&range), Some(&mut ptr))
                .expect("map the read-back buffer");
            let src = ptr.cast::<u8>();
            for y in 0..height as usize {
                core::ptr::copy_nonoverlapping(
                    src.add(y * pitch as usize),
                    out.as_mut_ptr().add(y * row as usize),
                    row as usize,
                );
            }
            readback.Unmap(0, Some(&D3D12_RANGE::default()));
        }
        self.reclaim_completed();
        out
    }

    fn buffer(&self, id: BufferId) -> &D3D12Buffer {
        self.buffers
            .get(id.into())
            .expect("buffer handle does not resolve")
    }

    /// [`buffer`](Self::buffer) for a draw the open recording records.
    fn bound(&self, id: BufferId) -> &D3D12Buffer {
        let buffer = self.buffer(id);
        buffer.read_at.set(self.fence_value + 1);
        buffer
    }

    fn texture(&self, id: TextureId) -> &D3D12Texture {
        self.textures
            .get(id.into())
            .expect("texture handle does not resolve")
    }

    fn surface(&self, id: SurfaceId) -> &D3D12Surface {
        self.surfaces
            .get(id.into())
            .expect("surface handle does not resolve")
    }

    fn surface_mut(&mut self, id: SurfaceId) -> &mut D3D12Surface {
        self.surfaces
            .get_mut(id.into())
            .expect("surface handle does not resolve")
    }

    /// A committed buffer resource of `size` bytes in `heap`, created in `state`.
    fn create_buffer_resource(
        &self,
        heap: D3D12_HEAP_TYPE,
        state: D3D12_RESOURCE_STATES,
        size: u64,
    ) -> ID3D12Resource {
        self.create_buffer_resource_with(heap, state, size, D3D12_RESOURCE_FLAG_NONE)
    }

    /// As [`create_buffer_resource`](Self::create_buffer_resource), with `flags`.
    fn create_buffer_resource_with(
        &self,
        heap: D3D12_HEAP_TYPE,
        state: D3D12_RESOURCE_STATES,
        size: u64,
        flags: D3D12_RESOURCE_FLAGS,
    ) -> ID3D12Resource {
        let props = D3D12_HEAP_PROPERTIES {
            Type: heap,
            ..Default::default()
        };
        self.committed_buffer(&props, state, size, flags)
    }

    /// A committed buffer of `size` bytes in a heap of `props`.
    fn committed_buffer(
        &self,
        props: &D3D12_HEAP_PROPERTIES,
        state: D3D12_RESOURCE_STATES,
        size: u64,
        flags: D3D12_RESOURCE_FLAGS,
    ) -> ID3D12Resource {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size.max(1),
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            Flags: flags,
            ..Default::default()
        };
        let mut resource: Option<ID3D12Resource> = None;
        // SAFETY: the descriptions borrow locals for the call; a buffer takes
        // no clear value.
        unsafe {
            self.device
                .CreateCommittedResource(
                    props,
                    D3D12_HEAP_FLAG_NONE,
                    &desc,
                    state,
                    None,
                    &mut resource,
                )
                .expect("failed to create a Direct3D 12 buffer");
        }
        resource.expect("CreateCommittedResource returned no resource")
    }

    /// A buffer of `size` bytes in write-back memory of the device's own
    /// pool, persistently mapped: on a cache-coherent UMA device, memory the
    /// CPU caches and the GPU reads as its own.
    fn create_lent(&self, size: u64) -> (ID3D12Resource, *mut u8) {
        let props = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_CUSTOM,
            CPUPageProperty: D3D12_CPU_PAGE_PROPERTY_WRITE_BACK,
            MemoryPoolPreference: D3D12_MEMORY_POOL_L0,
            ..Default::default()
        };
        let resource = self.committed_buffer(
            &props,
            D3D12_RESOURCE_STATE_COMMON,
            size,
            D3D12_RESOURCE_FLAG_NONE,
        );
        let mut ptr: *mut c_void = core::ptr::null_mut();
        // SAFETY: the resource is a CPU-visible buffer, mapped whole until it
        // is released; the caller reads back only what it wrote.
        unsafe {
            resource
                .Map(0, None, Some(&mut ptr))
                .expect("failed to map a Direct3D 12 buffer");
        }
        (resource, ptr.cast())
    }

    /// An upload-heap buffer of `size` bytes, persistently mapped.
    fn create_mapped(&self, heap: D3D12_HEAP_TYPE, size: u64) -> (ID3D12Resource, *mut u8) {
        let state = if heap == D3D12_HEAP_TYPE_UPLOAD {
            D3D12_RESOURCE_STATE_GENERIC_READ
        } else {
            D3D12_RESOURCE_STATE_COMMON
        };
        let resource = self.create_buffer_resource(heap, state, size);
        let mut ptr: *mut c_void = core::ptr::null_mut();
        // SAFETY: the resource is a CPU-visible buffer; a buffer's bytes are
        // read back once, when it is first moved, so no read range is given.
        // It stays mapped until released.
        unsafe {
            resource
                .Map(0, None, Some(&mut ptr))
                .expect("failed to map a Direct3D 12 buffer");
        }
        (resource, ptr.cast())
    }

    /// Block until the fence reaches `value`.
    fn wait_for(&self, value: u64) {
        // SAFETY: the fence and event are live; the event is auto-reset and
        // armed for `value` before the wait.
        unsafe {
            if self.fence.GetCompletedValue() >= value {
                return;
            }
            self.fence
                .SetEventOnCompletion(value, self.fence_event)
                .expect("arm the frame fence event");
            WaitForSingleObject(self.fence_event, INFINITE);
        }
    }

    /// Block until every submission so far has completed.
    fn wait_idle(&mut self) {
        self.fence_value += 1;
        // SAFETY: signalling a live fence from the queue has no preconditions.
        unsafe {
            let _ = self.queue.Signal(&self.fence, self.fence_value);
        }
        self.wait_for(self.fence_value);
    }

    /// Open the current slot's command lists if they are not recording: wait
    /// for the slot's previous submission, reset its allocators and staging, and
    /// bind the root signature, heaps and default tables on the draw list.
    fn ensure_recording(&mut self) {
        if self.recording.is_some() {
            return;
        }
        self.wait_for(self.slots[self.slot].fence_value);
        let slot = &mut self.slots[self.slot];
        if let Some(clock) = &mut self.clock {
            clock.read(slot, self.slot);
        }
        let zeros = [0u32; InlineUniforms::MAX / 4];
        // SAFETY: the slot's last submission has completed, so its allocators
        // and lists are no longer in use and may be reset; the draw list binds
        // objects that live as long as the backend.
        unsafe {
            slot.upload_alloc
                .Reset()
                .expect("reset an upload allocator");
            slot.draw_alloc.Reset().expect("reset a draw allocator");
            slot.upload
                .Reset(&slot.upload_alloc, None)
                .expect("reset an upload command list");
            slot.draw
                .Reset(&slot.draw_alloc, None)
                .expect("reset a draw command list");
            let draw = &slot.draw;
            draw.SetDescriptorHeaps(&self.heaps);
            draw.SetGraphicsRootSignature(&self.root_signature);
            draw.SetGraphicsRoot32BitConstants(
                ROOT_UNIFORMS,
                zeros.len() as u32,
                zeros.as_ptr().cast(),
                0,
            );
            draw.SetGraphicsRootDescriptorTable(ROOT_TEXTURES, self.srv_heap.gpu(0));
            draw.SetGraphicsRootDescriptorTable(ROOT_SAMPLER, self.sampler_heap.gpu(0));
            draw.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            slot.clocking = false;
            if let Some(clock) = self.clock.as_ref().filter(|clock| clock.on) {
                slot.upload.EndQuery(
                    &clock.heap,
                    D3D12_QUERY_TYPE_TIMESTAMP,
                    2 * self.slot as u32,
                );
                slot.clocking = true;
            }
        }
        // The slot's last submission, the only reader of its staging, has
        // finished: the chunks it lets go of release here.
        drop(slot.staging.rewind());
        self.recording = Some(self.current_epoch);
    }

    /// Execute the open recording — uploads, then draws — signal the fence for
    /// it, and advance to the next slot.
    fn submit(&mut self) {
        let Some(epoch) = self.recording.take() else {
            return;
        };
        self.fence_value += 1;
        let slot = &mut self.slots[self.slot];
        // SAFETY: both lists were reset by `ensure_recording` and are closed here
        // exactly once before execution.
        unsafe {
            slot.upload.Close().expect("close the upload command list");
            slot.draw.Close().expect("close the draw command list");
            self.queue.ExecuteCommandLists(&slot.lists);
            self.queue
                .Signal(&self.fence, self.fence_value)
                .expect("signal the frame fence");
        }
        slot.fence_value = self.fence_value;
        slot.epoch = epoch;
        self.slot = (self.slot + 1) % FRAMES_IN_FLIGHT;
    }

    /// The newest epoch no unfinished GPU work — nor the open recording — can
    /// still reference.
    fn completed_epoch(&self) -> Epoch {
        // SAFETY: reading a live fence's value has no preconditions.
        let completed = unsafe { self.fence.GetCompletedValue() };
        let mut done = self.current_epoch.0;
        if let Some(e) = self.recording {
            done = done.min(e.0.saturating_sub(1));
        }
        for slot in &self.slots {
            if slot.fence_value > completed {
                done = done.min(slot.epoch.0.saturating_sub(1));
            }
        }
        Epoch(done)
    }

    /// The shared texture `image` names, opened on this device: the one
    /// opened for it lately, else newly; its index in `opened`. `None` where
    /// it cannot be, as for a texture of another adapter.
    fn open_shared(&mut self, image: &ExternalImage) -> Option<usize> {
        let ExternalImage::DxgiShared {
            texture,
            fence,
            holds,
            ..
        } = *image
        else {
            return None;
        };
        if let Some(at) = self
            .opened
            .iter()
            .position(|o| std::ptr::eq(Arc::as_ptr(&o.holds), holds))
        {
            return Some(at);
        }
        // SAFETY: the image's producer keeps its holds alive while it hands
        // the image over.
        let holds = unsafe { ExternalHolds::retain(holds) };
        let (mut resource, mut opened_fence) = (None::<ID3D12Resource>, None::<ID3D12Fence>);
        // SAFETY: the handles are live NT handles the producer owns while it
        // hands the image over; each call fills the local it is handed.
        unsafe {
            self.device
                .OpenSharedHandle(HANDLE(texture), &mut resource)
                .ok()?;
            self.device
                .OpenSharedHandle(HANDLE(fence), &mut opened_fence)
                .ok()?;
        }
        // A few players' textures stay open; the oldest goes first.
        if self.opened.len() == OPENED_SHARED {
            self.opened.remove(0);
        }
        self.opened.push(Opened {
            holds,
            resource: resource?,
            fence: opened_fence?,
        });
        Some(self.opened.len() - 1)
    }

    /// Copies the shared texture `opened[at]` into texture `id` once its
    /// writer has signalled `image`'s fence value, holding it until the copy
    /// completes. A writer that has not signalled within [`SHARED_WAIT_MS`]
    /// leaves `id` as it was: the queue never waits on a fence another
    /// device signals, so one that never does cannot stall every frame after.
    fn copy_shared(&mut self, id: TextureId, at: usize, image: &ExternalImage) {
        let ExternalImage::DxgiShared { value, .. } = *image else {
            return;
        };
        if !self.written(&self.opened[at].fence, value) {
            return;
        }
        self.let_go_completed();
        let dst = self.texture(id).resource.clone();
        let opened = &self.opened[at];
        let (src, fence, hold) = (
            opened.resource.clone(),
            opened.fence.clone(),
            opened.holds.hold(),
        );
        self.ensure_recording();
        let cmd = &self.slots[self.slot].upload;
        // SAFETY: `cmd` is recording; the texture rests in `TEXTURE_REST` and
        // returns to it; the shared texture, in the common state, is promoted
        // to a copy source by the copy and decays back once it completes;
        // both are BGRA of one size.
        unsafe {
            cmd.ResourceBarrier(&[transition(
                &dst,
                TEXTURE_REST,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )]);
            cmd.CopyResource(&dst, &src);
            cmd.ResourceBarrier(&[transition(
                &dst,
                D3D12_RESOURCE_STATE_COPY_DEST,
                TEXTURE_REST,
            )]);
        }
        let epoch = self.recording.unwrap_or(self.current_epoch);
        self.held.push((epoch, hold, src, fence));
    }

    /// Whether the shared fence `fence` reaches `value` within
    /// [`SHARED_WAIT_MS`].
    fn written(&self, fence: &ID3D12Fence, value: u64) -> bool {
        // SAFETY: the fence and event are live; the event is auto-reset, and
        // a signal an earlier wait that timed out left is told apart by the
        // value read after it.
        unsafe {
            if fence.GetCompletedValue() >= value {
                return true;
            }
            if fence
                .SetEventOnCompletion(value, self.shared_event)
                .is_err()
            {
                return false;
            }
            WaitForSingleObject(self.shared_event, SHARED_WAIT_MS);
            fence.GetCompletedValue() >= value
        }
    }

    /// Lets go of the shared textures no copy in flight reads.
    fn let_go_completed(&mut self) {
        if self.held.is_empty() {
            return;
        }
        let done = self.completed_epoch();
        self.held.retain(|(epoch, ..)| epoch.0 > done.0);
    }

    /// Release every retired resource the GPU can no longer reference.
    fn reclaim_completed(&mut self) {
        self.let_go_completed();
        let fence = Fence::at(self.completed_epoch());
        self.reclaim_scratch.clear();
        self.retire_queue
            .drain_completed(fence, &mut self.reclaim_scratch);
        for i in 0..self.reclaim_scratch.len() {
            let entry = self.reclaim_scratch[i];
            // The completion fence has passed the epoch each resource was retired
            // in, so no pending or recorded command references it.
            match entry.kind {
                ResourceKind::Buffer => {
                    self.buffers.remove(entry.id);
                }
                ResourceKind::Texture => {
                    if let Some(t) = self.textures.remove(entry.id) {
                        self.rtv_free.extend(t.rtv);
                        self.dsv_free.extend(t.dsv);
                    }
                }
                ResourceKind::Sampler => {
                    if let Some(s) = self.samplers.remove(entry.id) {
                        self.sampler_free.push(s.slot);
                    }
                }
                ResourceKind::Pipeline => {
                    self.pipelines.remove(entry.id);
                }
                ResourceKind::BindGroup => {
                    if let Some(g) = self.bind_groups.remove(entry.id) {
                        if g.owns_unit {
                            self.srv_free.push(g.srv_unit);
                        }
                        if let Some((pair, _)) = g.sampler_pair {
                            self.release_sampler_pair(pair);
                        }
                        if let Some(scene) = g.scene {
                            self.srv_span_free.push(scene.srv_unit);
                            self.release_sampler_run(scene.samplers.0);
                        }
                    }
                }
            }
        }
    }

    /// The heap buffers live in.
    fn buffer_heap(&self) -> D3D12_HEAP_TYPE {
        if self.gpu_upload_heap {
            D3D12_HEAP_TYPE_GPU_UPLOAD
        } else {
            D3D12_HEAP_TYPE_UPLOAD
        }
    }

    /// Move buffer `id`, which work not finished by fence value `done`
    /// reads, to a mapping none does, holding its bytes.
    fn move_buffer(&mut self, id: BufferId, done: u64) {
        let (len, free) = {
            let buf = self.buffer(id);
            (buf.len, buf.spares.iter().position(|s| s.read_at <= done))
        };
        let fresh = match free {
            Some(_) => None,
            None => Some(self.create_mapped(self.buffer_heap(), len as u64)),
        };
        let buf = self
            .buffers
            .get_mut(id.into())
            .expect("buffer handle does not resolve");
        if buf.shadow.is_empty() {
            let mut shadow = vec![0; len];
            // SAFETY: the mapping covers `len` bytes; the CPU-visible heaps
            // are coherent, and no submission writes a buffer.
            unsafe {
                core::ptr::copy_nonoverlapping(buf.ptr, shadow.as_mut_ptr(), len);
            }
            buf.shadow = shadow;
        }
        let next = match (free, fresh) {
            (Some(i), _) => buf.spares.swap_remove(i),
            (None, Some((resource, ptr))) => Spare {
                // SAFETY: `resource` is a live buffer.
                gpu_va: unsafe { resource.GetGPUVirtualAddress() },
                resource,
                ptr,
                read_at: 0,
                stale: 0..len,
            },
            (None, None) => unreachable!("a mapping is made when no spare is free"),
        };
        if next.stale.start < next.stale.end {
            let stale = next.stale.clone();
            // SAFETY: the stale range lies within both the shadow and the
            // mapping, `len` bytes each; the spare's readers have finished.
            unsafe {
                core::ptr::copy_nonoverlapping(
                    buf.shadow.as_ptr().add(stale.start),
                    next.ptr.add(stale.start),
                    stale.len(),
                );
            }
        }
        let left = Spare {
            resource: core::mem::replace(&mut buf.resource, next.resource),
            ptr: core::mem::replace(&mut buf.ptr, next.ptr),
            gpu_va: core::mem::replace(&mut buf.gpu_va, next.gpu_va),
            read_at: buf.read_at.replace(next.read_at),
            stale: 0..0,
        };
        buf.spares.push(left);
        // Spares past a few whose readers finished go: a burst of writes
        // leaves no lasting mappings.
        let mut free = buf.spares.iter().filter(|s| s.read_at <= done).count();
        buf.spares.retain(|s| {
            let drop = free > SPARES && s.read_at <= done;
            free -= drop as usize;
            !drop
        });
    }

    /// Copy `rows` rows of `row` bytes from `bytes` into the current slot's
    /// staging arena at a copyable pitch, returning the chunk, the footprint's
    /// offset and its row pitch. The recording must be open.
    fn stage_rows(&mut self, bytes: &[u8], row: u32, rows: u32) -> (ID3D12Resource, u64, u32) {
        let pitch = row.next_multiple_of(PITCH_ALIGN);
        let size = pitch as u64 * rows as u64;
        loop {
            let staging = &mut self.slots[self.slot].staging;
            if let Some(chunk) = staging.chunks.get(staging.current) {
                let offset = staging.cursor.next_multiple_of(PLACEMENT_ALIGN);
                if offset + size <= chunk.size {
                    for y in 0..rows as usize {
                        // SAFETY: row `y` lands at `offset + y * pitch`, inside
                        // the chunk's mapping since `offset + size` fits, and
                        // reads `row` bytes of the caller's checked region; the
                        // slot's previous reader finished before it opened.
                        unsafe {
                            core::ptr::copy_nonoverlapping(
                                bytes.as_ptr().add(y * row as usize),
                                chunk.ptr.add(offset as usize + y * pitch as usize),
                                row as usize,
                            );
                        }
                    }
                    staging.cursor = offset + size;
                    return (chunk.resource.clone(), offset, pitch);
                }
                staging.current += 1;
                staging.cursor = 0;
                continue;
            }
            let chunk_size = size.max(STAGING_CHUNK).next_power_of_two();
            let (resource, ptr) = self.create_mapped(D3D12_HEAP_TYPE_UPLOAD, chunk_size);
            let staging = &mut self.slots[self.slot].staging;
            staging.chunks.push(StagingChunk {
                resource,
                ptr,
                size: chunk_size,
            });
            staging.current = staging.chunks.len() - 1;
            staging.cursor = 0;
        }
    }

    /// A free render-target view handle, opening a new RTV heap when none is.
    fn allocate_rtv(&mut self) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        allocate_view(
            &self.device,
            D3D12_DESCRIPTOR_HEAP_TYPE_RTV,
            self.rtv_increment,
            &mut self.rtv_heaps,
            &mut self.rtv_free,
        )
    }

    /// A free depth-stencil view handle, opening a new DSV heap when none is.
    fn allocate_dsv(&mut self) -> D3D12_CPU_DESCRIPTOR_HANDLE {
        allocate_view(
            &self.device,
            D3D12_DESCRIPTOR_HEAP_TYPE_DSV,
            self.dsv_increment,
            &mut self.dsv_heaps,
            &mut self.dsv_free,
        )
    }

    fn allocate_srv_unit(&mut self) -> u32 {
        if let Some(unit) = self.srv_free.pop() {
            return unit;
        }
        assert!(
            self.srv_next < SRV_UNITS,
            "more than {} live textured bind groups",
            SRV_UNITS - 1
        );
        self.srv_next += 1;
        self.srv_next - 1
    }

    /// A scene draw's bind group: its uniform buffers, its textures' views in
    /// a span of SRV units and its samplers side by side, each by slot.
    fn create_scene_group(&mut self, desc: &BindGroupDesc) -> BindGroupId {
        let mut uniforms = [None; scene::UNIFORM_SLOTS];
        let mut textures: Vec<(ID3D12Resource, TextureFormat)> = Vec::new();
        let mut samplers = Vec::new();
        for binding in &desc.bindings {
            match *binding {
                Binding::Uniform(id) => {
                    if let Some(slot) = uniforms.iter_mut().find(|u| u.is_none()) {
                        *slot = Some(id);
                    }
                }
                Binding::Texture(id) => {
                    if textures.len() < scene::TEXTURE_SLOTS {
                        let t = self.texture(id);
                        textures.push((t.resource.clone(), t.format));
                    }
                }
                Binding::Sampler(id) => {
                    if samplers.len() < scene::SAMPLER_SLOTS {
                        samplers.push(id);
                    }
                }
            }
        }
        let srv_unit = self.allocate_srv_span();
        for i in 0..(SCENE_SRV_UNITS * SRV_UNIT) as usize {
            let at = self.srv_heap.cpu(srv_unit * SRV_UNIT + i as u32);
            match textures.get(i).or(textures.last()) {
                Some((t, f)) => {
                    let srv = srv_desc(dxgi_format(*f));
                    // SAFETY: the view describes a live 2D texture and is
                    // written into the group's own span.
                    unsafe {
                        self.device
                            .CreateShaderResourceView(Some(t), Some(&srv), at)
                    };
                }
                None => {
                    let srv = null_srv_desc();
                    // SAFETY: a null view in the group's own span.
                    unsafe { self.device.CreateShaderResourceView(None, Some(&srv), at) };
                }
            }
        }
        let first = *samplers
            .first()
            .expect("a scene bind group binds its samplers");
        let run: [SamplerId; scene::SAMPLER_SLOTS] =
            core::array::from_fn(|i| samplers.get(i).copied().unwrap_or(first));
        let slot = self.acquire_sampler_run(run);
        self.bind_groups
            .insert(D3D12BindGroup {
                srv_unit: 0,
                owns_unit: false,
                sampler_slot: 0,
                sampler_pair: None,
                uniform: uniforms[0],
                scene: Some(SceneGroup {
                    uniforms,
                    srv_unit,
                    samplers: (run, slot),
                }),
            })
            .into()
    }

    /// The first of [`SCENE_SRV_UNITS`] consecutive SRV units.
    fn allocate_srv_span(&mut self) -> u32 {
        if let Some(unit) = self.srv_span_free.pop() {
            return unit;
        }
        assert!(
            self.srv_next + SCENE_SRV_UNITS <= SRV_UNITS,
            "more than {} live textured bind groups",
            SRV_UNITS - 1
        );
        self.srv_next += SCENE_SRV_UNITS;
        self.srv_next - SCENE_SRV_UNITS
    }

    /// The heap slots holding `run` side by side, written on first use.
    fn acquire_sampler_run(&mut self, run: [SamplerId; scene::SAMPLER_SLOTS]) -> u32 {
        if let Some(r) = self.sampler_runs.iter_mut().find(|r| r.samplers == run) {
            r.refs += 1;
            return r.slot;
        }
        let n = run.len() as u32;
        let slot = self.sampler_run_free.pop().unwrap_or_else(|| {
            assert!(
                self.sampler_next + n <= SAMPLER_SLOTS,
                "more than {SAMPLER_SLOTS} live sampler slots"
            );
            self.sampler_next += n;
            self.sampler_next - n
        });
        for (i, id) in run.iter().enumerate() {
            let desc = self
                .samplers
                .get((*id).into())
                .expect("sampler handle does not resolve")
                .desc;
            // SAFETY: `slot + i` lies in the run's free slots.
            unsafe {
                self.device
                    .CreateSampler(&desc, self.sampler_heap.cpu(slot + i as u32));
            }
        }
        self.sampler_runs.push(SamplerRun {
            samplers: run,
            slot,
            refs: 1,
        });
        slot
    }

    fn release_sampler_run(&mut self, run: [SamplerId; scene::SAMPLER_SLOTS]) {
        if let Some(i) = self.sampler_runs.iter().position(|r| r.samplers == run) {
            let r = &mut self.sampler_runs[i];
            r.refs -= 1;
            if r.refs == 0 {
                self.sampler_run_free.push(r.slot);
                self.sampler_runs.swap_remove(i);
            }
        }
    }

    fn allocate_sampler_slot(&mut self) -> u32 {
        if let Some(slot) = self.sampler_free.pop() {
            return slot;
        }
        assert!(
            self.sampler_next < SAMPLER_SLOTS,
            "more than {} live samplers",
            SAMPLER_SLOTS - 1
        );
        self.sampler_next += 1;
        self.sampler_next - 1
    }

    /// The heap slots holding `pair` side by side, written on first use.
    fn acquire_sampler_pair(&mut self, pair: [SamplerId; 2]) -> u32 {
        if let Some(p) = self.sampler_pairs.iter_mut().find(|p| p.samplers == pair) {
            p.refs += 1;
            return p.slot;
        }
        let slot = self.sampler_pair_free.pop().unwrap_or_else(|| {
            assert!(
                self.sampler_next + 2 <= SAMPLER_SLOTS,
                "more than {SAMPLER_SLOTS} live sampler slots"
            );
            self.sampler_next += 2;
            self.sampler_next - 2
        });
        for (i, id) in pair.iter().enumerate() {
            let desc = self
                .samplers
                .get((*id).into())
                .expect("sampler handle does not resolve")
                .desc;
            // SAFETY: `slot + i` lies in the pair's two free slots.
            unsafe {
                self.device
                    .CreateSampler(&desc, self.sampler_heap.cpu(slot + i as u32));
            }
        }
        self.sampler_pairs.push(SamplerPair {
            samplers: pair,
            slot,
            refs: 1,
        });
        slot
    }

    fn release_sampler_pair(&mut self, pair: [SamplerId; 2]) {
        if let Some(i) = self.sampler_pairs.iter().position(|p| p.samplers == pair) {
            let p = &mut self.sampler_pairs[i];
            p.refs -= 1;
            if p.refs == 0 {
                self.sampler_pair_free.push(p.slot);
                self.sampler_pairs.swap_remove(i);
            }
        }
    }

    /// Create a swapchain's buffers' views into `rtvs`.
    fn fetch_buffers(
        &self,
        swapchain: &IDXGISwapChain3,
        rtvs: &[D3D12_CPU_DESCRIPTOR_HANDLE; SWAP_BUFFERS as usize],
        space: ColorSpace,
    ) -> Vec<ID3D12Resource> {
        let format = swap_formats(space).1;
        (0..SWAP_BUFFERS)
            .map(|i| {
                let view = D3D12_RENDER_TARGET_VIEW_DESC {
                    Format: dxgi_format(format),
                    ViewDimension: D3D12_RTV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D12_RENDER_TARGET_VIEW_DESC_0 {
                        Texture2D: D3D12_TEX2D_RTV {
                            MipSlice: 0,
                            PlaneSlice: 0,
                        },
                    },
                };
                // SAFETY: `i` is below the swapchain's buffer count, each view
                // is written into a handle the surface owns, and `view` names
                // the buffers' format or its sRGB twin, which a flip-model
                // buffer's render-target view may take.
                unsafe {
                    let buffer: ID3D12Resource =
                        swapchain.GetBuffer(i).expect("query a swapchain buffer");
                    self.device
                        .CreateRenderTargetView(&buffer, Some(&view), rtvs[i as usize]);
                    buffer
                }
            })
            .collect()
    }

    /// The light of the display an extended surface shows on — its SDR
    /// white level and peak, in nits — read again at most every
    /// [`DISPLAY_LIGHT_EVERY`]; `None` for an sRGB surface or a display
    /// that is not in HDR.
    fn display_light(&self, id: SurfaceId) -> Option<DisplayLight> {
        let s = self.surface(id);
        if s.space != ColorSpace::ExtendedLinearSrgb {
            return None;
        }
        let now = std::time::Instant::now();
        if let Some(light) = s.light.get()
            && now.duration_since(light.read) < DISPLAY_LIGHT_EVERY
        {
            return Some(light).filter(|l| l.peak > 0.0);
        }
        // SAFETY: queries of the swapchain's output and its description.
        let desc = unsafe {
            s.swapchain
                .GetContainingOutput()
                .and_then(|o| o.cast::<IDXGIOutput6>())
                .and_then(|o| o.GetDesc1())
        };
        let light = match desc {
            Ok(d) if d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020 => DisplayLight {
                white: sdr_white_nits(&d.DeviceName).unwrap_or(SCRGB_WHITE_NITS),
                peak: d.MaxLuminance,
                read: now,
            },
            // An SDR display shows scRGB's 1 as its white.
            _ => DisplayLight {
                white: SCRGB_WHITE_NITS,
                peak: 0.0,
                read: now,
            },
        };
        s.light.set(Some(light));
        Some(light).filter(|l| l.peak > 0.0)
    }

    /// Rebuild `id`'s buffers at its requested size. Returns `false` when the
    /// surface currently has no area (minimized), leaving it stale.
    fn rebuild_swapchain(&mut self, id: SurfaceId) -> bool {
        let s = self.surface(id);
        let (w, h) = (s.width, s.height);
        if w == 0 || h == 0 {
            return false;
        }
        // Every reference to the old buffers — ours and the GPU's — must be gone
        // before they can be resized.
        self.wait_idle();
        let s = self.surface_mut(id);
        s.buffers.clear();
        let (swapchain, rtvs, space) = (s.swapchain.clone(), s.rtvs, s.space);
        // SAFETY: the device is idle and the surface held the only references to
        // the buffers; the flags match the swapchain's creation.
        unsafe {
            swapchain
                .ResizeBuffers(SWAP_BUFFERS, w, h, swap_formats(space).0, SWAP_FLAGS)
                .expect("resize the swapchain buffers");
        }
        let buffers = self.fetch_buffers(&swapchain, &rtvs, space);
        let s = self.surface_mut(id);
        s.buffers = buffers;
        s.extent = (w, h);
        s.stale = false;
        s.presented = [0; SWAP_BUFFERS as usize];
        true
    }

    /// Record one render pass into the draw list.
    fn record_pass(&mut self, pass: &RenderPass, commands: &[DrawCommand]) {
        let cmd = self.slots[self.slot].draw.clone();
        let (resource, rtv, extent, texture) = match pass.target {
            RenderTarget::Surface(frame) => {
                let Some(acq) = self.acquired.filter(|a| a.surface == frame.surface) else {
                    return;
                };
                let s = self.surface(frame.surface);
                let out = (
                    s.buffers[acq.image as usize].clone(),
                    s.rtvs[acq.image as usize],
                    s.extent,
                    false,
                );
                if !acq.in_rt {
                    // SAFETY: `cmd` is recording and the back buffer is in
                    // PRESENT, where the swapchain hands it over.
                    unsafe {
                        cmd.ResourceBarrier(&[transition(
                            &out.0,
                            D3D12_RESOURCE_STATE_PRESENT,
                            D3D12_RESOURCE_STATE_RENDER_TARGET,
                        )]);
                    }
                    if let Some(a) = self.acquired.as_mut() {
                        a.in_rt = true;
                    }
                }
                out
            }
            RenderTarget::Texture(id) => {
                let t = self.texture(id);
                let rtv = t
                    .rtv
                    .expect("texture drawn into was not created as a render target");
                let out = (t.resource.clone(), rtv, (t.width, t.height), true);
                // SAFETY: `cmd` is recording; the texture rests in `TEXTURE_REST`.
                unsafe {
                    cmd.ResourceBarrier(&[transition(
                        &out.0,
                        TEXTURE_REST,
                        D3D12_RESOURCE_STATE_RENDER_TARGET,
                    )]);
                }
                out
            }
            RenderTarget::Views(_) => unreachable!("Direct3D 12 here draws one view a pass"),
        };
        let viewport = D3D12_VIEWPORT {
            TopLeftX: 0.0,
            TopLeftY: 0.0,
            Width: extent.0 as f32,
            Height: extent.1 as f32,
            MinDepth: 0.0,
            MaxDepth: 1.0,
        };
        let depth = pass.depth.map(|d| {
            let t = self.texture(d.texture);
            let dsv = t
                .dsv
                .expect("a depth attachment is a Depth32Float render target");
            (dsv, d.clear, t.resource.clone())
        });
        // SAFETY: `cmd` is recording and the target is in RENDER_TARGET; `rtv`
        // is its live view. A depth target rests in DEPTH_WRITE and `dsv` is
        // its live view.
        unsafe {
            cmd.OMSetRenderTargets(
                1,
                Some(&rtv),
                false,
                depth.as_ref().map(|d| &d.0 as *const _),
            );
            if let LoadOp::Clear(color) = pass.load {
                cmd.ClearRenderTargetView(rtv, &color, None);
            }
            if let Some((dsv, clear, _)) = &depth {
                cmd.ClearDepthStencilView(*dsv, D3D12_CLEAR_FLAG_DEPTH, *clear, 0, None);
            }
            cmd.RSSetViewports(&[viewport]);
        }
        let mut bound = Bound::default();
        for c in commands {
            self.record_command(&cmd, c, extent, &mut bound);
        }
        if let Some((_, _, resource)) = &depth {
            // SAFETY: the depth is transient: nothing reads it past the pass.
            unsafe { cmd.DiscardResource(resource, None) };
        }
        if texture {
            // SAFETY: the texture returns to its resting state.
            unsafe {
                cmd.ResourceBarrier(&[transition(
                    &resource,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    TEXTURE_REST,
                )]);
            }
        }
    }

    /// Record one draw against the bound render target.
    /// Moves `buffer`, if only the device writes it, into `want`: a
    /// transition from the state it was left in, or between two writes an
    /// unordered-access barrier. A mapped buffer stays as it is.
    fn settle(
        &self,
        cmd: &ID3D12GraphicsCommandList,
        buffer: &D3D12Buffer,
        want: D3D12_RESOURCE_STATES,
    ) {
        let Some(state) = &buffer.device else {
            return;
        };
        let recording = self.fence_value + 1;
        let (at, left) = state.get();
        let now = if at == recording {
            left
        } else {
            D3D12_RESOURCE_STATE_COMMON
        };
        // SAFETY: `cmd` is recording; the resource outlives the recording.
        unsafe {
            if now == want {
                if want == D3D12_RESOURCE_STATE_UNORDERED_ACCESS {
                    cmd.ResourceBarrier(&[uav_barrier(&buffer.resource)]);
                }
            } else {
                cmd.ResourceBarrier(&[transition(&buffer.resource, now, want)]);
            }
        }
        state.set((recording, want));
    }

    /// Records `dispatches` on the draw list, each kernel's buffers moved
    /// into the states it reads and writes them in, and what they wrote
    /// left readable by the passes after.
    fn record_dispatches(&mut self, dispatches: &[Dispatch]) {
        if dispatches.is_empty() {
            return;
        }
        let cmd = self.slots[self.slot].draw.clone();
        for d in dispatches {
            let Some(p) = self.pipelines.get(d.pipeline.into()) else {
                continue;
            };
            let Some(root) = &p.compute else {
                continue;
            };
            let writes = p.stride as u8;
            // SAFETY: `cmd` is the open draw list; the pipeline, its root
            // signature and every bound buffer live past the recording.
            unsafe {
                cmd.SetComputeRootSignature(root);
                cmd.SetPipelineState(p.pso.get());
            }
            for (k, b) in d.buffers.iter().enumerate() {
                let Some((id, offset)) = *b else {
                    continue;
                };
                let buf = self.bound(id);
                let address = buf.gpu_va + offset as u64;
                if writes & (1 << k) != 0 {
                    self.settle(&cmd, buf, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
                    // SAFETY: as above; parameter `k` is a root UAV.
                    unsafe { cmd.SetComputeRootUnorderedAccessView(k as u32, address) };
                } else {
                    self.settle(&cmd, buf, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
                    // SAFETY: as above; parameter `k` is a root SRV.
                    unsafe { cmd.SetComputeRootShaderResourceView(k as u32, address) };
                }
            }
            // SAFETY: the kernel's root parameters are all set.
            unsafe {
                cmd.Dispatch(d.groups[0].max(1), d.groups[1].max(1), d.groups[2].max(1));
            }
        }
        // What the kernels wrote, readable by the draws after them.
        for d in dispatches {
            let writes = self
                .pipelines
                .get(d.pipeline.into())
                .map_or(0, |p| p.stride as u8);
            for (k, b) in d.buffers.iter().enumerate() {
                if let Some((id, _)) = *b
                    && writes & (1 << k) != 0
                {
                    self.settle(&cmd, self.bound(id), DEVICE_READ);
                }
            }
        }
    }

    /// Draws `count` generated quads, each the two triangles of
    /// `QUAD_INDICES` over its four corners.
    ///
    /// # Safety
    /// `cmd` is recording with a generated-quad pipeline and its instances bound.
    unsafe fn draw_quads(&self, cmd: &ID3D12GraphicsCommandList, count: u32) {
        let indices = self.bound(self.quad_indices.expect("made by encode"));
        // SAFETY: the buffer holds `QUAD_INDICES` as u16; the caller holds the
        // recording state.
        unsafe {
            cmd.IASetIndexBuffer(Some(&D3D12_INDEX_BUFFER_VIEW {
                BufferLocation: indices.gpu_va,
                SizeInBytes: size_of_val(&QUAD_INDICES) as u32,
                Format: DXGI_FORMAT_R16_UINT,
            }));
            cmd.DrawIndexedInstanced(QUAD_INDICES.len() as u32, count, 0, 0, 0);
        }
    }

    fn record_command(
        &self,
        cmd: &ID3D12GraphicsCommandList,
        c: &DrawCommand,
        extent: (u32, u32),
        bound: &mut Bound,
    ) {
        let (sx, sy, sw, sh) = match c.scissor {
            Some((x, y, w, h)) => {
                let x = x.min(extent.0);
                let y = y.min(extent.1);
                (x, y, w.min(extent.0 - x), h.min(extent.1 - y))
            }
            None => (0, 0, extent.0, extent.1),
        };
        let scissor = RECT {
            left: sx as i32,
            top: sy as i32,
            right: (sx + sw) as i32,
            bottom: (sy + sh) as i32,
        };
        let p = self
            .pipelines
            .get(c.pipeline.into())
            .expect("pipeline handle does not resolve");
        if bound.pipeline != Some(c.pipeline) {
            let root = match (&p.program, p.scene) {
                (Some(_), _) => Root::Program(c.pipeline),
                (None, true) => Root::Scene,
                (None, false) => Root::Shared,
            };
            if bound.root != Some(root) {
                let signature = match (&p.program, root) {
                    (Some(r), _) => &r.signature,
                    (None, Root::Scene) => &self.scene_root_signature,
                    _ => &self.root_signature,
                };
                // SAFETY: `cmd` is recording; switching the root signature
                // drops every root binding, so the default tables are rebound
                // and the bind group with them.
                unsafe {
                    cmd.SetGraphicsRootSignature(signature);
                    if root == Root::Shared {
                        let zeros = [0u32; InlineUniforms::MAX / 4];
                        cmd.SetGraphicsRoot32BitConstants(
                            ROOT_UNIFORMS,
                            zeros.len() as u32,
                            zeros.as_ptr().cast(),
                            0,
                        );
                    }
                    // A scene draw always binds its own tables.
                    if root != Root::Scene {
                        cmd.SetGraphicsRootDescriptorTable(ROOT_TEXTURES, self.srv_heap.gpu(0));
                        cmd.SetGraphicsRootDescriptorTable(ROOT_SAMPLER, self.sampler_heap.gpu(0));
                    }
                }
                bound.root = Some(root);
                bound.group = None;
            }
            // SAFETY: `cmd` is recording; the PSO was built against the root
            // signature just bound.
            unsafe { cmd.SetPipelineState(p.pso.get()) };
            bound.pipeline = Some(c.pipeline);
        }
        let stride = p.stride;
        let group = c.bind_group.map(|bg| {
            self.bind_groups
                .get(bg.into())
                .expect("bind group handle does not resolve")
        });
        // SAFETY: `cmd` is recording under the pipeline's root signature; the
        // tables point into the bound heaps, the views into live buffers, and
        // the renderer guarantees the instance/index ranges lie inside them.
        unsafe {
            cmd.RSSetScissorRects(&[scissor]);
            let pair = p.program.as_ref().is_some_and(|r| r.samplers > 1);
            if p.scene {
                let g = group
                    .and_then(|g| g.scene)
                    .expect("a scene draw binds a scene group");
                for (k, u) in g.uniforms.iter().enumerate() {
                    if let Some(u) = u {
                        cmd.SetGraphicsRootConstantBufferView(k as u32, self.bound(*u).gpu_va);
                    }
                }
                let bg = c.bind_group.expect("checked above");
                if bound.group != Some((bg, pair)) {
                    cmd.SetGraphicsRootDescriptorTable(
                        SCENE_ROOT_TEXTURES,
                        self.srv_heap.gpu(g.srv_unit * SRV_UNIT),
                    );
                    cmd.SetGraphicsRootDescriptorTable(
                        SCENE_ROOT_SAMPLERS,
                        self.sampler_heap.gpu(g.samplers.1),
                    );
                    bound.group = Some((bg, pair));
                }
            } else if let (Some(bg), Some(g)) = (c.bind_group, group)
                && bound.group != Some((bg, pair))
            {
                let sampler = if pair {
                    g.sampler_pair
                        .expect("a program reading two samplers draws with a group binding two")
                        .1
                } else {
                    g.sampler_slot
                };
                cmd.SetGraphicsRootDescriptorTable(
                    ROOT_TEXTURES,
                    self.srv_heap.gpu(g.srv_unit * SRV_UNIT),
                );
                cmd.SetGraphicsRootDescriptorTable(ROOT_SAMPLER, self.sampler_heap.gpu(sampler));
                bound.group = Some((bg, pair));
            }
            let uniforms = c.uniforms.as_bytes();
            if p.scene {
                // Bound with the group above.
            } else if p.program.as_ref().is_some_and(|r| r.uniform_buffer) {
                let buffer = group
                    .and_then(|g| g.uniform)
                    .expect("a uniform-buffer pipeline draws with a group binding one");
                cmd.SetGraphicsRootConstantBufferView(ROOT_UNIFORMS, self.bound(buffer).gpu_va);
            } else if !uniforms.is_empty() {
                let mut words = [0u32; InlineUniforms::MAX / 4];
                core::ptr::copy_nonoverlapping(
                    uniforms.as_ptr(),
                    words.as_mut_ptr().cast::<u8>(),
                    uniforms.len(),
                );
                cmd.SetGraphicsRoot32BitConstants(
                    ROOT_UNIFORMS,
                    uniforms.len().div_ceil(4) as u32,
                    words.as_ptr().cast(),
                    0,
                );
            }
            match c.geometry {
                Geometry::Generated { count } if p.program.is_some() => {
                    let inst = self.bound(c.instance_buffer);
                    cmd.SetGraphicsRootShaderResourceView(
                        ROOT_INSTANCES,
                        inst.gpu_va + c.instance_offset as u64,
                    );
                    self.draw_quads(cmd, count);
                }
                Geometry::Generated { count } => {
                    let inst = self.bound(c.instance_buffer);
                    if stride > 0 {
                        cmd.IASetVertexBuffers(
                            0,
                            Some(&[vertex_view(inst, c.instance_offset, stride)]),
                        );
                    }
                    self.draw_quads(cmd, count);
                }
                Geometry::IndexedMesh {
                    vertex_buffer,
                    index_buffer,
                    index_format,
                    index_offset,
                    index_count,
                } => {
                    let vtx = self.bound(vertex_buffer);
                    let idx = self.bound(index_buffer);
                    let start = index_offset as usize * index_format.size();
                    cmd.IASetVertexBuffers(0, Some(&[vertex_view(vtx, 0, stride)]));
                    cmd.IASetIndexBuffer(Some(&D3D12_INDEX_BUFFER_VIEW {
                        BufferLocation: idx.gpu_va + start as u64,
                        SizeInBytes: (idx.len - start) as u32,
                        Format: match index_format {
                            IndexFormat::U16 => DXGI_FORMAT_R16_UINT,
                            IndexFormat::U32 => DXGI_FORMAT_R32_UINT,
                        },
                    }));
                    cmd.DrawIndexedInstanced(index_count, 1, 0, 0, 0);
                }
                Geometry::InstancedMeshIndirect {
                    vertex_buffer,
                    index_buffer,
                    index_format,
                    args,
                    args_offset,
                } => {
                    let vtx = self.bound(vertex_buffer);
                    let inst = self.bound(c.instance_buffer);
                    let idx = self.bound(index_buffer);
                    let args = self.bound(args);
                    self.settle(cmd, inst, DEVICE_READ);
                    self.settle(cmd, idx, DEVICE_READ);
                    self.settle(cmd, args, DEVICE_READ);
                    cmd.IASetVertexBuffers(
                        0,
                        Some(&[
                            vertex_view(vtx, 0, stride),
                            vertex_view(inst, c.instance_offset, SceneInstance::SIZE as u32),
                        ]),
                    );
                    cmd.IASetIndexBuffer(Some(&D3D12_INDEX_BUFFER_VIEW {
                        BufferLocation: idx.gpu_va,
                        SizeInBytes: idx.len as u32,
                        Format: match index_format {
                            IndexFormat::U16 => DXGI_FORMAT_R16_UINT,
                            IndexFormat::U32 => DXGI_FORMAT_R32_UINT,
                        },
                    }));
                    cmd.ExecuteIndirect(
                        &self.draw_indexed,
                        1,
                        &args.resource,
                        args_offset as u64,
                        None,
                        0,
                    );
                }
                Geometry::InstancedMesh {
                    vertex_buffer,
                    index_buffer,
                    index_format,
                    index_offset,
                    index_count,
                    count,
                } => {
                    let vtx = self.bound(vertex_buffer);
                    let inst = self.bound(c.instance_buffer);
                    let idx = self.bound(index_buffer);
                    let start = index_offset as usize * index_format.size();
                    cmd.IASetVertexBuffers(
                        0,
                        Some(&[
                            vertex_view(vtx, 0, stride),
                            vertex_view(inst, c.instance_offset, SceneInstance::SIZE as u32),
                        ]),
                    );
                    cmd.IASetIndexBuffer(Some(&D3D12_INDEX_BUFFER_VIEW {
                        BufferLocation: idx.gpu_va + start as u64,
                        SizeInBytes: (idx.len - start) as u32,
                        Format: match index_format {
                            IndexFormat::U16 => DXGI_FORMAT_R16_UINT,
                            IndexFormat::U32 => DXGI_FORMAT_R32_UINT,
                        },
                    }));
                    cmd.DrawIndexedInstanced(index_count, count, 0, 0, 0);
                }
            }
        }
    }
}

/// The Direct3D 12 program compiler: `D3DCompile`, the program's root
/// signature and its pipeline state, on any thread.
#[derive(Clone)]
pub struct D3D12Compiler {
    device: ID3D12Device,
}

/// A compiled user program, ready to install.
pub struct D3D12Program {
    pso: ID3D12PipelineState,
    root: ProgramRoot,
}

impl ProgramCompiler for D3D12Compiler {
    type Program = D3D12Program;

    fn compile(&self, desc: &ProgramDesc<'_>) -> Result<D3D12Program, String> {
        let ProgramCode::Hlsl(source) = desc.code else {
            return Err(format!(
                "the Direct3D 12 backend consumes HLSL, got {:?}",
                desc.code.lang()
            ));
        };
        desc.check_abi()?;
        let uniform_buffer = desc.abi.uniform_size as usize > InlineUniforms::MAX;
        let tables = (desc.abi.textures.max(1), desc.abi.samplers.max(1));
        let signature = serialize_root_signature(&self.device, Some(tables), uniform_buffer)?;
        let vs = compile_stage(source, desc.vertex_entry, false)?;
        let ps = compile_stage(source, desc.fragment_entry, true)?;
        let pso = create_pso(
            &self.device,
            &signature,
            &vs,
            &ps,
            &[],
            Fixed {
                color_format: desc.color_format,
                blend: desc.blend,
                depth: None,
                cull: CullMode::None,
            },
        )?;
        Ok(D3D12Program {
            pso,
            root: ProgramRoot {
                signature,
                samplers: desc.abi.samplers,
                uniform_buffer,
            },
        })
    }
}

impl GpuBackend for D3D12Backend {
    const SHADER_LANG: ShaderLang = ShaderLang::Hlsl;

    fn create_buffer(&mut self, desc: &BufferDesc) -> BufferId {
        let len = desc.size.max(1);
        if desc.usage.contains(BufferUsage::STORAGE) && !desc.usage.contains(BufferUsage::CPU_WRITE)
        {
            // Only a kernel writes it: unordered access in the default heap.
            let resource = self.create_buffer_resource_with(
                D3D12_HEAP_TYPE_DEFAULT,
                D3D12_RESOURCE_STATE_COMMON,
                len as u64,
                D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            );
            // SAFETY: `resource` is a live buffer.
            let gpu_va = unsafe { resource.GetGPUVirtualAddress() };
            return self
                .buffers
                .insert(D3D12Buffer {
                    resource,
                    ptr: core::ptr::null_mut(),
                    len,
                    gpu_va,
                    read_at: Cell::new(0),
                    spares: Vec::new(),
                    shadow: Vec::new(),
                    device: Some(Cell::new((0, D3D12_RESOURCE_STATE_COMMON))),
                    lent: false,
                })
                .into();
        }
        let lent = self.lends_buffers && desc.usage.contains(BufferUsage::CPU_WRITE);
        let (resource, ptr) = if lent {
            self.create_lent(len as u64)
        } else {
            self.create_mapped(self.buffer_heap(), len as u64)
        };
        // SAFETY: `resource` is a live buffer.
        let gpu_va = unsafe { resource.GetGPUVirtualAddress() };
        self.buffers
            .insert(D3D12Buffer {
                resource,
                ptr,
                len,
                gpu_va,
                read_at: Cell::new(0),
                spares: Vec::new(),
                shadow: Vec::new(),
                device: None,
                lent,
            })
            .into()
    }

    fn create_texture(&mut self, desc: &TextureDesc) -> TextureId {
        let (width, height) = (desc.width.max(1), desc.height.max(1));
        // A depth render target is a depth-stencil resource; any other depth
        // texture is a single-channel float one, sampled or copied.
        let depth = desc.render_target && desc.format == TextureFormat::Depth32Float;
        let format = if depth {
            DXGI_FORMAT_D32_FLOAT
        } else {
            dxgi_format(desc.format)
        };
        let props = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let rdesc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: width as u64,
            Height: height,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: if depth {
                D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL | D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE
            } else if desc.render_target {
                D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET
            } else {
                D3D12_RESOURCE_FLAG_NONE
            },
            ..Default::default()
        };
        let clear = D3D12_CLEAR_VALUE {
            Format: format,
            Anonymous: if depth {
                D3D12_CLEAR_VALUE_0 {
                    DepthStencil: D3D12_DEPTH_STENCIL_VALUE {
                        Depth: 0.0,
                        Stencil: 0,
                    },
                }
            } else {
                D3D12_CLEAR_VALUE_0 { Color: [0.0; 4] }
            },
        };
        // A depth target rests as one: it only ever serves a pass.
        let state = if depth {
            D3D12_RESOURCE_STATE_DEPTH_WRITE
        } else if desc.render_target {
            D3D12_RESOURCE_STATE_RENDER_TARGET
        } else {
            TEXTURE_REST
        };
        let mut resource: Option<ID3D12Resource> = None;
        // SAFETY: the descriptions borrow locals for the call; the optimized
        // clear value is given only to a render target, in its own format.
        unsafe {
            self.device
                .CreateCommittedResource(
                    &props,
                    D3D12_HEAP_FLAG_NONE,
                    &rdesc,
                    state,
                    desc.render_target.then_some(&clear as *const _),
                    &mut resource,
                )
                .expect("failed to create a Direct3D 12 texture");
        }
        let resource = resource.expect("CreateCommittedResource returned no resource");
        let dsv = depth.then(|| {
            let dsv = self.allocate_dsv();
            // SAFETY: `resource` allows depth-stencil views; `dsv` is a free
            // handle.
            unsafe { self.device.CreateDepthStencilView(&resource, None, dsv) };
            dsv
        });
        let rtv = (desc.render_target && !depth).then(|| {
            let rtv = self.allocate_rtv();
            // SAFETY: `resource` allows render targets; `rtv` is a free handle.
            unsafe { self.device.CreateRenderTargetView(&resource, None, rtv) };
            // Clear once so a target sampled before it is drawn reads
            // transparent black, then move it to its resting state.
            self.ensure_recording();
            let cmd = &self.slots[self.slot].upload;
            // SAFETY: `cmd` is recording and the texture is in RENDER_TARGET.
            unsafe {
                cmd.ClearRenderTargetView(rtv, &[0.0; 4], None);
                cmd.ResourceBarrier(&[transition(
                    &resource,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    TEXTURE_REST,
                )]);
            }
            rtv
        });
        self.textures
            .insert(D3D12Texture {
                resource,
                format: desc.format,
                width,
                height,
                rtv,
                dsv,
                external: false,
            })
            .into()
    }

    fn create_texture_mipped(&mut self, desc: &TextureDesc, levels: &[&[u8]]) -> TextureId {
        let (width, height) = (desc.width.max(1), desc.height.max(1));
        let format = dxgi_format(desc.format);
        let props = D3D12_HEAP_PROPERTIES {
            Type: D3D12_HEAP_TYPE_DEFAULT,
            ..Default::default()
        };
        let rdesc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: width as u64,
            Height: height,
            DepthOrArraySize: 1,
            MipLevels: levels.len().max(1) as u16,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Layout: D3D12_TEXTURE_LAYOUT_UNKNOWN,
            Flags: D3D12_RESOURCE_FLAG_NONE,
            ..Default::default()
        };
        let mut resource: Option<ID3D12Resource> = None;
        // SAFETY: the descriptions borrow locals for the call.
        unsafe {
            self.device
                .CreateCommittedResource(
                    &props,
                    D3D12_HEAP_FLAG_NONE,
                    &rdesc,
                    TEXTURE_REST,
                    None,
                    &mut resource,
                )
                .expect("failed to create a Direct3D 12 texture");
        }
        let resource = resource.expect("CreateCommittedResource returned no resource");
        self.ensure_recording();
        let (mut w, mut h) = (width, height);
        for (k, bytes) in levels.iter().enumerate() {
            if k > 0 {
                (w, h) = ((w / 2).max(1), (h / 2).max(1));
            }
            let len = desc.format.data_size(w, h);
            if bytes.len() < len {
                break;
            }
            let row = desc.format.row_bytes(w) as u32;
            let (chunk, offset, pitch) =
                self.stage_rows(&bytes[..len], row, desc.format.block_rows(h));
            let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
                Offset: offset,
                Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                    Format: format,
                    Width: w,
                    Height: h,
                    Depth: 1,
                    RowPitch: pitch,
                },
            };
            let cmd = &self.slots[self.slot].upload;
            // SAFETY: `cmd` is recording; the texture rests in `TEXTURE_REST`
            // and returns to it; the staged footprint covers level `k` whole.
            unsafe {
                cmd.ResourceBarrier(&[transition(
                    &resource,
                    TEXTURE_REST,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                )]);
                cmd.CopyTextureRegion(
                    &level_location(&resource, k as u32),
                    0,
                    0,
                    0,
                    &placed_location(&chunk, footprint),
                    None,
                );
                cmd.ResourceBarrier(&[transition(
                    &resource,
                    D3D12_RESOURCE_STATE_COPY_DEST,
                    TEXTURE_REST,
                )]);
            }
        }
        self.textures
            .insert(D3D12Texture {
                resource,
                format: desc.format,
                width,
                height,
                rtv: None,
                dsv: None,
                external: false,
            })
            .into()
    }

    fn import_external(&mut self, image: &ExternalImage) -> Option<TextureId> {
        let ExternalImage::DxgiShared { width, height, .. } = *image else {
            return None;
        };
        let at = self.open_shared(image)?;
        let id = self.create_texture(&TextureDesc {
            width,
            height,
            format: TextureFormat::Bgra8UnormSrgb,
            render_target: false,
            label: "external image",
        });
        if let Some(t) = self.textures.get_mut(id.into()) {
            t.external = true;
        }
        self.copy_shared(id, at, image);
        Some(id)
    }

    fn adopt_external(&mut self, id: TextureId, image: &ExternalImage) -> bool {
        let Some(t) = self.textures.get(id.into()) else {
            return false;
        };
        if !t.external || (t.width, t.height) != image.size() {
            return false;
        }
        let Some(at) = self.open_shared(image) else {
            return false;
        };
        self.copy_shared(id, at, image);
        true
    }

    fn create_sampler(&mut self, desc: &SamplerDesc) -> SamplerId {
        let slot = self.allocate_sampler_slot();
        let desc = sampler_desc(desc);
        // SAFETY: `slot` is a free slot of the sampler heap.
        unsafe {
            self.device
                .CreateSampler(&desc, self.sampler_heap.cpu(slot));
        }
        self.samplers.insert(D3D12Sampler { slot, desc }).into()
    }

    fn create_pipeline(
        &mut self,
        desc: &PipelineDesc,
        layout: &InstanceLayout,
    ) -> Result<PipelineId, crate::instance::LayoutError> {
        layout.validate_against(&desc.instance_schema)?;
        let ShaderCode::Hlsl(source) = desc.code else {
            panic!(
                "the Direct3D 12 backend consumes HLSL, got {:?}",
                desc.code.lang()
            );
        };
        let scene = desc.builtin == BuiltinShader::Scene;
        let per_vertex = (D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0);
        let per_instance = (D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA, 1);
        // A scene draw adds its instances as slot 1, at the semantic indices
        // after the vertex attributes.
        let streams: &[(InstanceSchema, _)] = match desc.builtin {
            BuiltinShader::Scene => &[
                (desc.instance_schema, per_vertex),
                (scene::INSTANCE_SCHEMA, per_instance),
            ],
            BuiltinShader::Path
            | BuiltinShader::Mesh
            | BuiltinShader::PaintMesh
            | BuiltinShader::LineMesh => &[(desc.instance_schema, per_vertex)],
            _ => &[(desc.instance_schema, per_instance)],
        };
        let mut elements = Vec::new();
        for (slot, (schema, (class, step))) in streams.iter().enumerate() {
            let mut offset = 0u32;
            for a in schema.attributes {
                elements.push(InputElement {
                    format: attr_format(a.format),
                    slot: slot as u32,
                    offset,
                    class: *class,
                    step: *step,
                });
                offset += a.format.size() as u32;
            }
        }

        let root = if scene {
            &self.scene_root_signature
        } else {
            &self.root_signature
        };
        // Built off this thread: device init asks for every standard
        // pipeline, and a frame waits only for those it draws with.
        let build = Arc::new(PsoBuild {
            device: self.device.clone(),
            root: root.clone(),
            stages: Arc::clone(&self.shader_cache),
            label: desc.label,
            source,
            entries: (desc.vertex_entry, desc.fragment_entry),
            elements,
            fixed: Fixed::from(desc),
            built: OnceLock::new(),
        });
        self.workers
            .get_or_insert_with(|| PipelineWorkers::new("viso-d3d12-pipelines"))
            .start(&build);
        Ok(self
            .pipelines
            .insert(D3D12Pipeline {
                pso: Pso::Building(build),
                stride: layout.stride as u32,
                scene,
                program: None,
                compute: None,
            })
            .into())
    }

    fn create_compute_pipeline(&mut self, desc: &ComputePipelineDesc) -> Option<PipelineId> {
        let ShaderCode::Hlsl(source) = desc.code else {
            return None;
        };
        let cs = compile_profile(source, desc.entry, COMPUTE_PROFILE).ok()?;
        let root = serialize_compute_root_signature(&self.device, desc.writes).ok()?;
        let pso_desc = D3D12_COMPUTE_PIPELINE_STATE_DESC {
            // SAFETY: a borrowed copy of the root signature pointer, wrapped
            // in `ManuallyDrop` so the description never releases it; the
            // signature outlives the call.
            pRootSignature: unsafe { core::mem::transmute_copy(&root) },
            CS: bytecode(&cs),
            ..Default::default()
        };
        // SAFETY: the description borrows the blob and signature for the call.
        let pso: ID3D12PipelineState =
            unsafe { self.device.CreateComputePipelineState(&pso_desc) }.ok()?;
        Some(
            self.pipelines
                .insert(D3D12Pipeline {
                    pso: Pso::Ready(pso),
                    // A kernel has no vertex stride: it keeps its written slots.
                    stride: u32::from(desc.writes),
                    scene: false,
                    program: None,
                    compute: Some(root),
                })
                .into(),
        )
    }

    fn destroy_compute_pipeline(&mut self, id: PipelineId) {
        self.destroy_pipeline(id);
    }

    fn create_bind_group(&mut self, desc: &BindGroupDesc) -> BindGroupId {
        let uniform_count = desc
            .bindings
            .iter()
            .filter(|b| matches!(b, Binding::Uniform(_)))
            .count();
        if uniform_count > 1 {
            return self.create_scene_group(desc);
        }
        let mut textures: [Option<ID3D12Resource>; SRV_UNIT as usize] = Default::default();
        let mut formats = [TextureFormat::Rgba8Unorm; SRV_UNIT as usize];
        let mut texture_count = 0;
        let mut samplers = [None; PROGRAM_SAMPLERS as usize];
        let mut sampler_count = 0;
        let mut uniform = None;
        for binding in &desc.bindings {
            match *binding {
                Binding::Texture(id) => {
                    if texture_count < textures.len() {
                        let t = self.texture(id);
                        textures[texture_count] = Some(t.resource.clone());
                        formats[texture_count] = t.format;
                        texture_count += 1;
                    }
                }
                Binding::Sampler(id) => {
                    if sampler_count < samplers.len() {
                        samplers[sampler_count] = Some(id);
                        sampler_count += 1;
                    }
                }
                // The built-ins' uniforms are root constants; a user program
                // with a large block reads this buffer.
                Binding::Uniform(id) => uniform = Some(id),
            }
        }
        // A program reading fewer textures leaves the rest of the unit unread;
        // repeat the last one so the unit is complete for any program.
        for i in texture_count.max(1)..textures.len() {
            textures[i] = textures[i - 1].clone();
            formats[i] = formats[i - 1];
        }
        let srv_unit = if texture_count == 0 {
            0
        } else {
            let unit = self.allocate_srv_unit();
            for (i, (t, f)) in textures.iter().zip(formats).enumerate() {
                let srv = srv_desc(dxgi_format(f));
                // SAFETY: the view describes a live single-mip 2D texture and is
                // written into the group's own unit.
                unsafe {
                    self.device.CreateShaderResourceView(
                        t.as_ref(),
                        Some(&srv),
                        self.srv_heap.cpu(unit * SRV_UNIT + i as u32),
                    );
                }
            }
            unit
        };
        let sampler_slot = samplers[0].map_or(0, |id| {
            self.samplers
                .get(id.into())
                .expect("sampler handle does not resolve")
                .slot
        });
        let sampler_pair = match samplers {
            [Some(a), Some(b)] => Some(([a, b], self.acquire_sampler_pair([a, b]))),
            _ => None,
        };
        self.bind_groups
            .insert(D3D12BindGroup {
                srv_unit,
                owns_unit: texture_count > 0,
                sampler_slot,
                sampler_pair,
                uniform,
                scene: None,
            })
            .into()
    }

    type Compiler = D3D12Compiler;

    fn program_compiler(&self) -> D3D12Compiler {
        D3D12Compiler {
            device: self.device.clone(),
        }
    }

    fn install_program(&mut self, program: D3D12Program) -> PipelineId {
        self.pipelines
            .insert(D3D12Pipeline {
                pso: Pso::Ready(program.pso),
                stride: 0,
                scene: false,
                program: Some(program.root),
                compute: None,
            })
            .into()
    }

    fn destroy_buffer(&mut self, id: BufferId) {
        if self.buffers.get(id.into()).is_some() {
            self.retire_queue
                .retire(ResourceKind::Buffer, id.into(), self.current_epoch);
        }
    }

    fn destroy_texture(&mut self, id: TextureId) {
        if self.textures.get(id.into()).is_some() {
            self.retire_queue
                .retire(ResourceKind::Texture, id.into(), self.current_epoch);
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

    fn buffer_busy(&self, id: BufferId) -> bool {
        let Some(buf) = self.buffers.get(id.into()) else {
            return false;
        };
        // SAFETY: reading a live fence's value has no preconditions.
        buf.read_at.get() > unsafe { self.fence.GetCompletedValue() }
    }

    fn mapped_buffer(&mut self, id: BufferId) -> Option<NonNull<u8>> {
        let buf = self.buffers.get(id.into())?;
        // A buffer in write-combined memory stays the backend's to copy into:
        // what the caller reads back of it would crawl.
        if buf.lent {
            NonNull::new(buf.ptr)
        } else {
            None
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
        if bytes.is_empty() {
            return;
        }
        if buf.device.is_some() {
            debug_assert!(false, "write_buffer on a buffer only the device writes");
            return;
        }
        // SAFETY: reading a live fence's value has no preconditions.
        let done = unsafe { self.fence.GetCompletedValue() };
        if buf.read_at.get() > done {
            self.move_buffer(id, done);
        }
        let buf = self
            .buffers
            .get_mut(id.into())
            .expect("buffer handle does not resolve");
        let end = offset + bytes.len();
        // SAFETY: the mapping covers `len` bytes and the range was checked; no
        // submission that could read it is unfinished; the heap is
        // write-combined and coherent, so no flush is needed.
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), buf.ptr.add(offset), bytes.len());
        }
        if !buf.shadow.is_empty() {
            buf.shadow[offset..end].copy_from_slice(bytes);
            for spare in &mut buf.spares {
                spare.stale = if spare.stale.start >= spare.stale.end {
                    offset..end
                } else {
                    spare.stale.start.min(offset)..spare.stale.end.max(end)
                };
            }
        }
    }

    fn write_texture(&mut self, id: TextureId, x: u32, y: u32, w: u32, h: u32, bytes: &[u8]) {
        let t = self.texture(id);
        // A block format's rows are rows of blocks, its footprint whole blocks.
        let block = t.format.block();
        let row = t.format.row_bytes(w) as u32;
        let rows = t.format.block_rows(h);
        let len = t.format.data_size(w, h);
        assert!(
            bytes.len() >= len,
            "write_texture: {} bytes < a {}x{} region of {:?}",
            bytes.len(),
            w,
            h,
            t.format
        );
        if len == 0 {
            return;
        }
        let (resource, format) = (t.resource.clone(), dxgi_format(t.format));
        self.ensure_recording();
        let (chunk, offset, pitch) = self.stage_rows(&bytes[..len], row, rows);
        let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: offset,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: format,
                Width: w.next_multiple_of(block.width),
                Height: h.next_multiple_of(block.height),
                Depth: 1,
                RowPitch: pitch,
            },
        };
        let cmd = &self.slots[self.slot].upload;
        // SAFETY: `cmd` is recording; the texture rests in `TEXTURE_REST` and
        // returns to it; the staged footprint covers the `w`×`h` region.
        unsafe {
            cmd.ResourceBarrier(&[transition(
                &resource,
                TEXTURE_REST,
                D3D12_RESOURCE_STATE_COPY_DEST,
            )]);
            cmd.CopyTextureRegion(
                &subresource_location(&resource),
                x,
                y,
                0,
                &placed_location(&chunk, footprint),
                None,
            );
            cmd.ResourceBarrier(&[transition(
                &resource,
                D3D12_RESOURCE_STATE_COPY_DEST,
                TEXTURE_REST,
            )]);
        }
    }

    fn create_surface(&mut self, raw: RawWindowHandle, width: u32, height: u32) -> SurfaceId {
        let RawWindowHandle::Win32 { hwnd, present, .. } = raw else {
            panic!("D3D12Backend cannot present to {raw:?}");
        };
        let hwnd = HWND(hwnd);
        let composed = composed(hwnd);
        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: width.max(1),
            Height: height.max(1),
            Format: SWAP_FORMAT,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: SWAP_BUFFERS,
            Scaling: DXGI_SCALING_STRETCH,
            // Sequential, not discard: a back buffer keeps the frame it last
            // showed, so a frame redraws only what changed since.
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: match composed {
                true => DXGI_ALPHA_MODE_PREMULTIPLIED,
                false => DXGI_ALPHA_MODE_IGNORE,
            },
            Flags: SWAP_FLAGS.0 as u32,
        };
        // SAFETY: the platform layer hands over a live window that outlives the
        // surface; the swapchain presents from this backend's queue.
        let (swapchain, waitable, composition) = unsafe {
            let (swapchain, composition) = match composed {
                true => {
                    let swapchain: IDXGISwapChain3 = self
                        .factory
                        .CreateSwapChainForComposition(&self.queue, &desc, None)
                        .and_then(|s| s.cast())
                        .expect("failed to create a composition swapchain");
                    let device: IDCompositionDevice =
                        DCompositionCreateDevice2(None::<&windows::core::IUnknown>)
                            .expect("failed to open DirectComposition");
                    let target = device
                        .CreateTargetForHwnd(hwnd, true)
                        .expect("failed to target the window");
                    let visual = device.CreateVisual().expect("failed to create a visual");
                    visual
                        .SetContent(&swapchain)
                        .and_then(|()| target.SetRoot(&visual))
                        .and_then(|()| device.Commit())
                        .expect("failed to show the swapchain");
                    let composition = Composition {
                        _device: device,
                        _target: target,
                        _visual: visual,
                    };
                    (swapchain, Some(composition))
                }
                false => {
                    let swapchain: IDXGISwapChain3 = self
                        .factory
                        .CreateSwapChainForHwnd(&self.queue, hwnd, &desc, None, None)
                        .and_then(|s| s.cast())
                        .expect("failed to create a DXGI swapchain");
                    let _ = self
                        .factory
                        .MakeWindowAssociation(hwnd, DXGI_MWA_NO_ALT_ENTER);
                    (swapchain, None)
                }
            };
            swapchain
                .SetMaximumFrameLatency(1)
                .expect("set the swapchain frame latency");
            let waitable = swapchain.GetFrameLatencyWaitableObject();
            (swapchain, waitable, composition)
        };
        let rtvs = std::array::from_fn(|_| self.allocate_rtv());
        let buffers = self.fetch_buffers(&swapchain, &rtvs, ColorSpace::Srgb);
        let extent = (desc.Width, desc.Height);
        self.surfaces
            .insert(D3D12Surface {
                swapchain,
                waitable,
                waited: false,
                buffers,
                rtvs,
                width,
                height,
                extent,
                stale: extent != (width, height),
                presents: 0,
                presented: [0; SWAP_BUFFERS as usize],
                _composition: composition,
                timing: PresentTiming::new(present),
                space: ColorSpace::Srgb,
                light: std::cell::Cell::new(None),
            })
            .into()
    }

    fn resize_surface(&mut self, id: SurfaceId, width: u32, height: u32) {
        let s = self.surface_mut(id);
        s.width = width;
        s.height = height;
        if s.extent != (width, height) {
            s.stale = true;
        }
    }

    fn destroy_surface(&mut self, id: SurfaceId) {
        if self.surfaces.get(id.into()).is_none() {
            return;
        }
        if self.acquired.is_some() {
            self.abandon_frame(id);
        } else {
            self.submit();
            self.wait_idle();
            self.reclaim_completed();
        }
        let s = self.surfaces.remove(id.into()).expect("checked");
        self.rtv_free.extend(s.rtvs);
        // SAFETY: the queue is idle, so nothing waits on or presents to the
        // swapchain; its latency handle is closed exactly once. The buffers
        // and the swapchain release on drop.
        unsafe {
            let _ = CloseHandle(s.waitable);
        }
    }

    fn begin_frame(&mut self, surface: SurfaceId) -> Option<Frame> {
        if self.lost {
            return None;
        }
        self.reclaim_completed();
        if let Some(open) = self.acquired.map(|a| a.surface) {
            // A frame begun and never presented: drop it as a lost frame.
            self.abandon_frame(open);
        }
        if self.surface(surface).stale && !self.rebuild_swapchain(surface) {
            return None;
        }
        let s = self.surface_mut(surface);
        if !s.waited {
            // SAFETY: `waitable` is the swapchain's live latency object.
            let ready = unsafe { WaitForSingleObjectEx(s.waitable, FRAME_WAIT_MS, true) };
            if ready != WAIT_OBJECT_0 {
                return None;
            }
            s.waited = true;
        }
        // SAFETY: querying a live swapchain has no preconditions.
        let image = unsafe { s.swapchain.GetCurrentBackBufferIndex() };
        self.ensure_recording();
        self.acquired = Some(Acquired {
            surface,
            image,
            in_rt: false,
        });
        self.current_epoch = self.current_epoch.next();
        Some(Frame {
            surface,
            drawable: image,
        })
    }

    fn encode(&mut self, list: &DrawList<'_>) {
        if self.lost {
            return;
        }
        let mut quad_indices = self.quad_indices;
        crate::backend::quad_index_buffer(self, &mut quad_indices);
        self.quad_indices = quad_indices;
        self.ensure_recording();
        for (i, pass) in list.passes.iter().enumerate() {
            self.record_dispatches(list.dispatches_before(i));
            self.record_pass(pass, &list.commands[pass.command_range()]);
        }
        self.record_dispatches(list.dispatches_before(list.passes.len()));
        if self.acquired.is_none() {
            // Offscreen-only work never reaches `begin_frame`, so reclaim here too.
            self.submit();
            self.reclaim_completed();
        }
    }

    fn present(&mut self, frame: Frame) {
        self.present_with_damage(frame, &[]);
    }

    fn flush(&mut self) {
        if self.lost || self.acquired.is_some() {
            return;
        }
        self.submit();
        self.reclaim_completed();
    }

    fn frame_age(&self, frame: Frame) -> u32 {
        let Some(s) = self.surfaces.get(frame.surface.into()) else {
            return 0;
        };
        match s.presented.get(frame.drawable as usize) {
            Some(&at) if at > 0 => u32::try_from(s.presents + 1 - at).unwrap_or(0),
            _ => 0,
        }
    }

    fn present_with_damage(&mut self, frame: Frame, damage: &[(u32, u32, u32, u32)]) {
        let Some(acq) = self.acquired.filter(|a| a.surface == frame.surface) else {
            return;
        };
        self.acquired = None;
        if acq.in_rt {
            let buffer = self.surface(frame.surface).buffers[acq.image as usize].clone();
            // SAFETY: the recording is open (begin_frame opened it) and the back
            // buffer is in RENDER_TARGET.
            unsafe {
                self.slots[self.slot].draw.ResourceBarrier(&[transition(
                    &buffer,
                    D3D12_RESOURCE_STATE_RENDER_TARGET,
                    D3D12_RESOURCE_STATE_PRESENT,
                )]);
            }
        }
        let slot = &mut self.slots[self.slot];
        slot.timed = None;
        if let Some(clock) = &self.clock
            && slot.clocking
        {
            let first = 2 * self.slot as u32;
            // SAFETY: the recording is open; the end stamp follows the start
            // the upload list wrote, which the same submission runs first,
            // and both resolve into this slot's pair of the readback buffer.
            unsafe {
                slot.draw
                    .EndQuery(&clock.heap, D3D12_QUERY_TYPE_TIMESTAMP, first + 1);
                slot.draw.ResolveQueryData(
                    &clock.heap,
                    D3D12_QUERY_TYPE_TIMESTAMP,
                    first,
                    2,
                    &clock.readback,
                    u64::from(first) * 8,
                );
            }
            slot.timed = Some(self.current_epoch.0);
        }
        self.submit();
        let mut rects = std::mem::take(&mut self.present_rects);
        rects.clear();
        rects.extend(damage.iter().map(|&(x, y, w, h)| RECT {
            left: x as i32,
            top: y as i32,
            right: (x + w) as i32,
            bottom: (y + h) as i32,
        }));
        let s = self
            .surfaces
            .get_mut(frame.surface.into())
            .expect("live surface");
        s.waited = false;
        let params = DXGI_PRESENT_PARAMETERS {
            DirtyRectsCount: rects.len() as u32,
            pDirtyRects: if rects.is_empty() {
                std::ptr::null_mut()
            } else {
                rects.as_mut_ptr()
            },
            pScrollRect: std::ptr::null_mut(),
            pScrollOffset: std::ptr::null_mut(),
        };
        // SAFETY: the back buffer's commands were just submitted on the
        // swapchain's queue, ending in PRESENT; `rects` outlives the call.
        let hr = unsafe { s.swapchain.Present1(1, DXGI_PRESENT(0), &params) };
        self.present_rects = rects;
        s.presents += 1;
        let presents = s.presents;
        if let Some(at) = s.presented.get_mut(acq.image as usize) {
            *at = presents;
        }
        if hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET {
            // SAFETY: querying the removal reason has no preconditions.
            let reason = unsafe { self.device.GetDeviceRemovedReason() };
            eprintln!("[viso] the Direct3D 12 device was removed: {reason:?}");
            self.lost = true;
            return;
        }
        if hr.is_err() {
            s.stale = true;
        }
        // Only a frame queued for the screen has a time on it: an occluded
        // window's present (a success status) shows nothing.
        if hr == windows::core::HRESULT(0) {
            let swapchain = &s.swapchain;
            s.timing.after_present(swapchain);
        } else {
            s.timing.unknown();
        }
    }

    fn is_lost(&self) -> bool {
        self.lost
    }

    fn abandon_frame(&mut self, _surface: SurfaceId) {
        if let Some(acq) = self.acquired.take() {
            // The frame is abandoned: execute only the uploads and discard the
            // draw list (its allocator is reset when the slot reopens), leaving
            // the back buffer in PRESENT for the next frame to take again.
            if let Some(epoch) = self.recording.take() {
                self.fence_value += 1;
                let slot = &mut self.slots[self.slot];
                // SAFETY: both lists are recording and closed exactly once.
                unsafe {
                    let _ = slot.upload.Close();
                    let _ = slot.draw.Close();
                    self.queue.ExecuteCommandLists(&slot.lists[..1]);
                    let _ = self.queue.Signal(&self.fence, self.fence_value);
                }
                slot.fence_value = self.fence_value;
                slot.epoch = epoch;
                self.slot = (self.slot + 1) % FRAMES_IN_FLIGHT;
            }
            self.surface_mut(acq.surface).stale = true;
        } else {
            self.submit();
        }
        self.wait_idle();
        self.reclaim_completed();
    }

    fn caps(&self) -> &Caps {
        &self.caps
    }

    fn surface_format(&self, surface: SurfaceId) -> TextureFormat {
        swap_formats(self.surface(surface).space).1
    }

    fn surface_color_space(&self, surface: SurfaceId) -> ColorSpace {
        self.surface(surface).space
    }

    /// Extended linear sRGB is scRGB: half-float buffers read through
    /// `RGB_FULL_G10_NONE_P709`, where the swapchain presents it.
    fn set_surface_color_space(&mut self, id: SurfaceId, space: ColorSpace) -> bool {
        let s = self.surface(id);
        if s.space == space {
            return true;
        }
        let dxgi_space = match space {
            ColorSpace::Srgb => DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709,
            ColorSpace::ExtendedLinearSrgb => DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709,
            _ => return false,
        };
        let swapchain = s.swapchain.clone();
        let (w, h) = (s.extent.0.max(1), s.extent.1.max(1));
        // SAFETY: a query of the live swapchain.
        let presents = unsafe { swapchain.CheckColorSpaceSupport(dxgi_space) }
            .is_ok_and(|f| f & DXGI_SWAP_CHAIN_COLOR_SPACE_SUPPORT_FLAG_PRESENT.0 as u32 != 0);
        if !presents {
            return false;
        }
        // Every reference to the old buffers must be gone before they are
        // made again in the other format.
        self.wait_idle();
        let s = self.surface_mut(id);
        s.buffers.clear();
        let rtvs = s.rtvs;
        // SAFETY: the device is idle and the surface held the only references
        // to the buffers; the flags match the swapchain's creation, and the
        // color space was checked to present.
        let made = unsafe {
            swapchain
                .ResizeBuffers(SWAP_BUFFERS, w, h, swap_formats(space).0, SWAP_FLAGS)
                .and_then(|()| swapchain.SetColorSpace1(dxgi_space))
        };
        let space = if made.is_ok() {
            space
        } else {
            // Back to the buffers it had, which presented before.
            // SAFETY: as above.
            unsafe {
                swapchain
                    .ResizeBuffers(SWAP_BUFFERS, w, h, SWAP_FORMAT, SWAP_FLAGS)
                    .expect("resize the swapchain buffers");
            }
            ColorSpace::Srgb
        };
        let buffers = self.fetch_buffers(&swapchain, &rtvs, space);
        let s = self.surface_mut(id);
        s.buffers = buffers;
        s.extent = (w, h);
        s.presented = [0; SWAP_BUFFERS as usize];
        s.space = space;
        s.light.set(None);
        made.is_ok()
    }

    fn surface_headroom(&self, surface: SurfaceId) -> f32 {
        self.display_light(surface)
            .map_or(1.0, |l| (l.peak / l.white).max(1.0))
    }

    fn surface_white(&self, surface: SurfaceId) -> f32 {
        self.display_light(surface)
            .map_or(1.0, |l| l.white / SCRGB_WHITE_NITS)
    }

    fn time_frames(&mut self, on: bool) {
        if let Some(clock) = &mut self.clock {
            if on && !clock.on {
                clock.read.clear();
            }
            clock.on = on;
        }
    }

    fn frame_epoch(&self) -> u64 {
        self.current_epoch.0
    }

    fn finished_frame_times(&mut self, out: &mut Vec<(u64, u64)>) {
        let Some(clock) = &mut self.clock else {
            return;
        };
        // SAFETY: reading a live fence's value has no preconditions.
        let completed = unsafe { self.fence.GetCompletedValue() };
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if slot.fence_value <= completed {
                clock.read(slot, index);
            }
        }
        clock.read.sort_unstable_by_key(|&(epoch, _)| epoch);
        out.append(&mut clock.read);
    }
}

impl Drop for D3D12Backend {
    fn drop(&mut self) {
        self.wait_idle();
        // SAFETY: the queue is idle, so no command references anything below;
        // each handle is closed exactly once. COM objects release on drop.
        unsafe {
            for s in self.surfaces.drain() {
                let _ = CloseHandle(s.waitable);
            }
            let _ = CloseHandle(self.fence_event);
            let _ = CloseHandle(self.shared_event);
        }
    }
}

/// The first hardware adapter, by GPU preference, that creates a Direct3D 12
/// device at feature level 11.0 — or WARP when none does.
fn create_device(factory: &IDXGIFactory6) -> Option<ID3D12Device> {
    let mut device: Option<ID3D12Device> = None;
    // SAFETY: adapter enumeration and device creation have no preconditions
    // beyond live arguments.
    unsafe {
        let mut i = 0;
        while let Ok(adapter) = factory
            .EnumAdapterByGpuPreference::<IDXGIAdapter1>(i, DXGI_GPU_PREFERENCE_HIGH_PERFORMANCE)
        {
            i += 1;
            let software = adapter
                .GetDesc1()
                .is_ok_and(|d| d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0);
            if !software
                && D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_11_0, &mut device).is_ok()
                && device.is_some()
            {
                return device;
            }
        }
        let warp: IDXGIAdapter = factory.EnumWarpAdapter().ok()?;
        D3D12CreateDevice(&warp, D3D_FEATURE_LEVEL_11_0, &mut device).ok()?;
    }
    device
}

/// Whether buffers can live in the GPU-upload heap (resizable BAR).
/// Whether the device shares cache-coherent memory with the CPU (most
/// integrated GPUs).
fn is_cache_coherent_uma(device: &ID3D12Device) -> bool {
    let mut arch = D3D12_FEATURE_DATA_ARCHITECTURE::default();
    // SAFETY: the pointer and size describe `arch`, the structure the
    // feature expects, its node index 0, the device's one adapter.
    unsafe {
        device
            .CheckFeatureSupport(
                D3D12_FEATURE_ARCHITECTURE,
                (&mut arch as *mut D3D12_FEATURE_DATA_ARCHITECTURE).cast(),
                size_of::<D3D12_FEATURE_DATA_ARCHITECTURE>() as u32,
            )
            .is_ok()
            && arch.UMA.as_bool()
            && arch.CacheCoherentUMA.as_bool()
    }
}

fn supports_gpu_upload_heap(device: &ID3D12Device) -> bool {
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
    // SAFETY: the pointer and size describe `options`, the structure the
    // feature expects; older runtimes reject the query, which reads as no.
    unsafe {
        device
            .CheckFeatureSupport(
                D3D12_FEATURE_D3D12_OPTIONS16,
                (&mut options as *mut D3D12_FEATURE_DATA_D3D12_OPTIONS16).cast(),
                size_of::<D3D12_FEATURE_DATA_D3D12_OPTIONS16>() as u32,
            )
            .is_ok()
            && options.GPUUploadHeapSupported.as_bool()
    }
}

/// The shared root signature: root constants at `b0`, an SRV table at `t0..t1`
/// and a sampler table at `s0`, visible to every stage.
/// The shared root signature every built-in pipeline is drawn under.
fn create_root_signature(device: &ID3D12Device) -> ID3D12RootSignature {
    serialize_root_signature(device, None, false)
        .unwrap_or_else(|e| panic!("failed to create the Direct3D 12 root signature: {e}"))
}

/// A root signature: the uniforms at `b0` (root constants, or a root
/// constant-buffer view when `uniform_buffer`), the texture table at `t0` and
/// the sampler table at `s0`. A program's — `program` holds its table sizes —
/// appends the instance array's root view at `t0, space1` and reads no input
/// layout.
fn serialize_root_signature(
    device: &ID3D12Device,
    program: Option<(u32, u32)>,
    uniform_buffer: bool,
) -> Result<ID3D12RootSignature, String> {
    let (textures, samplers) = program.unwrap_or((BUILTIN_TEXTURES, BUILTIN_SAMPLERS));
    let srv_range = [D3D12_DESCRIPTOR_RANGE {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SRV,
        NumDescriptors: textures,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: 0,
    }];
    let sampler_range = [D3D12_DESCRIPTOR_RANGE {
        RangeType: D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER,
        NumDescriptors: samplers,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: 0,
    }];
    let table = |ranges: &[D3D12_DESCRIPTOR_RANGE]| D3D12_ROOT_PARAMETER {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                NumDescriptorRanges: ranges.len() as u32,
                pDescriptorRanges: ranges.as_ptr(),
            },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let root_view = |ty, space| D3D12_ROOT_PARAMETER {
        ParameterType: ty,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            Descriptor: D3D12_ROOT_DESCRIPTOR {
                ShaderRegister: 0,
                RegisterSpace: space,
            },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let uniforms = if uniform_buffer {
        root_view(D3D12_ROOT_PARAMETER_TYPE_CBV, 0)
    } else {
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Constants: D3D12_ROOT_CONSTANTS {
                    ShaderRegister: 0,
                    RegisterSpace: 0,
                    Num32BitValues: (InlineUniforms::MAX / 4) as u32,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        }
    };
    let params = [
        uniforms,
        table(&srv_range),
        table(&sampler_range),
        root_view(D3D12_ROOT_PARAMETER_TYPE_SRV, 1),
    ];
    let count = if program.is_some() { 4 } else { 3 };
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: count,
        pParameters: params.as_ptr(),
        NumStaticSamplers: 0,
        pStaticSamplers: core::ptr::null(),
        Flags: if program.is_some() {
            D3D12_ROOT_SIGNATURE_FLAG_NONE
        } else {
            D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT
        },
    };
    let mut blob: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the description and the ranges it points at are live locals; the
    // serialized blob is read within its own size.
    unsafe {
        if let Err(e) = D3D12SerializeRootSignature(
            &desc,
            D3D_ROOT_SIGNATURE_VERSION_1,
            &mut blob,
            Some(&mut errors),
        ) {
            let log = errors.map(|b| blob_bytes(&b).to_vec()).unwrap_or_default();
            return Err(format!(
                "root signature serialization failed: {e}\n{}",
                String::from_utf8_lossy(&log)
            ));
        }
        let blob = blob.ok_or("root signature serialization returned no blob")?;
        device
            .CreateRootSignature(0, blob_bytes(&blob))
            .map_err(|e| e.to_string())
    }
}

/// The scene programs' root signature: a constant-buffer view per uniform
/// slot (`b0..`), a table of the texture slots (`t0..`) and one of the
/// sampler slots (`s0..`).
fn serialize_scene_root_signature(device: &ID3D12Device) -> Result<ID3D12RootSignature, String> {
    let range = |ty, n| {
        [D3D12_DESCRIPTOR_RANGE {
            RangeType: ty,
            NumDescriptors: n,
            BaseShaderRegister: 0,
            RegisterSpace: 0,
            OffsetInDescriptorsFromTableStart: 0,
        }]
    };
    let srv_range = range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, scene::TEXTURE_SLOTS as u32);
    let sampler_range = range(
        D3D12_DESCRIPTOR_RANGE_TYPE_SAMPLER,
        scene::SAMPLER_SLOTS as u32,
    );
    let table = |ranges: &[D3D12_DESCRIPTOR_RANGE]| D3D12_ROOT_PARAMETER {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE {
                NumDescriptorRanges: ranges.len() as u32,
                pDescriptorRanges: ranges.as_ptr(),
            },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let cbv = |register: u32| D3D12_ROOT_PARAMETER {
        ParameterType: D3D12_ROOT_PARAMETER_TYPE_CBV,
        Anonymous: D3D12_ROOT_PARAMETER_0 {
            Descriptor: D3D12_ROOT_DESCRIPTOR {
                ShaderRegister: register,
                RegisterSpace: 0,
            },
        },
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
    };
    let mut params: Vec<D3D12_ROOT_PARAMETER> = (0..scene::UNIFORM_SLOTS as u32).map(cbv).collect();
    params.push(table(&srv_range));
    params.push(table(&sampler_range));
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        NumStaticSamplers: 0,
        pStaticSamplers: core::ptr::null(),
        Flags: D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT,
    };
    let mut blob: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the description and the ranges it points at are live locals; the
    // serialized blob is read within its own size.
    unsafe {
        if let Err(e) = D3D12SerializeRootSignature(
            &desc,
            D3D_ROOT_SIGNATURE_VERSION_1,
            &mut blob,
            Some(&mut errors),
        ) {
            let log = errors.map(|b| blob_bytes(&b).to_vec()).unwrap_or_default();
            return Err(format!(
                "root signature serialization failed: {e}\n{}",
                String::from_utf8_lossy(&log)
            ));
        }
        let blob = blob.ok_or("root signature serialization returned no blob")?;
        device
            .CreateRootSignature(0, blob_bytes(&blob))
            .map_err(|e| e.to_string())
    }
}

/// `source`'s `entry` compiled for the vertex or the `pixel` stage, or the
/// compiler's log.
fn compile_stage(source: &str, entry: &str, pixel: bool) -> Result<ID3DBlob, String> {
    compile_profile(
        source,
        entry,
        if pixel { PIXEL_PROFILE } else { VERTEX_PROFILE },
    )
}

/// `source`'s `entry` compiled for `profile`, or the compiler's log: read
/// from the app's cache when an earlier run compiled the same, else compiled
/// and kept there.
fn compile_profile(source: &str, entry: &str, profile: &CStr) -> Result<ID3DBlob, String> {
    let dir = crate::dxbc_cache::dir();
    let compile = crate::dxbc_cache::Compile {
        source,
        entry,
        profile: profile.to_bytes(),
        flags: D3DCOMPILE_OPTIMIZATION_LEVEL3,
    };
    if let Some(blob) = dir
        .as_deref()
        .and_then(|dir| crate::dxbc_cache::load(dir, &compile))
        .and_then(|code| code_blob(&code))
    {
        return Ok(blob);
    }
    let blob = fxc_compile(source, entry, profile)?;
    if let Some(dir) = &dir {
        crate::dxbc_cache::store(dir, &compile, blob_bytes(&blob));
    }
    Ok(blob)
}

/// `code` in a blob of its own.
fn code_blob(code: &[u8]) -> Option<ID3DBlob> {
    // SAFETY: the blob is created `code.len()` bytes long, and its buffer is
    // written within that length before anything reads it.
    unsafe {
        let blob = D3DCreateBlob(code.len()).ok()?;
        core::ptr::copy_nonoverlapping(
            code.as_ptr(),
            blob.GetBufferPointer().cast::<u8>(),
            code.len(),
        );
        Some(blob)
    }
}

/// `source`'s `entry` compiled by FXC for `profile`, or the compiler's log.
fn fxc_compile(source: &str, entry: &str, profile: &CStr) -> Result<ID3DBlob, String> {
    let entry_c = CString::new(entry).map_err(|_| format!("entry name `{entry}` holds a NUL"))?;
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source pointer and length describe `source`; the entry and
    // profile are NUL-terminated and outlive the call.
    let result = unsafe {
        D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            PCSTR::null(),
            None,
            None,
            PCSTR(entry_c.as_ptr().cast()),
            PCSTR(profile.as_ptr().cast()),
            D3DCOMPILE_OPTIMIZATION_LEVEL3,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    if let Err(e) = result {
        let log = errors.map(|b| blob_bytes(&b).to_vec()).unwrap_or_default();
        return Err(format!(
            "HLSL compile of `{entry}` ({}) failed: {e}\n{}",
            profile.to_string_lossy(),
            String::from_utf8_lossy(&log)
        ));
    }
    code.ok_or_else(|| "D3DCompile returned no bytecode".to_owned())
}

/// A render-target blend description for `blend`.
fn blend_desc(blend: BlendMode) -> D3D12_RENDER_TARGET_BLEND_DESC {
    let (enable, source, dest, dest_alpha) = match blend {
        BlendMode::Replace => (false, D3D12_BLEND_ONE, D3D12_BLEND_ZERO, D3D12_BLEND_ZERO),
        BlendMode::PremultipliedOver => (
            true,
            D3D12_BLEND_ONE,
            D3D12_BLEND_INV_SRC_ALPHA,
            D3D12_BLEND_INV_SRC_ALPHA,
        ),
        BlendMode::DestinationOut => (
            true,
            D3D12_BLEND_ZERO,
            D3D12_BLEND_INV_SRC_ALPHA,
            D3D12_BLEND_INV_SRC_ALPHA,
        ),
        BlendMode::DestinationIn => (
            true,
            D3D12_BLEND_ZERO,
            D3D12_BLEND_SRC_ALPHA,
            D3D12_BLEND_SRC_ALPHA,
        ),
        BlendMode::Multiply => (
            true,
            D3D12_BLEND_ZERO,
            D3D12_BLEND_SRC_COLOR,
            D3D12_BLEND_SRC_ALPHA,
        ),
        BlendMode::Filtered => (
            true,
            D3D12_BLEND_ONE,
            D3D12_BLEND_SRC1_COLOR,
            D3D12_BLEND_SRC1_ALPHA,
        ),
    };
    D3D12_RENDER_TARGET_BLEND_DESC {
        BlendEnable: enable.into(),
        LogicOpEnable: false.into(),
        SrcBlend: source,
        DestBlend: dest,
        BlendOp: D3D12_BLEND_OP_ADD,
        SrcBlendAlpha: source,
        DestBlendAlpha: dest_alpha,
        BlendOpAlpha: D3D12_BLEND_OP_ADD,
        LogicOp: D3D12_LOGIC_OP_NOOP,
        RenderTargetWriteMask: D3D12_COLOR_WRITE_ENABLE_ALL.0 as u8,
    }
}

/// A triangle-list pipeline state drawing into one `color_format` target
/// under `root`, reading `elements` as its input layout.
/// The fixed-function state of a pipeline: what `desc` says of blending,
/// depth and culling.
#[derive(Clone, Copy)]
struct Fixed {
    color_format: TextureFormat,
    blend: BlendMode,
    depth: Option<DepthState>,
    cull: CullMode,
}

impl From<&PipelineDesc> for Fixed {
    fn from(desc: &PipelineDesc) -> Self {
        Fixed {
            color_format: desc.color_format,
            blend: desc.blend,
            depth: desc.depth,
            cull: desc.cull,
        }
    }
}

fn create_pso(
    device: &ID3D12Device,
    root: &ID3D12RootSignature,
    vs: &ID3DBlob,
    ps: &ID3DBlob,
    elements: &[D3D12_INPUT_ELEMENT_DESC],
    fixed: impl Into<Fixed>,
) -> Result<ID3D12PipelineState, String> {
    let Fixed {
        color_format,
        blend,
        depth,
        cull,
    } = fixed.into();
    let mut blend_state = D3D12_BLEND_DESC::default();
    blend_state.RenderTarget[0] = blend_desc(blend);
    let stencil_op = D3D12_DEPTH_STENCILOP_DESC {
        StencilFailOp: D3D12_STENCIL_OP_KEEP,
        StencilDepthFailOp: D3D12_STENCIL_OP_KEEP,
        StencilPassOp: D3D12_STENCIL_OP_KEEP,
        StencilFunc: D3D12_COMPARISON_FUNC_ALWAYS,
    };
    let mut rtv_formats = [DXGI_FORMAT_UNKNOWN; 8];
    rtv_formats[0] = dxgi_format(color_format);
    let desc = D3D12_GRAPHICS_PIPELINE_STATE_DESC {
        // SAFETY: a borrowed copy of the root signature pointer, wrapped in
        // `ManuallyDrop` so the description never releases it; the
        // signature outlives the call.
        pRootSignature: unsafe { core::mem::transmute_copy(root) },
        VS: bytecode(vs),
        PS: bytecode(ps),
        BlendState: blend_state,
        SampleMask: u32::MAX,
        RasterizerState: D3D12_RASTERIZER_DESC {
            FillMode: D3D12_FILL_MODE_SOLID,
            CullMode: match cull {
                CullMode::None => D3D12_CULL_MODE_NONE,
                CullMode::Back => D3D12_CULL_MODE_BACK,
                CullMode::Front => D3D12_CULL_MODE_FRONT,
            },
            // A face counter-clockwise in clip space is counter-clockwise on
            // the target, whose y the viewport flips.
            FrontCounterClockwise: true.into(),
            DepthClipEnable: true.into(),
            ..Default::default()
        },
        DepthStencilState: D3D12_DEPTH_STENCIL_DESC {
            DepthEnable: depth.is_some().into(),
            DepthWriteMask: if depth.is_some_and(|d| d.write) {
                D3D12_DEPTH_WRITE_MASK_ALL
            } else {
                D3D12_DEPTH_WRITE_MASK_ZERO
            },
            DepthFunc: depth.map_or(D3D12_COMPARISON_FUNC_ALWAYS, |d| comparison(d.compare)),
            StencilEnable: false.into(),
            StencilReadMask: 0xff,
            StencilWriteMask: 0xff,
            FrontFace: stencil_op,
            BackFace: stencil_op,
        },
        InputLayout: D3D12_INPUT_LAYOUT_DESC {
            pInputElementDescs: if elements.is_empty() {
                core::ptr::null()
            } else {
                elements.as_ptr()
            },
            NumElements: elements.len() as u32,
        },
        PrimitiveTopologyType: D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        NumRenderTargets: 1,
        RTVFormats: rtv_formats,
        DSVFormat: if depth.is_some() {
            DXGI_FORMAT_D32_FLOAT
        } else {
            DXGI_FORMAT_UNKNOWN
        },
        SampleDesc: DXGI_SAMPLE_DESC {
            Count: 1,
            Quality: 0,
        },
        ..Default::default()
    };
    // SAFETY: every pointer in the description borrows a live local or blob for
    // the call; the bytecode reads what the root signature declares.
    unsafe { device.CreateGraphicsPipelineState(&desc) }.map_err(|e| e.to_string())
}

/// A free handle of a CPU-only view heap of type `ty`, opening a new heap of
/// [`RTV_BLOCK`] views when `free` is empty.
fn allocate_view(
    device: &ID3D12Device,
    ty: D3D12_DESCRIPTOR_HEAP_TYPE,
    increment: u32,
    heaps: &mut Vec<ID3D12DescriptorHeap>,
    free: &mut Vec<D3D12_CPU_DESCRIPTOR_HANDLE>,
) -> D3D12_CPU_DESCRIPTOR_HANDLE {
    if let Some(h) = free.pop() {
        return h;
    }
    // SAFETY: a CPU-only view heap description with no other preconditions.
    let heap: ID3D12DescriptorHeap = unsafe {
        device.CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
            Type: ty,
            NumDescriptors: RTV_BLOCK,
            ..Default::default()
        })
    }
    .expect("failed to create a Direct3D 12 view heap");
    // SAFETY: `heap` is live.
    let start = unsafe { heap.GetCPUDescriptorHandleForHeapStart() };
    free.extend((0..RTV_BLOCK).rev().map(|i| D3D12_CPU_DESCRIPTOR_HANDLE {
        ptr: start.ptr + i as usize * increment as usize,
    }));
    heaps.push(heap);
    free.pop().expect("a fresh view heap has free handles")
}

fn create_gpu_heap(device: &ID3D12Device, ty: D3D12_DESCRIPTOR_HEAP_TYPE, count: u32) -> GpuHeap {
    // SAFETY: a shader-visible heap description within the type's limits.
    unsafe {
        let heap: ID3D12DescriptorHeap = device
            .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                Type: ty,
                NumDescriptors: count,
                Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                NodeMask: 0,
            })
            .expect("failed to create a Direct3D 12 descriptor heap");
        GpuHeap {
            cpu: heap.GetCPUDescriptorHandleForHeapStart(),
            gpu: heap.GetGPUDescriptorHandleForHeapStart(),
            increment: device.GetDescriptorHandleIncrementSize(ty),
            heap,
        }
    }
}

fn create_frame_slot(device: &ID3D12Device) -> FrameSlot {
    // SAFETY: plain object creation on a live device; each list is closed at
    // once so `ensure_recording` can reset it like any submitted list.
    unsafe {
        let upload_alloc: ID3D12CommandAllocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .expect("failed to create a Direct3D 12 command allocator");
        let draw_alloc: ID3D12CommandAllocator = device
            .CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)
            .expect("failed to create a Direct3D 12 command allocator");
        let upload: ID3D12GraphicsCommandList = device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &upload_alloc, None)
            .expect("failed to create a Direct3D 12 command list");
        let draw: ID3D12GraphicsCommandList = device
            .CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &draw_alloc, None)
            .expect("failed to create a Direct3D 12 command list");
        upload.Close().expect("close a fresh command list");
        draw.Close().expect("close a fresh command list");
        let lists = [
            Some(upload.cast::<ID3D12CommandList>().expect("command list")),
            Some(draw.cast::<ID3D12CommandList>().expect("command list")),
        ];
        FrameSlot {
            upload_alloc,
            draw_alloc,
            upload,
            draw,
            lists,
            fence_value: 0,
            epoch: Epoch::START,
            staging: Staging::default(),
            clocking: false,
            timed: None,
        }
    }
}

/// A blob's bytes, borrowed for the blob's lifetime.
fn blob_bytes(blob: &ID3DBlob) -> &[u8] {
    // SAFETY: a blob's buffer pointer is valid for its reported size for the
    // blob's lifetime.
    unsafe {
        core::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize())
    }
}

fn bytecode(blob: &ID3DBlob) -> D3D12_SHADER_BYTECODE {
    // SAFETY: reading a live blob's pointer and size has no preconditions.
    unsafe {
        D3D12_SHADER_BYTECODE {
            pShaderBytecode: blob.GetBufferPointer(),
            BytecodeLength: blob.GetBufferSize(),
        }
    }
}

fn vertex_view(buffer: &D3D12Buffer, offset: usize, stride: u32) -> D3D12_VERTEX_BUFFER_VIEW {
    D3D12_VERTEX_BUFFER_VIEW {
        BufferLocation: buffer.gpu_va + offset as u64,
        SizeInBytes: (buffer.len - offset) as u32,
        StrideInBytes: stride,
    }
}

/// A whole-resource state transition.
/// The root signature of a kernel over [`DISPATCH_BUFFERS`] buffers: slot
/// `k` the root unordered-access view `u{k}` where `writes` has bit `k`,
/// else the root shader-resource view `t{k}`.
fn serialize_compute_root_signature(
    device: &ID3D12Device,
    writes: u8,
) -> Result<ID3D12RootSignature, String> {
    let params: Vec<D3D12_ROOT_PARAMETER> = (0..DISPATCH_BUFFERS as u32)
        .map(|k| D3D12_ROOT_PARAMETER {
            ParameterType: if writes & (1 << k) != 0 {
                D3D12_ROOT_PARAMETER_TYPE_UAV
            } else {
                D3D12_ROOT_PARAMETER_TYPE_SRV
            },
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Descriptor: D3D12_ROOT_DESCRIPTOR {
                    ShaderRegister: k,
                    RegisterSpace: 0,
                },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        })
        .collect();
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        NumStaticSamplers: 0,
        pStaticSamplers: core::ptr::null(),
        Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
    };
    let mut blob: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the description and the parameters it points at are live
    // locals; the serialized blob is read within its own size.
    unsafe {
        if let Err(e) = D3D12SerializeRootSignature(
            &desc,
            D3D_ROOT_SIGNATURE_VERSION_1,
            &mut blob,
            Some(&mut errors),
        ) {
            let log = errors.map(|b| blob_bytes(&b).to_vec()).unwrap_or_default();
            return Err(format!(
                "compute root signature serialization failed: {e}\n{}",
                String::from_utf8_lossy(&log)
            ));
        }
        let blob = blob.ok_or("root signature serialization returned no blob")?;
        device
            .CreateRootSignature(0, blob_bytes(&blob))
            .map_err(|e| e.to_string())
    }
}

/// The command signature of one indexed draw whose arguments a buffer holds.
fn create_draw_indexed_signature(device: &ID3D12Device) -> Option<ID3D12CommandSignature> {
    let argument = D3D12_INDIRECT_ARGUMENT_DESC {
        Type: D3D12_INDIRECT_ARGUMENT_TYPE_DRAW_INDEXED,
        ..Default::default()
    };
    let desc = D3D12_COMMAND_SIGNATURE_DESC {
        ByteStride: Geometry::INDIRECT_ARGS as u32,
        NumArgumentDescs: 1,
        pArgumentDescs: &argument,
        NodeMask: 0,
    };
    let mut signature: Option<ID3D12CommandSignature> = None;
    // SAFETY: the description borrows a local for the call; a signature of
    // draw arguments alone takes no root signature.
    unsafe {
        device
            .CreateCommandSignature(&desc, None, &mut signature)
            .ok()?;
    }
    signature
}

/// A barrier between two unordered-access writes of `resource`.
fn uav_barrier(resource: &ID3D12Resource) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            UAV: ManuallyDrop::new(D3D12_RESOURCE_UAV_BARRIER {
                // SAFETY: a borrowed copy of the resource pointer that the
                // barrier never releases; the resource outlives the recording.
                pResource: unsafe { core::mem::transmute_copy(resource) },
            }),
        },
    }
}

fn transition(
    resource: &ID3D12Resource,
    before: D3D12_RESOURCE_STATES,
    after: D3D12_RESOURCE_STATES,
) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed copy of the resource pointer that the
                // barrier never releases; the resource outlives the recording.
                pResource: unsafe { core::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

fn subresource_location(resource: &ID3D12Resource) -> D3D12_TEXTURE_COPY_LOCATION {
    level_location(resource, 0)
}

/// Mip level `level` of `resource` as a copy's destination.
fn level_location(resource: &ID3D12Resource, level: u32) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed, never-released copy of a live resource pointer.
        pResource: unsafe { core::mem::transmute_copy(resource) },
        Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            SubresourceIndex: level,
        },
    }
}

fn placed_location(
    resource: &ID3D12Resource,
    footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
) -> D3D12_TEXTURE_COPY_LOCATION {
    D3D12_TEXTURE_COPY_LOCATION {
        // SAFETY: a borrowed, never-released copy of a live resource pointer.
        pResource: unsafe { core::mem::transmute_copy(resource) },
        Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
        Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 {
            PlacedFootprint: footprint,
        },
    }
}

fn srv_desc(format: DXGI_FORMAT) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    levels_srv_desc(format, u32::MAX)
}

/// A view of `levels` mip levels from the base; `u32::MAX` for every one.
fn levels_srv_desc(format: DXGI_FORMAT, levels: u32) -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    D3D12_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
        Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 {
            Texture2D: D3D12_TEX2D_SRV {
                MostDetailedMip: 0,
                MipLevels: levels,
                PlaneSlice: 0,
                ResourceMinLODClamp: 0.0,
            },
        },
    }
}

/// The view written for an unbound texture slot: it reads zero.
fn null_srv_desc() -> D3D12_SHADER_RESOURCE_VIEW_DESC {
    levels_srv_desc(DXGI_FORMAT_R8G8B8A8_UNORM, 1)
}

fn sampler_desc(desc: &SamplerDesc) -> D3D12_SAMPLER_DESC {
    let address = match desc.address {
        AddressMode::ClampToEdge => D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressMode::Repeat => D3D12_TEXTURE_ADDRESS_MODE_WRAP,
        AddressMode::Mirror => D3D12_TEXTURE_ADDRESS_MODE_MIRROR,
    };
    D3D12_SAMPLER_DESC {
        Filter: match desc.filter {
            FilterMode::Nearest => D3D12_FILTER_MIN_MAG_MIP_POINT,
            FilterMode::Linear => D3D12_FILTER_MIN_MAG_LINEAR_MIP_POINT,
            FilterMode::MipmapLinear => D3D12_FILTER_MIN_MAG_MIP_LINEAR,
        },
        AddressU: address,
        AddressV: address,
        AddressW: address,
        MipLODBias: 0.0,
        MaxAnisotropy: 1,
        ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
        BorderColor: [0.0; 4],
        MinLOD: 0.0,
        // Only trilinear filtering reads past the base level.
        MaxLOD: match desc.filter {
            FilterMode::MipmapLinear => D3D12_FLOAT32_MAX,
            FilterMode::Nearest | FilterMode::Linear => 0.0,
        },
    }
}

/// Map a Viso [`TextureFormat`] to its DXGI format.
fn comparison(f: CompareFunction) -> D3D12_COMPARISON_FUNC {
    match f {
        CompareFunction::Always => D3D12_COMPARISON_FUNC_ALWAYS,
        CompareFunction::Less => D3D12_COMPARISON_FUNC_LESS,
        CompareFunction::LessEqual => D3D12_COMPARISON_FUNC_LESS_EQUAL,
        CompareFunction::Greater => D3D12_COMPARISON_FUNC_GREATER,
        CompareFunction::GreaterEqual => D3D12_COMPARISON_FUNC_GREATER_EQUAL,
    }
}

fn dxgi_format(format: TextureFormat) -> DXGI_FORMAT {
    match format {
        TextureFormat::Bgra8Unorm => DXGI_FORMAT_B8G8R8A8_UNORM,
        // Premultiplication is a content convention, not a storage property, so
        // a data plane and a color plane of the same width share one format.
        TextureFormat::Rgba8Unorm | TextureFormat::Rgba8Data => DXGI_FORMAT_R8G8B8A8_UNORM,
        TextureFormat::R8Unorm => DXGI_FORMAT_R8_UNORM,
        // DXGI names packed formats from the low bits up: red sits high, as
        // Viso stores it.
        TextureFormat::Rgb565Unorm => DXGI_FORMAT_B5G6R5_UNORM,
        TextureFormat::Rgba16Float => DXGI_FORMAT_R16G16B16A16_FLOAT,
        TextureFormat::Rgba32Float => DXGI_FORMAT_R32G32B32A32_FLOAT,
        // As a color texture; a depth render target is `D32_FLOAT`.
        TextureFormat::Depth32Float => DXGI_FORMAT_R32_FLOAT,
        TextureFormat::Bc1RgbaUnorm => DXGI_FORMAT_BC1_UNORM,
        TextureFormat::Bc3RgbaUnorm => DXGI_FORMAT_BC3_UNORM,
        TextureFormat::Bc4RUnorm => DXGI_FORMAT_BC4_UNORM,
        TextureFormat::Bc5RgUnorm => DXGI_FORMAT_BC5_UNORM,
        TextureFormat::Bc7RgbaUnorm => DXGI_FORMAT_BC7_UNORM,
        TextureFormat::Bgra8UnormSrgb => DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
        TextureFormat::Rgba8UnormSrgb => DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
        TextureFormat::Bc1RgbaUnormSrgb => DXGI_FORMAT_BC1_UNORM_SRGB,
        TextureFormat::Bc3RgbaUnormSrgb => DXGI_FORMAT_BC3_UNORM_SRGB,
        TextureFormat::Bc7RgbaUnormSrgb => DXGI_FORMAT_BC7_UNORM_SRGB,
        // DXGI's 4:4:4:4 and 5:5:5:1 put alpha high and red in the middle,
        // and it has no ETC2 or ASTC: `Caps::sampled` leaves them out, so an
        // image in one is decoded before it is uploaded.
        unsampled @ (TextureFormat::Rgba4444Unorm
        | TextureFormat::Rgba5551Unorm
        | TextureFormat::Etc2Rgb8Unorm
        | TextureFormat::Etc2Rgb8A1Unorm
        | TextureFormat::Etc2Rgba8Unorm
        | TextureFormat::Astc4x4Unorm
        | TextureFormat::Astc6x6Unorm
        | TextureFormat::Astc8x8Unorm
        | TextureFormat::Etc2Rgb8UnormSrgb
        | TextureFormat::Etc2Rgb8A1UnormSrgb
        | TextureFormat::Etc2Rgba8UnormSrgb
        | TextureFormat::Astc4x4UnormSrgb
        | TextureFormat::Astc6x6UnormSrgb
        | TextureFormat::Astc8x8UnormSrgb) => {
            panic!("Direct3D 12 samples no {unsampled:?} texture (Caps::sampled)")
        }
    }
}

/// The formats beyond the baseline `device` samples with filtering: BC on
/// every feature level 11 device. Not B5G6R5: it has no sRGB variant to
/// decode a sample.
fn sampled_formats(device: &ID3D12Device) -> SampledFormats {
    let samples = |format: DXGI_FORMAT| {
        let mut support = D3D12_FEATURE_DATA_FORMAT_SUPPORT {
            Format: format,
            ..Default::default()
        };
        // SAFETY: `support` is the structure the format-support query fills,
        // passed with its own size.
        let queried = unsafe {
            device.CheckFeatureSupport(
                D3D12_FEATURE_FORMAT_SUPPORT,
                (&mut support as *mut D3D12_FEATURE_DATA_FORMAT_SUPPORT).cast(),
                core::mem::size_of::<D3D12_FEATURE_DATA_FORMAT_SUPPORT>() as u32,
            )
        };
        queried.is_ok()
            && (support.Support1.0 & D3D12_FORMAT_SUPPORT1_SHADER_SAMPLE.0) != 0
            && (support.Support1.0 & D3D12_FORMAT_SUPPORT1_TEXTURE2D.0) != 0
    };
    let mut sampled = SampledFormats::empty();
    if [
        DXGI_FORMAT_BC1_UNORM,
        DXGI_FORMAT_BC3_UNORM,
        DXGI_FORMAT_BC4_UNORM,
        DXGI_FORMAT_BC5_UNORM,
        DXGI_FORMAT_BC7_UNORM,
    ]
    .into_iter()
    .all(samples)
    {
        sampled |= SampledFormats::BC;
    }
    sampled
}

/// Map an attribute format to its DXGI vertex format.
fn attr_format(format: AttrFormat) -> DXGI_FORMAT {
    match format {
        AttrFormat::Float1 => DXGI_FORMAT_R32_FLOAT,
        AttrFormat::Float2 => DXGI_FORMAT_R32G32_FLOAT,
        AttrFormat::Float3 => DXGI_FORMAT_R32G32B32_FLOAT,
        AttrFormat::Float4 => DXGI_FORMAT_R32G32B32A32_FLOAT,
        AttrFormat::Uint1 => DXGI_FORMAT_R32_UINT,
        AttrFormat::Uint2 => DXGI_FORMAT_R32G32_UINT,
        AttrFormat::Uint4 => DXGI_FORMAT_R32G32B32A32_UINT,
    }
}
