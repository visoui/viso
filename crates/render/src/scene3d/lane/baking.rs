//! Lightmaps baked on the device: each queued when its group uploads, its
//! points and its world's texture uploaded, then baked and dilated by the
//! next render ahead of every scene's passes, the sun's hard shadow found
//! at points over each texel and made a distance field beside it, its
//! still lamps added one by one into half floats, dilated and packed into
//! a baked lamp map; what it took let go of a few fills later. The
//! lightmap and the lamp map stay with its group.

use std::sync::Arc;

use viso_gpu::backend::{
    DepthAttachment, DrawCommand, Geometry, InlineUniforms, RenderPass, RenderTarget,
};
use viso_gpu::scene::{
    FrameUniforms, LIGHTMAP_BAKED_SLOT, LIGHTMAP_POINT_SLOTS, LIGHTMAP_RAYS, SUN_FIELD_MASK_SLOT,
    SUN_FIELD_STEP_SLOTS, SceneInstance, SceneProgram, TEXTURE_SLOTS, TRACE_WIDTH,
    TRACE_WORLD_SLOT, TraceUniforms,
};
use viso_gpu::{
    BindGroupDesc, BindGroupId, Binding, BlendMode, BufferDesc, BufferId, BufferUsage,
    BuiltinShader, CompareFunction, CullMode, DepthState, GpuBackend, LoadOp, PipelineDesc,
    PipelineId, TextureDesc, TextureFormat, TextureId,
};
use viso_shader::scene_program_code;

use super::super::TracedWorld;
use super::super::group::DeviceLightmap;
use super::super::{LampBake, Light};
use super::{HDR_FORMAT, INSTANCE_RING, SceneLane, SceneStats, Shared, scene_pipeline};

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

/// One lightmap the device bakes, pass by pass, and what the passes take.
#[derive(Debug)]
pub(super) struct Bake {
    /// Each pass: the texture it draws, its pipeline (by place in the
    /// lane's bake pipelines) and its group.
    steps: Vec<(TextureId, usize, BindGroupId)>,
    depth: TextureId,
    size: [u32; 2],
    /// What the passes alone use, let go of once baked.
    textures: Vec<TextureId>,
    buffers: Vec<BufferId>,
    instance: BufferId,
    /// The fill whose render baked it.
    baked: Option<u64>,
}

/// The bake pipelines, by place.
const BAKE: usize = 0;
const DILATE: usize = 1;
const LAMP: usize = 2;
const DILATE_LAMPS: usize = 3;
const PACK: usize = 4;
const MASK: usize = 5;
const FIELD: usize = 6;

/// The pipeline of a bake's `program` into `format`.
fn pipeline<B: GpuBackend>(
    backend: &mut B,
    program: SceneProgram,
    format: TextureFormat,
) -> PipelineId {
    scene_pipeline(
        backend,
        &PipelineDesc {
            label: "scene-lightmap-bake",
            builtin: BuiltinShader::Scene,
            variant: program as u32,
            code: scene_program_code(program, backend.shader_lang()),
            vertex_entry: "vertex_main",
            fragment_entry: "fragment_main",
            color_format: format,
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

/// `lamp`'s block for a lamp pass: [`shade_lightmap_lamp`] reads it.
///
/// [`shade_lightmap_lamp`]: viso_gpu::scene::shade_lightmap_lamp
fn lamp_block(base: &TraceUniforms, lamp: &Light, bake: LampBake, k: usize) -> TraceUniforms {
    let mut b = *base;
    let p = lamp.position;
    b.sun = [p.x, p.y, p.z, lamp.range];
    let e = lamp.intensity.max(0.0);
    let c = lamp.color.map(|c| c.max(0.0) * e);
    let (kind, eye, extra) = match (lamp.area, lamp.spot) {
        (Some(a), _) => (
            2.0,
            [a.across.x, a.across.y, a.across.z, 0.0],
            [a.up.x, a.up.y, a.up.z, 0.0],
        ),
        (None, Some(s)) => (
            1.0,
            [s.direction.x, s.direction.y, s.direction.z, s.outer.cos()],
            [s.inner.cos(), 0.0, 0.0, 0.0],
        ),
        (None, None) => (0.0, [0.0; 4], [0.0; 4]),
    };
    b.light = [c[0], c[1], c[2], kind];
    b.eye = eye;
    b.inv_view_proj[..4].copy_from_slice(&extra);
    b.spare = [
        bake.rays.clamp(1, LIGHTMAP_RAYS) as f32,
        bake.radius,
        k as f32,
        if k == 0 { 1.0 } else { 0.0 },
    ];
    b
}

impl SceneLane {
    /// The lightmap of `device`'s texels, `size` large, on the device: a
    /// texture the next render bakes, or all lit where the device cannot
    /// trace the world; and its lamps' light as a baked lamp map, where it
    /// bakes lamps and the device renders half floats.
    pub(super) fn bake_lightmap<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        size: [u32; 2],
        device: &DeviceLightmap,
    ) -> (TextureId, Option<TextureId>) {
        let [w, h] = size;
        let target_desc = |label, format| TextureDesc {
            width: w,
            height: h,
            format,
            render_target: true,
            label,
        };
        let target =
            backend.create_texture(&target_desc("scene-lightmap", TextureFormat::Rgba8Unorm));
        let caps = backend.caps();
        if device.world.rows > caps.max_texture_size {
            let lit: Vec<u8> = (0..w * h).flat_map(|_| [255, 255, 0, 255]).collect();
            backend.write_texture(target, 0, 0, w, h, &lit);
            return (target, None);
        }
        let lamps = if caps.renders_half_float {
            &device.lamps[..]
        } else {
            &[]
        };
        let shared = self.shared(backend);
        if self.bake_pipelines.is_none() {
            self.bake_pipelines = Some([
                pipeline(
                    backend,
                    SceneProgram::LightmapBake,
                    TextureFormat::Rgba8Unorm,
                ),
                pipeline(
                    backend,
                    SceneProgram::LightmapDilate,
                    TextureFormat::Rgba8Unorm,
                ),
                pipeline(backend, SceneProgram::LightmapLamp, HDR_FORMAT),
                pipeline(backend, SceneProgram::LightmapDilate, HDR_FORMAT),
                pipeline(
                    backend,
                    SceneProgram::LightmapPack,
                    TextureFormat::Rgba8Unorm,
                ),
                pipeline(
                    backend,
                    SceneProgram::LightmapMask,
                    TextureFormat::Rgba8Unorm,
                ),
                pipeline(
                    backend,
                    SceneProgram::LightmapField,
                    TextureFormat::Rgba8Unorm,
                ),
            ]);
        }
        let world = self.bake_world(backend, &device.world);
        let scratch = backend.create_texture(&target_desc(
            "scene-lightmap-scratch",
            TextureFormat::Rgba8Unorm,
        ));
        let depth = backend.create_texture(&TextureDesc {
            render_target: true,
            ..target_desc("scene-lightmap-depth", TextureFormat::Depth32Float)
        });
        let points = device.points.each_ref().map(|texels| {
            let t = backend.create_texture(&TextureDesc {
                render_target: false,
                ..target_desc("scene-lightmap-points", TextureFormat::Rgba16Float)
            });
            let bytes: Vec<u8> = texels
                .iter()
                .flatten()
                .flat_map(|v| v.to_le_bytes())
                .collect();
            backend.write_texture(t, 0, 0, w, h, &bytes);
            t
        });
        let mut textures = vec![scratch];
        textures.extend(points);
        // With the sun's field, each texel's steps and the hard masks.
        let field = device.sun.is_some_and(|s| s.field);
        let step_maps = field.then(|| {
            device.steps.each_ref().map(|texels| {
                let t = backend.create_texture(&TextureDesc {
                    render_target: false,
                    ..target_desc("scene-lightmap-steps", TextureFormat::Rgba16Float)
                });
                let bytes: Vec<u8> = texels
                    .iter()
                    .flatten()
                    .flat_map(|v| v.to_le_bytes())
                    .collect();
                backend.write_texture(t, 0, 0, w, h, &bytes);
                t
            })
        });
        let mask = field.then(|| {
            backend.create_texture(&target_desc(
                "scene-lightmap-mask",
                TextureFormat::Rgba8Unorm,
            ))
        });
        textures.extend(step_maps.into_iter().flatten().chain(mask));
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
        let mut last = base;
        last.spare[3] = 1.0;
        let mut buffers = Vec::new();
        let mut block = |backend: &mut B, b: TraceUniforms| {
            let buffer = backend.create_buffer(&BufferDesc {
                size: TraceUniforms::SIZE,
                usage: BufferUsage::UNIFORM | BufferUsage::CPU_WRITE,
                label: "scene-lightmap-bake",
            });
            backend.write_buffer(buffer, 0, TraceUniforms::as_bytes(&[b]));
            buffers.push(buffer);
            buffer
        };
        let [bake, ring, last] = [bake, base, last].map(|b| block(backend, b));
        let lamp_blocks: Vec<BufferId> = lamps
            .iter()
            .enumerate()
            .map(|(k, l)| block(backend, lamp_block(&base, l, device.lamp_bake, k)))
            .collect();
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
        buffers.push(frame);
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
                let at = |slots: &[usize]| slots.iter().position(|&p| p == s);
                Binding::Texture(match s {
                    TRACE_WORLD_SLOT => world,
                    LIGHTMAP_BAKED_SLOT => baked,
                    SUN_FIELD_MASK_SLOT => mask.unwrap_or(shared.white),
                    _ => match (at(&SUN_FIELD_STEP_SLOTS), at(&LIGHTMAP_POINT_SLOTS)) {
                        (Some(k), _) => step_maps.map_or(shared.white, |t| t[k]),
                        (None, Some(k)) => points[k],
                        (None, None) => shared.white,
                    },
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
        // The bake, then the rings back and forth, the last into the
        // target again; with the sun's field into the scratch, the masks
        // found and the field made from them into the target.
        let (first, second) = if field {
            (scratch, target)
        } else {
            (target, scratch)
        };
        let mut steps = vec![(first, BAKE, group(backend, bake, shared.white))];
        for k in 0..RINGS {
            let (from, into) = if k % 2 == 0 {
                (first, second)
            } else {
                (second, first)
            };
            let block = if k + 1 == RINGS { last } else { ring };
            steps.push((into, DILATE, group(backend, block, from)));
        }
        if let Some(mask) = mask {
            steps.push((mask, MASK, group(backend, bake, shared.white)));
            steps.push((target, FIELD, group(backend, bake, first)));
        }
        // Each lamp added to the ones before, back and forth between two
        // half float maps, the rings filled there (unlit past them), then
        // packed into the lamp map.
        let lamp_map = (!lamps.is_empty()).then(|| {
            let sums = [0, 1].map(|_| {
                backend.create_texture(&target_desc("scene-lightmap-lamp-sum", HDR_FORMAT))
            });
            textures.extend(sums);
            let mut at = 0;
            for &b in &lamp_blocks {
                steps.push((sums[at], LAMP, group(backend, b, sums[1 - at])));
                at = 1 - at;
            }
            for _ in 0..RINGS {
                steps.push((sums[at], DILATE_LAMPS, group(backend, ring, sums[1 - at])));
                at = 1 - at;
            }
            let map = backend.create_texture(&target_desc(
                "scene-lightmap-lamps",
                TextureFormat::Rgba8Unorm,
            ));
            steps.push((map, PACK, group(backend, ring, sums[1 - at])));
            map
        });
        self.bakes.push(Bake {
            steps,
            depth,
            size,
            textures,
            buffers,
            instance,
            baked: None,
        });
        self.stats.lightmaps_baked += 1;
        (target, lamp_map)
    }

    /// The texture of `world` on the device: uploaded by the first bake
    /// or trace of it, let go of a few fills after the last.
    pub(super) fn bake_world<B: GpuBackend>(
        &mut self,
        backend: &mut B,
        world: &Arc<TracedWorld>,
    ) -> TextureId {
        let fill = self.fills;
        match self
            .bake_worlds
            .iter_mut()
            .find(|b| Arc::ptr_eq(&b.world, world))
        {
            Some(b) => {
                b.used = fill;
                b.texture
            }
            None => {
                let rows = world.rows;
                let texture = backend.create_texture(&TextureDesc {
                    width: TRACE_WIDTH,
                    height: rows,
                    format: TextureFormat::Rgba32Float,
                    render_target: false,
                    label: "scene-bake-world",
                });
                let bytes: Vec<u8> = world
                    .texels
                    .iter()
                    .flatten()
                    .flat_map(|v| v.to_le_bytes())
                    .collect();
                backend.write_texture(texture, 0, 0, TRACE_WIDTH, rows, &bytes);
                self.bake_worlds.push(BakeWorld {
                    world: Arc::clone(world),
                    texture,
                    used: fill,
                });
                texture
            }
        }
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
                for (_, _, g) in b.steps {
                    backend.destroy_bind_group(g);
                }
                for t in b.textures.into_iter().chain([b.depth]) {
                    backend.destroy_texture(t);
                }
                for buffer in b.buffers.into_iter().chain([b.instance]) {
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
    /// then filled out ring by ring, its lamps added one by one, filled
    /// out and packed.
    pub(super) fn encode_bakes(
        &mut self,
        commands: &mut Vec<DrawCommand>,
        passes: &mut Vec<RenderPass>,
    ) {
        let (Some(shared), Some(pipelines)) = (self.shared, self.bake_pipelines) else {
            return;
        };
        let fill = self.fills;
        for b in self.bakes.iter_mut().filter(|b| b.baked.is_none()) {
            b.baked = Some(fill);
            encode(&mut self.stats, &shared, &pipelines, b, commands, passes);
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
    pipelines: &[PipelineId; 7],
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
    for &(into, pipeline, group) in &b.steps {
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
            pipeline: pipelines[pipeline],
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
