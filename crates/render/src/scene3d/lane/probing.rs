//! Irradiance probes traced on the device: each batch a frame's grid
//! hands it traced ray by ray, gathered into the probes' states (two,
//! back and forth) and packed into the probes' own light map rows (the
//! next batch's bounce), ahead of every scene's passes; then copied, as
//! packed, into each view's light map that holds an older grid of them.
//! What a set of probes takes stays while they live.

use std::sync::{Arc, Weak};

use viso_gpu::backend::{
    DepthAttachment, DrawCommand, Geometry, InlineUniforms, RenderPass, RenderTarget,
};
use viso_gpu::scene::{
    FrameUniforms, LIGHT_MAP_HEIGHT, LIGHT_MAP_PROBE_ROW, LIGHT_MAP_WIDTH, MAX_PROBES,
    PROBE_INFO_ROWS, PROBE_INFO_SLOT, PROBE_LIST_SLOT, PROBE_MAX_BATCH, PROBE_RAYS_SLOT,
    PROBE_READ_SLOT, PROBE_STATE_ROWS, SceneInstance, SceneProgram, TEXTURE_SLOTS,
    TRACE_WORLD_SLOT, TraceUniforms,
};
use viso_gpu::{
    BindGroupDesc, BindGroupId, Binding, BlendMode, BufferDesc, BufferId, BufferUsage,
    BuiltinShader, CompareFunction, CullMode, DepthState, GpuBackend, LoadOp, PipelineDesc,
    PipelineId, TextureDesc, TextureFormat, TextureId,
};
use viso_shader::scene_program_code;

use super::super::probes::{DeviceProbes, ProbeStep};
use super::{INSTANCE_RING, SceneLane, Shared, scene_pipeline};

/// The most batches one fill traces; the rest wait for the next.
const STEPS: usize = 4;

/// The rows of probe texels in a light map.
const PROBE_ROWS: u32 = MAX_PROBES as u32 / LIGHT_MAP_WIDTH;

/// One set of probes' device side.
#[derive(Debug)]
pub(super) struct DeviceProbeState {
    owner: Weak<()>,
    id: u64,
    /// The last step traced.
    applied: u64,
    /// The states, and which holds the latest.
    states: [TextureId; 2],
    at: usize,
    /// The packed probe texels, at the light map's rows.
    packed: TextureId,
    lists: [TextureId; STEPS],
    infos: [TextureId; STEPS],
    /// The rays of a batch, its depth, and the rays a probe it is wide.
    rays: Option<(TextureId, TextureId, u32)>,
    state_depth: TextureId,
    map_depth: TextureId,
    frame: BufferId,
    instance: BufferId,
    /// The pack's block, and each fill's trace and gather blocks.
    pack_block: BufferId,
    blocks: Vec<[BufferId; 2]>,
    /// The groups: a pack's by the state it reads; a trace's and a
    /// gather's by block (and the state it reads), made for `bound`.
    pack_groups: [Option<BindGroupId>; 2],
    trace_groups: Vec<Option<BindGroupId>>,
    gather_groups: Vec<[Option<BindGroupId>; 2]>,
    bound: Option<(TextureId, TextureId)>,
    /// This fill's passes: each step's (its blocks' place, its rows and
    /// which state it gathers into); the light maps packed.
    queued: Vec<(usize, u32, usize)>,
    packs: Vec<TextureId>,
    /// The fill that last queued.
    filled: u64,
}

/// The probes' pipelines: trace, gather, pack.
pub(super) type ProbePipelines = [PipelineId; 3];

fn pipeline<B: GpuBackend>(backend: &mut B, program: SceneProgram) -> PipelineId {
    scene_pipeline(
        backend,
        &PipelineDesc {
            label: "scene-probes",
            builtin: BuiltinShader::Scene,
            variant: program as u32,
            code: scene_program_code(program, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: TextureFormat::Rgba32Float,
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

fn texture<B: GpuBackend>(
    backend: &mut B,
    w: u32,
    h: u32,
    format: TextureFormat,
    render_target: bool,
) -> TextureId {
    backend.create_texture(&TextureDesc {
        width: w,
        height: h,
        format,
        render_target,
        label: "scene-probes",
    })
}

fn floats(texels: &[[f32; 4]]) -> Vec<u8> {
    texels
        .iter()
        .flatten()
        .flat_map(|v| v.to_le_bytes())
        .collect()
}

fn block<B: GpuBackend>(backend: &mut B) -> BufferId {
    backend.create_buffer(&BufferDesc {
        size: TraceUniforms::SIZE,
        usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
        label: "scene-probes",
    })
}

impl DeviceProbeState {
    fn new<B: GpuBackend>(backend: &mut B, d: &DeviceProbes) -> DeviceProbeState {
        let rt = |backend: &mut B, h| {
            texture(
                backend,
                LIGHT_MAP_WIDTH,
                h,
                TextureFormat::Rgba32Float,
                true,
            )
        };
        let states = [rt(backend, PROBE_STATE_ROWS), rt(backend, PROBE_STATE_ROWS)];
        let packed = rt(backend, LIGHT_MAP_HEIGHT);
        let lists = core::array::from_fn(|_| {
            texture(
                backend,
                2,
                PROBE_MAX_BATCH,
                TextureFormat::Rgba32Float,
                false,
            )
        });
        let infos = core::array::from_fn(|_| {
            texture(
                backend,
                LIGHT_MAP_WIDTH,
                PROBE_INFO_ROWS,
                TextureFormat::Rgba32Float,
                false,
            )
        });
        let depth = |backend: &mut B, h| {
            texture(
                backend,
                LIGHT_MAP_WIDTH,
                h,
                TextureFormat::Depth32Float,
                true,
            )
        };
        let state_depth = depth(backend, PROBE_STATE_ROWS);
        let map_depth = depth(backend, LIGHT_MAP_HEIGHT);
        let frame = backend.create_buffer(&BufferDesc {
            size: FrameUniforms::SIZE,
            usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
            label: "scene-probes",
        });
        backend.write_buffer(
            frame,
            0,
            FrameUniforms::as_bytes(&[FrameUniforms::default()]),
        );
        let instance = backend.create_buffer(&BufferDesc {
            size: SceneInstance::SIZE,
            usage: BufferUsage::VERTEX | BufferUsage::CPU_WRITE,
            label: "scene-probes",
        });
        backend.write_buffer(instance, 0, &[0u8; SceneInstance::SIZE]);
        let pack_block = block(backend);
        let pack = TraceUniforms {
            view: [LIGHT_MAP_WIDTH as f32, LIGHT_MAP_HEIGHT as f32, 0.0, 0.0],
            ..TraceUniforms::default()
        };
        backend.write_buffer(pack_block, 0, TraceUniforms::as_bytes(&[pack]));
        let blocks = (0..INSTANCE_RING * STEPS)
            .map(|_| [block(backend), block(backend)])
            .collect();
        DeviceProbeState {
            owner: d.owner.clone(),
            id: d.id,
            applied: 0,
            states,
            at: 0,
            packed,
            lists,
            infos,
            rays: None,
            state_depth,
            map_depth,
            frame,
            instance,
            pack_block,
            blocks,
            pack_groups: [None; 2],
            trace_groups: vec![None; INSTANCE_RING * STEPS],
            gather_groups: vec![[None; 2]; INSTANCE_RING * STEPS],
            bound: None,
            queued: Vec::new(),
            packs: Vec::new(),
            filled: 0,
        }
    }

    /// A group of `block` with `textures` at their slots, white elsewhere.
    fn group<B: GpuBackend>(
        &self,
        backend: &mut B,
        shared: &Shared,
        block: BufferId,
        textures: &[(usize, TextureId)],
    ) -> BindGroupId {
        let mut bindings = vec![
            Binding::Uniform(self.frame),
            Binding::Uniform(block),
            Binding::Uniform(shared.spare),
        ];
        bindings.extend((0..TEXTURE_SLOTS).map(|s| {
            Binding::Texture(
                textures
                    .iter()
                    .find(|(at, _)| *at == s)
                    .map_or(shared.white, |&(_, t)| t),
            )
        }));
        bindings.extend([
            Binding::Sampler(shared.linear),
            Binding::Sampler(shared.linear),
            Binding::Sampler(shared.point),
        ]);
        backend.create_bind_group(&BindGroupDesc {
            label: "scene-probes",
            bindings,
        })
    }

    /// Lets go of the groups made for a world or rays now gone.
    fn unbind<B: GpuBackend>(&mut self, backend: &mut B) {
        for g in self
            .trace_groups
            .iter_mut()
            .chain(self.gather_groups.iter_mut().flatten())
        {
            if let Some(g) = g.take() {
                backend.destroy_bind_group(g);
            }
        }
        self.bound = None;
    }

    fn release<B: GpuBackend>(mut self, backend: &mut B) {
        self.unbind(backend);
        for g in self.pack_groups.into_iter().flatten() {
            backend.destroy_bind_group(g);
        }
        let rays = self.rays.map(|(t, d, _)| [t, d]).into_iter().flatten();
        for t in self
            .states
            .into_iter()
            .chain([self.packed, self.state_depth, self.map_depth])
            .chain(self.lists)
            .chain(self.infos)
            .chain(rays)
        {
            backend.destroy_texture(t);
        }
        for b in
            self.blocks
                .into_iter()
                .flatten()
                .chain([self.frame, self.instance, self.pack_block])
        {
            backend.destroy_buffer(b);
        }
    }
}

impl SceneLane {
    /// The probes of `device` brought up to date this fill on the device, at
    /// most [`STEPS`] batches, and packed into `map`; whether `map` now
    /// holds all its steps have traced. Where the device cannot trace
    /// them, `map`'s probe rows hold none.
    pub(super) fn probes_on_device<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        device: &DeviceProbes,
        map: TextureId,
    ) -> bool {
        let caps = backend.caps();
        let fits = caps.renders_half_float
            && caps.max_texture_size >= PROBE_MAX_BATCH
            && device.steps.iter().all(|s| {
                s.world
                    .as_ref()
                    .is_none_or(|w| w.rows <= caps.max_texture_size)
            });
        if !fits {
            let none: Vec<[f32; 4]> =
                vec![[-1.0, 0.0, 0.0, 0.0]; (PROBE_ROWS * LIGHT_MAP_WIDTH) as usize];
            backend.write_texture(
                map,
                0,
                LIGHT_MAP_PROBE_ROW,
                LIGHT_MAP_WIDTH,
                PROBE_ROWS,
                &floats(&none),
            );
            return true;
        }
        let shared = self.shared(backend);
        if self.probe_pipelines.is_none() {
            self.probe_pipelines = Some([
                pipeline(backend, SceneProgram::ProbeTrace),
                pipeline(backend, SceneProgram::ProbeGather),
                pipeline(backend, SceneProgram::ProbePack),
            ]);
        }
        let k = match self.device_probes.iter().position(|s| s.id == device.id) {
            Some(k) => k,
            None => {
                let state = DeviceProbeState::new(backend, device);
                self.device_probes.push(state);
                self.device_probes.len() - 1
            }
        };
        let fill = self.fills;
        if self.device_probes[k].filled != fill {
            self.device_probes[k].filled = fill;
            let pending: Vec<Arc<ProbeStep>> = device
                .steps
                .iter()
                .filter(|s| s.serial > self.device_probes[k].applied)
                .take(STEPS)
                .cloned()
                .collect();
            for (n, step) in pending.iter().enumerate() {
                self.queue_step(backend, &shared, k, n, step);
            }
        }
        let state = &mut self.device_probes[k];
        if state.applied == 0 {
            return false;
        }
        if state.pack_groups[state.at].is_none() {
            let g = state.group(
                backend,
                &shared,
                state.pack_block,
                &[(PROBE_READ_SLOT, state.states[state.at])],
            );
            state.pack_groups[state.at] = Some(g);
        }
        state.packs.push(map);
        device
            .steps
            .last()
            .is_none_or(|s| s.serial <= state.applied)
    }

    /// Step `step` of the probes at `k` written for this fill as its `n`th.
    fn queue_step<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        shared: &Shared,
        k: usize,
        n: usize,
        step: &ProbeStep,
    ) {
        let world = step.world.as_ref().map(|w| self.bake_world(backend, w));
        let rows = step.rows();
        let rays = step.block.eye[0] as u32;
        let state = &mut self.device_probes[k];
        // The rays' target, as wide as the batch's rays.
        if rows > 0 && state.rays.is_none_or(|(_, _, w)| w != rays) {
            if let Some((t, d, _)) = state.rays.take() {
                backend.destroy_texture(t);
                backend.destroy_texture(d);
            }
            state.unbind(backend);
            state.rays = Some((
                texture(
                    backend,
                    rays,
                    PROBE_MAX_BATCH,
                    TextureFormat::Rgba32Float,
                    true,
                ),
                texture(
                    backend,
                    rays,
                    PROBE_MAX_BATCH,
                    TextureFormat::Depth32Float,
                    true,
                ),
                rays,
            ));
        }
        let rays_tex = state.rays.map_or(shared.white, |(t, _, _)| t);
        let world_tex = world.unwrap_or(shared.white);
        if rows > 0 && state.bound != Some((world_tex, rays_tex)) {
            state.unbind(backend);
            state.bound = Some((world_tex, rays_tex));
        }
        let place = (self.fills as usize % INSTANCE_RING) * STEPS + n;
        let [trace_block, gather_block] = state.blocks[place];
        backend.write_buffer(
            trace_block,
            0,
            TraceUniforms::as_bytes(&[TraceUniforms {
                view: [rays as f32, PROBE_MAX_BATCH as f32, 0.0, 0.0],
                ..step.block
            }]),
        );
        backend.write_buffer(
            gather_block,
            0,
            TraceUniforms::as_bytes(&[TraceUniforms {
                view: [LIGHT_MAP_WIDTH as f32, PROBE_STATE_ROWS as f32, 0.0, 0.0],
                ..step.block
            }]),
        );
        if rows > 0 {
            backend.write_texture(state.lists[n], 0, 0, 2, rows, &floats(&step.list));
        }
        backend.write_texture(
            state.infos[n],
            0,
            0,
            LIGHT_MAP_WIDTH,
            PROBE_INFO_ROWS,
            &floats(&step.info),
        );
        let from = state.at;
        if rows > 0 && state.trace_groups[place].is_none() {
            let g = state.group(
                backend,
                shared,
                trace_block,
                &[
                    (PROBE_LIST_SLOT, state.lists[n]),
                    (PROBE_READ_SLOT, state.packed),
                    (TRACE_WORLD_SLOT, world_tex),
                ],
            );
            state.trace_groups[place] = Some(g);
        }
        if state.gather_groups[place][from].is_none() {
            let g = state.group(
                backend,
                shared,
                gather_block,
                &[
                    (PROBE_LIST_SLOT, state.lists[n]),
                    (PROBE_RAYS_SLOT, rays_tex),
                    (PROBE_INFO_SLOT, state.infos[n]),
                    (PROBE_READ_SLOT, state.states[from]),
                ],
            );
            state.gather_groups[place][from] = Some(g);
        }
        let into = 1 - from;
        if state.pack_groups[into].is_none() {
            let g = state.group(
                backend,
                shared,
                state.pack_block,
                &[(PROBE_READ_SLOT, state.states[into])],
            );
            state.pack_groups[into] = Some(g);
        }
        state.queued.push((place, rows, into));
        state.at = into;
        state.applied = step.serial;
    }

    /// Lets go of the probes no longer alive.
    pub(super) fn retire_probes<B: GpuBackend>(&mut self, backend: &mut B) {
        let mut k = 0;
        while k < self.device_probes.len() {
            if self.device_probes[k].owner.strong_count() == 0
                && self.fills > self.device_probes[k].filled + INSTANCE_RING as u64
            {
                self.device_probes.swap_remove(k).release(backend);
            } else {
                k += 1;
            }
        }
    }

    /// Each set of probes' batches queued this fill, then the light maps
    /// packed from them.
    pub(super) fn encode_probes(
        &mut self,
        commands: &mut Vec<DrawCommand>,
        passes: &mut Vec<RenderPass>,
    ) {
        let (Some(shared), Some(pipelines)) = (self.shared, self.probe_pipelines) else {
            return;
        };
        let screen = &shared.screen;
        let geometry = Geometry::InstancedMesh {
            vertex_buffer: screen.vertices,
            index_buffer: screen.indices,
            index_format: screen.format,
            index_offset: 0,
            index_count: screen.count,
            count: 1,
        };
        for state in &mut self.device_probes {
            let mut pass = |into: TextureId,
                            depth: TextureId,
                            load: LoadOp,
                            pipeline: PipelineId,
                            group: Option<BindGroupId>,
                            scissor: (u32, u32, u32, u32)| {
                passes.push(RenderPass {
                    target: RenderTarget::Texture(into),
                    load,
                    depth: Some(DepthAttachment {
                        texture: depth,
                        clear: 0.0,
                    }),
                    first_command: commands.len() as u32,
                    command_count: 1,
                });
                commands.push(DrawCommand {
                    pipeline,
                    bind_group: group,
                    geometry,
                    instance_buffer: state.instance,
                    instance_offset: 0,
                    uniforms: InlineUniforms::EMPTY,
                    scissor: Some(scissor),
                });
                self.stats.passes += 1;
                self.stats.draws += 1;
            };
            let probe_rows = (0, LIGHT_MAP_PROBE_ROW, LIGHT_MAP_WIDTH, PROBE_ROWS);
            let mut packed_by = None;
            for &(place, rows, into) in &state.queued {
                if let Some((rays, depth, w)) = state.rays.filter(|_| rows > 0) {
                    pass(
                        rays,
                        depth,
                        LoadOp::Clear([0.0; 4]),
                        pipelines[0],
                        state.trace_groups[place],
                        (0, 0, w, rows),
                    );
                }
                pass(
                    state.states[into],
                    state.state_depth,
                    LoadOp::Clear([0.0; 4]),
                    pipelines[1],
                    state.gather_groups[place][1 - into],
                    (0, 0, LIGHT_MAP_WIDTH, PROBE_STATE_ROWS),
                );
                pass(
                    state.packed,
                    state.map_depth,
                    LoadOp::Load,
                    pipelines[2],
                    state.pack_groups[into],
                    probe_rows,
                );
                packed_by = Some(into);
            }
            let at = packed_by.unwrap_or(state.at);
            for map in state.packs.drain(..) {
                pass(
                    map,
                    state.map_depth,
                    LoadOp::Load,
                    pipelines[2],
                    state.pack_groups[at],
                    probe_rows,
                );
            }
            state.queued.clear();
        }
    }
}
