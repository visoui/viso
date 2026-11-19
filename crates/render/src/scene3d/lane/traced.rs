//! A slot's traced view on the device: the world uploaded once, two
//! histories of half floats the fills take turns tracing one more path a
//! pixel into from the other, the first surfaces drawn once a view, the
//! light filtered over them, and the latest shown into the slot's picture.

use std::sync::Arc;

use viso_gpu::backend::{
    DepthAttachment, DrawCommand, Geometry, InlineUniforms, RenderPass, RenderTarget,
};
use viso_gpu::scene::{
    FrameUniforms, SceneInstance, SceneProgram, TEXTURE_SLOTS, TRACE_ALBEDO_SLOT,
    TRACE_FILTER_SLOT, TRACE_HISTORY_SLOT, TRACE_NORMAL_SLOT, TRACE_WIDTH, TRACE_WORLD_SLOT,
    TraceUniforms,
};
use viso_gpu::{
    BindGroupDesc, BindGroupId, Binding, BlendMode, BufferDesc, BufferId, BufferUsage,
    BuiltinShader, CompareFunction, CullMode, DepthState, GpuBackend, LoadOp, PipelineDesc,
    PipelineId, TextureDesc, TextureFormat, TextureId,
};
use viso_shader::scene_program_code;

use super::super::probes::ProbeLight;
use super::super::trace::{
    Denoise, Trace, TracedView, TracedWorld, filter_uniforms, footprint, trace_uniforms,
};
use super::super::{Camera, fit_view};
use super::{
    COLOR_FORMAT, HDR_FORMAT, SceneLane, SceneStats, Shared, Slot, Targets, scene_pipeline,
};

/// The traced view's pipelines, by program.
const TRACE: usize = 0;
const SHOW: usize = 1;
const GUIDE: usize = 2;
const FILTER: usize = 3;

/// What a traced view's mean is of: the camera, the light, how it traces,
/// the view's size and how it denoises.
type Seen = (Camera, ProbeLight, Trace, [u32; 2], Option<Denoise>);

/// What a slot's traced view holds on the device.
#[derive(Debug)]
pub(super) struct TracedSlot {
    world: Arc<TracedWorld>,
    texture: TextureId,
    history: [TextureId; 2],
    size: [u32; 2],
    /// The first surfaces (albedo and distance, normal) and the light the
    /// filter passes take turns writing; none without denoising.
    guides: Option<[TextureId; 2]>,
    filtered: Option<[TextureId; 2]>,
    /// The traced view's block, the frame's, and the one instance the
    /// screen programs draw.
    block: BufferId,
    frame: BufferId,
    instance: BufferId,
    /// The guide passes' blocks, and each filter pass's.
    guide_blocks: Vec<BufferId>,
    filter_blocks: Vec<BufferId>,
    /// Each history's group: what traces from it and shows it.
    groups: [BindGroupId; 2],
    /// The guide passes' groups, the first filter pass's from each
    /// history, and each later pass's.
    guide_groups: Vec<BindGroupId>,
    start_groups: Vec<BindGroupId>,
    pass_groups: Vec<BindGroupId>,
    /// The wavelet passes its denoising takes.
    passes: u32,
    /// The history holding the mean, and how many paths a pixel it holds
    /// of what.
    latest: usize,
    samples: u32,
    key: Option<Seen>,
    /// The histories hold nothing yet: the next render clears them.
    fresh: bool,
    /// The guides hold the view's first surfaces.
    guided: bool,
    /// The filtered light is of the mean as it is.
    clean: bool,
    /// The latest fill traced a path a pixel: the next render traces it.
    traced: bool,
    pub(super) on: bool,
}

impl TracedSlot {
    fn release<B: GpuBackend>(self, backend: &mut B) {
        let groups = self.groups.into_iter().chain(self.guide_groups);
        for g in groups.chain(self.start_groups).chain(self.pass_groups) {
            backend.destroy_bind_group(g);
        }
        let textures = self.history.into_iter().chain([self.texture]);
        let textures = textures.chain(self.guides.into_iter().flatten());
        for t in textures.chain(self.filtered.into_iter().flatten()) {
            backend.destroy_texture(t);
        }
        let buffers = [self.block, self.frame, self.instance].into_iter();
        for b in buffers.chain(self.guide_blocks).chain(self.filter_blocks) {
            backend.destroy_buffer(b);
        }
    }

    /// The filtered light the last filter pass leaves.
    fn last_filtered(&self) -> Option<TextureId> {
        self.filtered.map(|f| f[self.passes as usize % 2])
    }
}

/// Lets go of what `slot`'s traced view holds on the device.
pub(super) fn release<B: GpuBackend>(backend: &mut B, slot: &mut Slot) {
    if let Some(t) = slot.traced.take() {
        t.release(backend);
    }
}

/// Whether the device can trace `view`: it renders half floats and holds
/// the world's texture.
pub(super) fn can_trace<B: GpuBackend>(backend: &B, view: &TracedView) -> bool {
    let caps = backend.caps();
    caps.renders_half_float && view.world.rows <= caps.max_texture_size
}

/// The traced view's pipeline of `program`: one more path into a history,
/// a guide or a filter pass into half floats, or the mean shown.
fn pipeline<B: GpuBackend>(backend: &mut B, program: SceneProgram) -> PipelineId {
    let (label, format) = match program {
        SceneProgram::Trace => ("scene-trace", HDR_FORMAT),
        SceneProgram::TraceGuide => ("scene-trace-guide", HDR_FORMAT),
        SceneProgram::TraceFilter => ("scene-trace-filter", HDR_FORMAT),
        _ => ("scene-trace-show", COLOR_FORMAT),
    };
    scene_pipeline(
        backend,
        &PipelineDesc {
            label,
            builtin: BuiltinShader::Scene,
            variant: program as u32,
            code: scene_program_code(program, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: format,
            // A scene pass draws with a depth: the target's, neither
            // tested nor written.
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

impl SceneLane {
    /// Fills slot `slot`'s traced view for a target `size` texels large:
    /// uploads its world where it is new, starts its mean over where what
    /// it sees changed, and writes the next path's blocks.
    pub(super) fn fill_traced<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        slot: &mut Slot,
        size: [u32; 2],
    ) {
        let Some(view) = slot.frame.traced.clone() else {
            return;
        };
        let shared = self.shared(backend);
        if self.trace_pipelines.is_none() {
            self.trace_pipelines = Some([
                pipeline(backend, SceneProgram::Trace),
                pipeline(backend, SceneProgram::TraceShow),
                pipeline(backend, SceneProgram::TraceGuide),
                pipeline(backend, SceneProgram::TraceFilter),
            ]);
        }
        let used = slot.used;
        let passes = view.passes();
        if slot.traced.as_ref().is_some_and(|t| {
            !Arc::ptr_eq(&t.world, &view.world) || t.size != size || t.passes != passes
        }) {
            release(backend, slot);
        }
        let t = match slot.traced.take() {
            Some(t) => t,
            None => {
                self.stats.allocations += 1;
                made(backend, &view.world, size, passes, &shared)
            }
        };
        let t = slot.traced.insert(t);
        let env = self.environment(&slot.frame);
        let light = ProbeLight::of(&slot.frame.lighting, &env);
        let camera = slot.frame.camera;
        let key = (camera, light, view.trace, used, view.denoise);
        if t.key != Some(key) {
            t.key = Some(key);
            t.samples = 0;
            t.guided = false;
        }
        let aspect = used[0] as f32 / used[1] as f32;
        let fitted = fit_view(&camera.view_proj(aspect), used, size);
        let mut frame = slot.frame.uniforms(&fitted, env.harmonics());
        frame.ambient[3] = 0.0;
        backend.write_buffer(t.frame, 0, FrameUniforms::as_bytes(&[frame]));
        t.traced = t.samples < view.samples;
        if t.traced {
            let mut block = trace_uniforms(
                &view.world,
                &light,
                &view.trace,
                &fitted.invert(),
                camera.eye.to_array(),
                size,
                t.samples,
            );
            if let Some(d) = view.denoise.filter(|_| passes > 0) {
                for (mode, &b) in t.guide_blocks.iter().enumerate() {
                    let mut g = block;
                    g.spare = [mode as f32, 0.0, 0.0, 0.0];
                    backend.write_buffer(b, 0, TraceUniforms::as_bytes(&[g]));
                }
                let foot = footprint(&camera, used[1]);
                for (k, &b) in t.filter_blocks.iter().enumerate() {
                    let f = filter_uniforms(&block, &d, k as u32, foot);
                    backend.write_buffer(b, 0, TraceUniforms::as_bytes(&[f]));
                }
                block.spare[2] = 1.0;
            }
            backend.write_buffer(t.block, 0, TraceUniforms::as_bytes(&[block]));
            t.samples += 1;
            t.clean = false;
            self.stats.traced += 1;
        }
        t.on = true;
        // More paths to trace: the next placing fills again.
        slot.waiting = t.samples < view.samples;
        slot.clear = slot.frame.clear_color();
    }

    /// The passes of slot `slot`'s traced view: its first surfaces where
    /// the view is new, one more path a pixel into the history the fill
    /// names, the light filtered over the surfaces, then shown into `into`
    /// or the slot's picture.
    pub(super) fn encode_traced(
        stats: &mut SceneStats,
        (shared, pipelines): (Option<Shared>, Option<[PipelineId; 4]>),
        slot: &mut Slot,
        targets: Targets,
        into: Option<RenderTarget>,
        commands: &mut Vec<DrawCommand>,
        passes: &mut Vec<RenderPass>,
    ) {
        let (Some(shared), Some(pipelines)) = (shared, pipelines) else {
            return;
        };
        let Some(t) = slot.traced.as_mut() else {
            return;
        };
        let used = slot.used;
        let screen = &shared.screen;
        let geometry = Geometry::InstancedMesh {
            vertex_buffer: screen.vertices,
            index_buffer: screen.indices,
            index_format: screen.format,
            index_offset: 0,
            index_count: screen.count,
            count: 1,
        };
        // New histories start cleared.
        if t.fresh {
            for h in t.history {
                passes.push(RenderPass {
                    target: RenderTarget::Texture(h),
                    load: LoadOp::Clear([0.0; 4]),
                    depth: None,
                    first_command: commands.len() as u32,
                    command_count: 0,
                });
            }
            t.fresh = false;
        }
        let instance = t.instance;
        let mut draw = |target: RenderTarget, clear: [f32; 4], program: usize, group| {
            passes.push(RenderPass {
                target,
                load: LoadOp::Clear(clear),
                depth: Some(DepthAttachment {
                    texture: targets.depth,
                    clear: 0.0,
                }),
                first_command: commands.len() as u32,
                command_count: 1,
            });
            commands.push(DrawCommand {
                pipeline: pipelines[program],
                bind_group: Some(group),
                geometry,
                instance_buffer: instance,
                instance_offset: 0,
                uniforms: InlineUniforms::EMPTY,
                scissor: Some((0, 0, used[0], used[1])),
            });
            stats.passes += 1;
            stats.draws += 1;
        };
        if let Some(guides) = t.guides.filter(|_| !t.guided) {
            for (k, g) in guides.into_iter().enumerate() {
                draw(RenderTarget::Texture(g), [0.0; 4], GUIDE, t.guide_groups[k]);
            }
            t.guided = true;
            t.clean = false;
        }
        if t.traced {
            let from = t.latest;
            draw(
                RenderTarget::Texture(t.history[1 - from]),
                [0.0; 4],
                TRACE,
                t.groups[from],
            );
            t.latest = 1 - from;
            t.traced = false;
        }
        if let Some(filtered) = t.filtered.filter(|_| !t.clean) {
            draw(
                RenderTarget::Texture(filtered[0]),
                [0.0; 4],
                FILTER,
                t.start_groups[t.latest],
            );
            for (k, &group) in t.pass_groups.iter().enumerate() {
                let into = filtered[(k + 1) % 2];
                draw(RenderTarget::Texture(into), [0.0; 4], FILTER, group);
            }
            t.clean = true;
        }
        draw(
            into.unwrap_or(RenderTarget::Texture(targets.color)),
            slot.clear,
            SHOW,
            t.groups[t.latest],
        );
    }
}

/// A traced view's state for `world` over a target `size` texels large,
/// denoised by `passes` wavelet passes (none: not), the world uploaded.
fn made<B: GpuBackend>(
    backend: &mut B,
    world: &Arc<TracedWorld>,
    size: [u32; 2],
    passes: u32,
    shared: &Shared,
) -> TracedSlot {
    let texture = backend.create_texture(&TextureDesc {
        width: TRACE_WIDTH,
        height: world.rows,
        format: TextureFormat::Rgba32Float,
        render_target: false,
        label: "scene-traced-world",
    });
    let bytes: Vec<u8> = world
        .texels
        .iter()
        .flatten()
        .flat_map(|v| v.to_le_bytes())
        .collect();
    backend.write_texture(texture, 0, 0, TRACE_WIDTH, world.rows, &bytes);
    let target = |backend: &mut B, label| {
        backend.create_texture(&TextureDesc {
            width: size[0],
            height: size[1],
            format: HDR_FORMAT,
            render_target: true,
            label,
        })
    };
    let history = [0, 1].map(|_| target(backend, "scene-traced"));
    let denoised = passes > 0;
    let guides = denoised.then(|| [0, 1].map(|_| target(backend, "scene-traced-guide")));
    let filtered = denoised.then(|| [0, 1].map(|_| target(backend, "scene-traced-filtered")));
    let uniform = BufferUsage::UNIFORM | BufferUsage::CPU_WRITE;
    let block_buffer = |backend: &mut B, label| {
        backend.create_buffer(&BufferDesc {
            size: TraceUniforms::SIZE,
            usage: uniform,
            label,
        })
    };
    let block = block_buffer(backend, "scene-trace");
    let frame = backend.create_buffer(&BufferDesc {
        size: FrameUniforms::SIZE,
        usage: uniform,
        label: "scene-trace-frame",
    });
    let instance = backend.create_buffer(&BufferDesc {
        size: SceneInstance::SIZE,
        usage: BufferUsage::VERTEX | BufferUsage::CPU_WRITE,
        label: "scene-trace-instance",
    });
    backend.write_buffer(instance, 0, &[0u8; SceneInstance::SIZE]);
    let (guide_blocks, filter_blocks) = if denoised {
        (
            (0..2)
                .map(|_| block_buffer(backend, "scene-trace-guide"))
                .collect(),
            (0..=passes)
                .map(|_| block_buffer(backend, "scene-trace-filter"))
                .collect(),
        )
    } else {
        (Vec::new(), Vec::new())
    };
    // A group of `block`, reading `history` and `filter`.
    let group = |backend: &mut B, block, history: TextureId, filter: Option<TextureId>| {
        let mut bindings = vec![
            Binding::Uniform(frame),
            Binding::Uniform(block),
            Binding::Uniform(shared.spare),
        ];
        bindings.extend((0..TEXTURE_SLOTS).map(|s| {
            Binding::Texture(match s {
                TRACE_HISTORY_SLOT => history,
                TRACE_WORLD_SLOT => texture,
                TRACE_ALBEDO_SLOT => guides.map_or(shared.white, |g| g[0]),
                TRACE_NORMAL_SLOT => guides.map_or(shared.white, |g| g[1]),
                TRACE_FILTER_SLOT => filter.unwrap_or(shared.white),
                _ => shared.white,
            })
        }));
        bindings.extend([
            Binding::Sampler(shared.linear),
            Binding::Sampler(shared.linear),
            Binding::Sampler(shared.point),
        ]);
        backend.create_bind_group(&BindGroupDesc {
            label: "scene-trace",
            bindings,
        })
    };
    let last = filtered.map(|f| f[passes as usize % 2]);
    let groups = [0, 1].map(|k| group(backend, block, history[k], last));
    let guide_groups = guide_blocks
        .iter()
        .map(|&b| group(backend, b, shared.white, None))
        .collect();
    let (start_groups, pass_groups) = match filtered {
        Some(f) => (
            history
                .iter()
                .map(|&h| group(backend, filter_blocks[0], h, None))
                .collect(),
            (1..=passes as usize)
                .map(|k| group(backend, filter_blocks[k], history[0], Some(f[(k - 1) % 2])))
                .collect(),
        ),
        None => (Vec::new(), Vec::new()),
    };
    let t = TracedSlot {
        world: Arc::clone(world),
        texture,
        history,
        size,
        guides,
        filtered,
        block,
        frame,
        instance,
        guide_blocks,
        filter_blocks,
        groups,
        guide_groups,
        start_groups,
        pass_groups,
        passes: if denoised { passes } else { 0 },
        latest: 0,
        samples: 0,
        key: None,
        fresh: true,
        guided: false,
        clean: false,
        traced: false,
        on: false,
    };
    debug_assert_eq!(t.last_filtered(), last);
    t
}
