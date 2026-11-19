//! Lightmaps baked on the device: each queued when its group uploads, its
//! points and its world's texture uploaded, then baked and dilated by the
//! next render ahead of every scene's passes, what it took let go of a few
//! fills later. The lightmap itself stays with its group.

use std::sync::Arc;

use viso_gpu::backend::{
    DepthAttachment, DrawCommand, Geometry, InlineUniforms, RenderPass, RenderTarget,
};
use viso_gpu::scene::{
    FrameUniforms, LIGHTMAP_BAKED_SLOT, LIGHTMAP_POINT_SLOTS, LIGHTMAP_RAYS, SceneInstance,
    SceneProgram, TEXTURE_SLOTS, TRACE_WIDTH, TRACE_WORLD_SLOT, TraceUniforms,
};
use viso_gpu::{
    BindGroupDesc, BindGroupId, Binding, BlendMode, BufferDesc, BufferId, BufferUsage,
    BuiltinShader, CompareFunction, CullMode, DepthState, GpuBackend, LoadOp, PipelineDesc,
    PipelineId, TextureDesc, TextureFormat, TextureId,
};
use viso_shader::scene_program_code;

use super::super::TracedWorld;
use super::super::group::DeviceLightmap;
use super::{INSTANCE_RING, SceneLane, SceneStats, Shared, scene_pipeline};

/// The rings of uncovered texels a bake fills.
const RINGS: usize = 4;

/// A world's texture the device bakes against, and the fill that last
/// baked against it.
#[derive(Debug)]
pub(super) struct BakeWorld {
    world: Arc<TracedWorld>,
    texture: TextureId,
    used: u64,
}

/// One lightmap the device bakes: into `target`, through `scratch`.
#[derive(Debug)]
pub(super) struct Bake {
    target: TextureId,
    scratch: TextureId,
    depth: TextureId,
    points: [TextureId; 3],
    size: [u32; 2],
    blocks: [BufferId; 3],
    frame: BufferId,
    instance: BufferId,
    /// The bake's group, then each ring's.
    groups: Vec<BindGroupId>,
    /// The fill whose render baked it.
    baked: Option<u64>,
}

/// The pipeline of a bake's `program`, into bytes.
fn pipeline<B: GpuBackend>(backend: &mut B, program: SceneProgram) -> PipelineId {
    scene_pipeline(
        backend,
        &PipelineDesc {
            label: "scene-lightmap-bake",
            builtin: BuiltinShader::Scene,
            variant: program as u32,
            code: scene_program_code(program, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: TextureFormat::Rgba8Unorm,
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
    /// The lightmap of `device`'s texels, `size` large, on the device: a
    /// texture the next render bakes, or all lit where the device cannot
    /// trace the world.
    pub(super) fn bake_lightmap<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        size: [u32; 2],
        device: &DeviceLightmap,
    ) -> TextureId {
        let [w, h] = size;
        let target_desc = |label| TextureDesc {
            width: w,
            height: h,
            format: TextureFormat::Rgba8Unorm,
            render_target: true,
            label,
        };
        let target = backend.create_texture(&target_desc("scene-lightmap"));
        let caps = backend.caps();
        if device.world.rows > caps.max_texture_size {
            let lit: Vec<u8> = (0..w * h).flat_map(|_| [255, 255, 0, 255]).collect();
            backend.write_texture(target, 0, 0, w, h, &lit);
            return target;
        }
        let shared = self.shared(backend);
        if self.bake_pipelines.is_none() {
            self.bake_pipelines = Some([
                pipeline(backend, SceneProgram::LightmapBake),
                pipeline(backend, SceneProgram::LightmapDilate),
            ]);
        }
        let fill = self.fills;
        let world = match self
            .bake_worlds
            .iter_mut()
            .find(|b| Arc::ptr_eq(&b.world, &device.world))
        {
            Some(b) => {
                b.used = fill;
                b.texture
            }
            None => {
                let rows = device.world.rows;
                let texture = backend.create_texture(&TextureDesc {
                    width: TRACE_WIDTH,
                    height: rows,
                    format: TextureFormat::Rgba32Float,
                    render_target: false,
                    label: "scene-bake-world",
                });
                let bytes: Vec<u8> = device
                    .world
                    .texels
                    .iter()
                    .flatten()
                    .flat_map(|v| v.to_le_bytes())
                    .collect();
                backend.write_texture(texture, 0, 0, TRACE_WIDTH, rows, &bytes);
                self.bake_worlds.push(BakeWorld {
                    world: Arc::clone(&device.world),
                    texture,
                    used: fill,
                });
                texture
            }
        };
        let scratch = backend.create_texture(&target_desc("scene-lightmap-scratch"));
        let depth = backend.create_texture(&TextureDesc {
            format: TextureFormat::Depth32Float,
            ..target_desc("scene-lightmap-depth")
        });
        let points = device.points.each_ref().map(|texels| {
            let t = backend.create_texture(&TextureDesc {
                format: TextureFormat::Rgba16Float,
                render_target: false,
                ..target_desc("scene-lightmap-points")
            });
            let bytes: Vec<u8> = texels
                .iter()
                .flatten()
                .flat_map(|v| v.to_le_bytes())
                .collect();
            backend.write_texture(t, 0, 0, w, h, &bytes);
            t
        });
        // The bake's block, a ring's and the last ring's.
        let world_of = &device.world;
        let base = TraceUniforms {
            world: [
                world_of.first as f32,
                0.0,
                world_of.lift,
                world_of.rows as f32,
            ],
            view: [w as f32, h as f32, 0.0, 0.0],
            ..TraceUniforms::default()
        };
        let mut bake = base;
        if let Some(sun) = device.sun {
            bake.sun = [
                sun.toward[0],
                sun.toward[1],
                sun.toward[2],
                (sun.spread * 0.5).cos(),
            ];
            bake.spare[0] = sun.rays.clamp(1, LIGHTMAP_RAYS) as f32;
        }
        if let Some(sky) = device.sky {
            bake.spare[1] = sky.rays.clamp(1, LIGHTMAP_RAYS) as f32;
            bake.spare[2] = sky.reach;
        }
        let ring = base;
        let mut last = base;
        last.spare[3] = 1.0;
        let blocks = [bake, ring, last].map(|b| {
            let buffer = backend.create_buffer(&BufferDesc {
                size: TraceUniforms::SIZE,
                usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
                label: "scene-lightmap-bake",
            });
            backend.write_buffer(buffer, 0, TraceUniforms::as_bytes(&[b]));
            buffer
        });
        let frame = backend.create_buffer(&BufferDesc {
            size: FrameUniforms::SIZE,
            usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
            label: "scene-lightmap-frame",
        });
        backend.write_buffer(
            frame,
            0,
            FrameUniforms::as_bytes(&[FrameUniforms::default()]),
        );
        let instance = backend.create_buffer(&BufferDesc {
            size: SceneInstance::SIZE,
            usage: BufferUsage::VERTEX | BufferUsage::CPU_WRITE,
            label: "scene-lightmap-instance",
        });
        backend.write_buffer(instance, 0, &[0u8; SceneInstance::SIZE]);
        let group = |backend: &mut B, block: BufferId, baked: TextureId| {
            let mut bindings = vec![
                Binding::Uniform(frame),
                Binding::Uniform(block),
                Binding::Uniform(shared.spare),
            ];
            bindings.extend((0..TEXTURE_SLOTS).map(|s| {
                Binding::Texture(match s {
                    TRACE_WORLD_SLOT => world,
                    LIGHTMAP_BAKED_SLOT => baked,
                    s => LIGHTMAP_POINT_SLOTS
                        .iter()
                        .position(|&p| p == s)
                        .map_or(shared.white, |k| points[k]),
                })
            }));
            bindings.extend([
                Binding::Sampler(shared.linear),
                Binding::Sampler(shared.linear),
                Binding::Sampler(shared.point),
            ]);
            backend.create_bind_group(&BindGroupDesc {
                label: "scene-lightmap-bake",
                bindings,
            })
        };
        // The bake into the target, then the rings back and forth, the
        // last into the target again.
        let mut groups = vec![group(backend, blocks[0], shared.white)];
        for k in 0..RINGS {
            let from = if k % 2 == 0 { target } else { scratch };
            let block = if k + 1 == RINGS { blocks[2] } else { blocks[1] };
            groups.push(group(backend, block, from));
        }
        self.bakes.push(Bake {
            target,
            scratch,
            depth,
            points,
            size,
            blocks,
            frame,
            instance,
            groups,
            baked: None,
        });
        self.stats.lightmaps_baked += 1;
        target
    }

    /// Lets go of what the bakes took once the device is done with it, and
    /// of the worlds no bake has used as long.
    pub(super) fn retire_bakes<B: GpuBackend>(&mut self, backend: &mut B) {
        let fill = self.fills;
        let done = |at: u64| fill > at + INSTANCE_RING as u64;
        let mut k = 0;
        while k < self.bakes.len() {
            if self.bakes[k].baked.is_some_and(done) {
                let b = self.bakes.swap_remove(k);
                for g in b.groups {
                    backend.destroy_bind_group(g);
                }
                for t in [b.scratch, b.depth].into_iter().chain(b.points) {
                    backend.destroy_texture(t);
                }
                for buffer in b.blocks.into_iter().chain([b.frame, b.instance]) {
                    backend.destroy_buffer(buffer);
                }
            } else {
                k += 1;
            }
        }
        let pending = !self.bakes.is_empty();
        self.bake_worlds.retain(|w| {
            let keep = pending || !done(w.used);
            if !keep {
                backend.destroy_texture(w.texture);
            }
            keep
        });
    }

    /// The passes of each lightmap queued since the last render: baked,
    /// then filled out ring by ring.
    pub(super) fn encode_bakes(
        &mut self,
        commands: &mut Vec<DrawCommand>,
        passes: &mut Vec<RenderPass>,
    ) {
        let (Some(shared), Some([bake, dilate])) = (self.shared, self.bake_pipelines) else {
            return;
        };
        let fill = self.fills;
        for b in self.bakes.iter_mut().filter(|b| b.baked.is_none()) {
            b.baked = Some(fill);
            encode(
                &mut self.stats,
                &shared,
                [bake, dilate],
                b,
                commands,
                passes,
            );
        }
        for w in &mut self.bake_worlds {
            w.used = w.used.max(fill);
        }
    }
}

/// Bake `b`'s passes.
fn encode(
    stats: &mut SceneStats,
    shared: &Shared,
    [bake, dilate]: [PipelineId; 2],
    b: &Bake,
    commands: &mut Vec<DrawCommand>,
    passes: &mut Vec<RenderPass>,
) {
    let screen = &shared.screen;
    let geometry = Geometry::InstancedMesh {
        vertex_buffer: screen.vertices,
        index_buffer: screen.indices,
        index_format: screen.format,
        index_offset: 0,
        index_count: screen.count,
        count: 1,
    };
    for (k, &group) in b.groups.iter().enumerate() {
        // The bake and the last ring into the target, the rings between
        // back and forth.
        let into = if k % 2 == 0 { b.target } else { b.scratch };
        passes.push(RenderPass {
            target: RenderTarget::Texture(into),
            load: LoadOp::Clear([0.0; 4]),
            depth: Some(DepthAttachment {
                texture: b.depth,
                clear: 0.0,
            }),
            first_command: commands.len() as u32,
            command_count: 1,
        });
        commands.push(DrawCommand {
            pipeline: if k == 0 { bake } else { dilate },
            bind_group: Some(group),
            geometry,
            instance_buffer: b.instance,
            instance_offset: 0,
            uniforms: InlineUniforms::EMPTY,
            scissor: Some((0, 0, b.size[0], b.size[1])),
        });
        stats.passes += 1;
        stats.draws += 1;
    }
}
