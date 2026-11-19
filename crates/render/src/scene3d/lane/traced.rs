//! A slot's traced view on the device: the world uploaded once, two
//! histories of half floats the fills take turns tracing one more path a
//! pixel into from the other, and the latest shown into the slot's picture.

use std::sync::Arc;

use viso_gpu::backend::{
    DepthAttachment, DrawCommand, Geometry, InlineUniforms, RenderPass, RenderTarget,
};
use viso_gpu::scene::{
    FrameUniforms, SceneInstance, SceneProgram, TRACE_HISTORY_SLOT, TRACE_WIDTH, TRACE_WORLD_SLOT,
    TraceUniforms,
};
use viso_gpu::{
    BindGroupDesc, BindGroupId, Binding, BlendMode, BufferDesc, BufferId, BufferUsage,
    BuiltinShader, CompareFunction, CullMode, DepthState, GpuBackend, LoadOp, PipelineDesc,
    PipelineId, TextureDesc, TextureFormat, TextureId,
};
use viso_shader::scene_program_code;

use super::super::probes::ProbeLight;
use super::super::trace::{Trace, TracedView, TracedWorld, trace_uniforms};
use super::super::{Camera, fit_view};
use super::{
    COLOR_FORMAT, HDR_FORMAT, SceneLane, SceneStats, Shared, Slot, Targets, scene_pipeline,
};

/// What a slot's traced view holds on the device.
#[derive(Debug)]
pub(super) struct TracedSlot {
    world: Arc<TracedWorld>,
    texture: TextureId,
    history: [TextureId; 2],
    size: [u32; 2],
    /// The traced view's block, the frame's, and the one instance the
    /// screen programs draw.
    block: BufferId,
    frame: BufferId,
    instance: BufferId,
    /// Each history's group: what traces from it and shows it.
    groups: [BindGroupId; 2],
    /// The history holding the mean, and how many paths a pixel it holds
    /// of what.
    latest: usize,
    samples: u32,
    key: Option<(Camera, ProbeLight, Trace, [u32; 2])>,
    /// The histories hold nothing yet: the next render clears them.
    fresh: bool,
    /// The latest fill traced a path a pixel, and showed: the slot's render
    /// is its.
    traced: bool,
    pub(super) on: bool,
}

impl TracedSlot {
    fn release<B: GpuBackend>(self, backend: &mut B) {
        for g in self.groups {
            backend.destroy_bind_group(g);
        }
        for t in self.history.into_iter().chain([self.texture]) {
            backend.destroy_texture(t);
        }
        for b in [self.block, self.frame, self.instance] {
            backend.destroy_buffer(b);
        }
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

/// The traced view's pipelines: one more path into a history, and a
/// history shown.
fn pipeline<B: GpuBackend>(backend: &mut B, program: SceneProgram) -> PipelineId {
    let (label, format) = match program {
        SceneProgram::Trace => ("scene-trace", HDR_FORMAT),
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
    /// it sees changed, and writes the next path's block.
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
            ]);
        }
        let used = slot.used;
        if slot
            .traced
            .as_ref()
            .is_some_and(|t| !Arc::ptr_eq(&t.world, &view.world) || t.size != size)
        {
            release(backend, slot);
        }
        let t = match slot.traced.take() {
            Some(t) => t,
            None => {
                self.stats.allocations += 1;
                made(backend, &view.world, size, &shared)
            }
        };
        let t = slot.traced.insert(t);
        let env = self.environment(&slot.frame);
        let light = ProbeLight::of(&slot.frame.lighting, &env);
        let camera = slot.frame.camera;
        let key = (camera, light, view.trace, used);
        if t.key != Some(key) {
            t.key = Some(key);
            t.samples = 0;
        }
        let aspect = used[0] as f32 / used[1] as f32;
        let fitted = fit_view(&camera.view_proj(aspect), used, size);
        let mut frame = slot.frame.uniforms(&fitted, env.harmonics());
        frame.ambient[3] = 0.0;
        backend.write_buffer(t.frame, 0, FrameUniforms::as_bytes(&[frame]));
        t.traced = t.samples < view.samples;
        if t.traced {
            let block = trace_uniforms(
                &view.world,
                &light,
                &view.trace,
                &fitted.invert(),
                camera.eye.to_array(),
                size,
                t.samples,
            );
            backend.write_buffer(t.block, 0, TraceUniforms::as_bytes(&[block]));
            t.samples += 1;
            self.stats.traced += 1;
        }
        t.on = true;
        // More paths to trace: the next placing fills again.
        slot.waiting = t.samples < view.samples;
        slot.clear = slot.frame.clear_color();
    }

    /// The passes of slot `slot`'s traced view: one more path a pixel into
    /// the history the fill names, then the mean shown into `into` or the
    /// slot's picture.
    pub(super) fn encode_traced(
        stats: &mut SceneStats,
        (shared, pipelines): (Option<Shared>, Option<[PipelineId; 2]>),
        slot: &mut Slot,
        targets: Targets,
        into: Option<RenderTarget>,
        commands: &mut Vec<DrawCommand>,
        passes: &mut Vec<RenderPass>,
    ) {
        let (Some(shared), Some([trace, show])) = (shared, pipelines) else {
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
        let draw = |commands: &mut Vec<DrawCommand>,
                    passes: &mut Vec<RenderPass>,
                    target: RenderTarget,
                    clear: [f32; 4],
                    pipeline: PipelineId,
                    group: BindGroupId| {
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
                pipeline,
                bind_group: Some(group),
                geometry,
                instance_buffer: t.instance,
                instance_offset: 0,
                uniforms: InlineUniforms::EMPTY,
                scissor: Some((0, 0, used[0], used[1])),
            });
        };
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
        if t.traced {
            let from = t.latest;
            draw(
                commands,
                passes,
                RenderTarget::Texture(t.history[1 - from]),
                [0.0; 4],
                trace,
                t.groups[from],
            );
            t.latest = 1 - from;
            t.traced = false;
            stats.passes += 1;
            stats.draws += 1;
        }
        draw(
            commands,
            passes,
            into.unwrap_or(RenderTarget::Texture(targets.color)),
            slot.clear,
            show,
            t.groups[t.latest],
        );
        stats.passes += 1;
        stats.draws += 1;
    }
}

/// A traced view's state for `world` over a target `size` texels large,
/// the world uploaded.
fn made<B: GpuBackend>(
    backend: &mut B,
    world: &Arc<TracedWorld>,
    size: [u32; 2],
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
    let history = [0, 1].map(|_| {
        backend.create_texture(&TextureDesc {
            width: size[0],
            height: size[1],
            format: HDR_FORMAT,
            render_target: true,
            label: "scene-traced",
        })
    });
    let buffer = |backend: &mut B, size, usage, label| {
        backend.create_buffer(&BufferDesc { size, usage, label })
    };
    let uniform = BufferUsage::UNIFORM | BufferUsage::CPU_WRITE;
    let block = buffer(backend, TraceUniforms::SIZE, uniform, "scene-trace");
    let frame = buffer(backend, FrameUniforms::SIZE, uniform, "scene-trace-frame");
    let instance = buffer(
        backend,
        SceneInstance::SIZE,
        BufferUsage::VERTEX | BufferUsage::CPU_WRITE,
        "scene-trace-instance",
    );
    backend.write_buffer(instance, 0, &[0u8; SceneInstance::SIZE]);
    let groups = [0, 1].map(|k| {
        let mut bindings = vec![
            Binding::Uniform(frame),
            Binding::Uniform(block),
            Binding::Uniform(shared.spare),
        ];
        bindings.extend((0..viso_gpu::scene::TEXTURE_SLOTS).map(|s| {
            Binding::Texture(match s {
                TRACE_HISTORY_SLOT => history[k],
                TRACE_WORLD_SLOT => texture,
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
    });
    TracedSlot {
        world: Arc::clone(world),
        texture,
        history,
        size,
        block,
        frame,
        instance,
        groups,
        latest: 0,
        samples: 0,
        key: None,
        fresh: true,
        traced: false,
        on: false,
    }
}
