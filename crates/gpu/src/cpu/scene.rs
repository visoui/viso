//! The CPU raster's 3D scene pass: the scene programs run on the CPU
//! against a depth buffer.
//!
//! Each instance's triangles are placed in the world, projected, clipped to
//! the near and far planes, culled by winding and rasterized at pixel centres
//! (top-left fill rule). Depth is interpolated linearly in screen space, as a
//! GPU does; the varyings perspective-correctly, and their derivatives from
//! the neighbouring pixel centres, as a GPU's quad does. Each fragment that
//! passes the depth test is shaded by the program's expression in
//! [`crate::scene`], the one the GPU programs compute.

use super::pixels::{Fmt, Px};
use super::sample::{View, sample};
use super::{Pipeline, Resources, Texture};
use crate::MULTIVIEW_VARIANT;
use crate::backend::{DrawCommand, Geometry, IndexFormat};
use crate::resource::{
    Binding, BlendMode, BuiltinShader, CullMode, DepthState, FilterMode, SamplerDesc,
};
use crate::scene::{
    AoUniforms, Bend, DofUniforms, FrameUniforms, GrassUniforms, Hooked, MATERIAL_IMPOSTOR,
    MATERIAL_SWAY, MaterialUniforms, MeshFragment, MotionBlurUniforms, MotionUniforms,
    OutlineUniforms, ParticleUniforms, PostUniforms, SAMPLER_SLOTS, SPLAT_LEAST_ALPHA,
    SPLAT_LEAST_CAST, SceneInstance, SceneProgram, SceneTextures, SceneVertex, ShaftUniforms,
    SkinnedVertex, SkyUniforms, SplatUniforms, SsrUniforms, TEXTURE_SAMPLERS, TEXTURE_SLOTS,
    TaaUniforms, TraceUniforms, UNIFORM_SLOTS, VertexExtra, WaterUniforms, affine_inverse,
    bend_normal, grass_vertex, impostor_corner, impostor_dominant, line_vertex, normalize,
    particle_vertex, shade_ao, shade_ao_blur, shade_ao_depth_down, shade_behind, shade_behind_blur,
    shade_bloom_down, shade_bloom_up, shade_decal, shade_depth_hooked, shade_dof, shade_dof_down,
    shade_dof_gather, shade_froxel_sum, shade_gi, shade_glass, shade_grass, shade_lightmap_bake,
    shade_lightmap_dilate, shade_lightmap_field, shade_lightmap_lamp, shade_lightmap_mask,
    shade_lightmap_pack, shade_line, shade_mesh_hooked, shade_meter, shade_motion,
    shade_motion_blur, shade_motion_near, shade_motion_streak, shade_motion_tile, shade_outline,
    shade_particle, shade_post, shade_probe_gather, shade_probe_pack, shade_probe_trace,
    shade_shaft_march, shade_shafts, shade_sky, shade_splat, shade_splat_depth, shade_ssr,
    shade_ssr_depth_down, shade_taa, shade_trace, shade_trace_filter, shade_trace_guide,
    shade_trace_show, shade_water, shade_water_filter, shade_water_trace, shade_world_depth,
    skin_vertex, splat_seed, splat_vertex_above, sway, sway_in, vertex_occlusion_uv, water_vertex,
};

/// The varyings a vertex carries to its fragments: of a vertex without an
/// extra, its first texture coordinate in the second's place and a white
/// color.
#[derive(Debug, Clone, Copy, Default)]
struct Varyings {
    world: [f32; 3],
    normal: [f32; 3],
    tangent: [f32; 4],
    uv: [f32; 2],
    uv1: [f32; 2],
    color: [f32; 4],
}

impl Varyings {
    const LANES: usize = 18;

    fn lanes(&self) -> [f32; Self::LANES] {
        let (w, n, t, uv, uv1, c) = (
            self.world,
            self.normal,
            self.tangent,
            self.uv,
            self.uv1,
            self.color,
        );
        [
            w[0], w[1], w[2], n[0], n[1], n[2], t[0], t[1], t[2], t[3], uv[0], uv[1], uv1[0],
            uv1[1], c[0], c[1], c[2], c[3],
        ]
    }

    fn of(l: [f32; Self::LANES]) -> Varyings {
        Varyings {
            world: [l[0], l[1], l[2]],
            normal: [l[3], l[4], l[5]],
            tangent: [l[6], l[7], l[8], l[9]],
            uv: [l[10], l[11]],
            uv1: [l[12], l[13]],
            color: [l[14], l[15], l[16], l[17]],
        }
    }
}

/// What every fragment of an instance reads alike: its tint, how much of
/// it is drawn and how far it moved in the latest step.
#[derive(Debug, Clone, Copy)]
struct Flat {
    color: [f32; 4],
    fade: f32,
    moved: [f32; 3],
    /// A decal box's world-to-box affine.
    inverse: [[f32; 4]; 3],
}

/// A vertex in clip space with what the fragment interpolates.
#[derive(Debug, Clone, Copy)]
struct Clip {
    pos: [f32; 4],
    vary: Varyings,
}

impl Clip {
    fn lerp(a: &Clip, b: &Clip, t: f32) -> Clip {
        let (la, lb) = (a.vary.lanes(), b.vary.lanes());
        Clip {
            pos: core::array::from_fn(|i| a.pos[i] + (b.pos[i] - a.pos[i]) * t),
            vary: Varyings::of(core::array::from_fn(|i| la[i] + (lb[i] - la[i]) * t)),
        }
    }
}

/// The pixels a scene pass draws into.
pub(super) struct SceneTarget<'a, P> {
    pub px: &'a mut [P],
    pub depth: &'a mut [f32],
    pub width: u32,
    pub height: u32,
    pub fmt: Fmt,
    /// The view of a two-view pass drawn: a multiview pipeline's frame
    /// block is this one of its blocks.
    pub view: usize,
}

/// What a scene draw's bind group binds, by slot.
struct Bound<'a> {
    uniforms: [Option<&'a [u8]>; UNIFORM_SLOTS],
    textures: [Option<&'a Texture>; TEXTURE_SLOTS],
    samplers: [SamplerDesc; SAMPLER_SLOTS],
}

impl<'a> Bound<'a> {
    fn of(res: &'a Resources, cmd: &DrawCommand) -> Option<Bound<'a>> {
        let group = res.bind_groups.get(cmd.bind_group?.into())?;
        let mut bound = Bound {
            uniforms: [None; UNIFORM_SLOTS],
            textures: [None; TEXTURE_SLOTS],
            samplers: [SamplerDesc::LINEAR_CLAMP; SAMPLER_SLOTS],
        };
        let (mut u, mut t, mut s) = (0, 0, 0);
        for binding in group {
            match *binding {
                Binding::Uniform(id) => {
                    if let Some(slot) = bound.uniforms.get_mut(u) {
                        *slot = Some(&res.buffer(id)[..]);
                    }
                    u += 1;
                }
                Binding::Texture(id) => {
                    if let Some(slot) = bound.textures.get_mut(t) {
                        *slot = res.textures.get(id.into());
                    }
                    t += 1;
                }
                Binding::Sampler(id) => {
                    if let (Some(slot), Some(desc)) =
                        (bound.samplers.get_mut(s), res.samplers.get(id.into()))
                    {
                        *slot = *desc;
                    }
                    s += 1;
                }
            }
        }
        Some(bound)
    }

    fn frame(&self) -> Option<FrameUniforms> {
        let bytes = self.uniforms[0]?;
        (bytes.len() >= FrameUniforms::SIZE).then(|| FrameUniforms::read_from(bytes))
    }

    fn material(&self) -> Option<MaterialUniforms> {
        let bytes = self.uniforms[1]?;
        (bytes.len() >= MaterialUniforms::SIZE).then(|| MaterialUniforms::read_from(bytes))
    }

    /// The sky's block, uniform slot 1 of a sky draw.
    fn sky(&self) -> Option<SkyUniforms> {
        let bytes = self.uniforms[1]?;
        (bytes.len() >= SkyUniforms::SIZE).then(|| SkyUniforms::read_from(bytes))
    }

    /// The occlusion passes' block, uniform slot 1 of their draws.
    fn ao(&self) -> Option<AoUniforms> {
        let bytes = self.uniforms[1]?;
        (bytes.len() >= AoUniforms::SIZE).then(|| AoUniforms::read_from(bytes))
    }

    /// The post passes' block, uniform slot 1 of their draws.
    fn post(&self) -> Option<PostUniforms> {
        let bytes = self.uniforms[1]?;
        (bytes.len() >= PostUniforms::SIZE).then(|| PostUniforms::read_from(bytes))
    }

    /// The temporal resolve's block, uniform slot 1 of its draw.
    fn taa(&self) -> Option<TaaUniforms> {
        let bytes = self.uniforms[1]?;
        (bytes.len() >= TaaUniforms::SIZE).then(|| TaaUniforms::read_from(bytes))
    }

    /// The depth of field's block, uniform slot 1 of its draw.
    fn dof(&self) -> Option<DofUniforms> {
        let bytes = self.uniforms[1]?;
        (bytes.len() >= DofUniforms::SIZE).then(|| DofUniforms::read_from(bytes))
    }

    /// The outline pass's block, uniform slot 1 of its draw.
    fn outline(&self) -> Option<OutlineUniforms> {
        let bytes = self.uniforms[1]?;
        (bytes.len() >= OutlineUniforms::SIZE).then(|| OutlineUniforms::read_from(bytes))
    }

    /// The screen's reflections' block, uniform slot 1 of their draw.
    fn ssr(&self) -> Option<SsrUniforms> {
        let bytes = self.uniforms[1]?;
        (bytes.len() >= SsrUniforms::SIZE).then(|| SsrUniforms::read_from(bytes))
    }

    /// The water's block, uniform slot 1 of its draws.
    fn water(&self) -> Option<WaterUniforms> {
        let bytes = self.uniforms[1]?;
        (bytes.len() >= WaterUniforms::SIZE).then(|| WaterUniforms::read_from(bytes))
    }

    /// The grass's block, uniform slot 1 of its draw.
    fn grass(&self) -> Option<GrassUniforms> {
        let bytes = self.uniforms[1]?;
        (bytes.len() >= GrassUniforms::SIZE).then(|| GrassUniforms::read_from(bytes))
    }

    /// The particles' block, uniform slot 1 of their draws.
    fn particles(&self) -> Option<ParticleUniforms> {
        let bytes = self.uniforms[1]?;
        (bytes.len() >= ParticleUniforms::SIZE).then(|| ParticleUniforms::read_from(bytes))
    }

    /// A splat cloud's block, uniform slot 1 of its draws.
    fn splats(&self) -> Option<SplatUniforms> {
        let bytes = self.uniforms[1]?;
        (bytes.len() >= SplatUniforms::SIZE).then(|| SplatUniforms::read_from(bytes))
    }

    /// The light shafts' block, uniform slot 1 of their draw.
    fn shafts(&self) -> Option<ShaftUniforms> {
        let bytes = self.uniforms[1]?;
        (bytes.len() >= ShaftUniforms::SIZE).then(|| ShaftUniforms::read_from(bytes))
    }

    /// The motion blur's block, uniform slot 1 of its draws.
    fn motion_blur(&self) -> Option<MotionBlurUniforms> {
        let bytes = self.uniforms[1]?;
        (bytes.len() >= MotionBlurUniforms::SIZE).then(|| MotionBlurUniforms::read_from(bytes))
    }

    /// The motion pass's block, uniform slot 1 of its draws.
    fn motion(&self) -> Option<MotionUniforms> {
        let bytes = self.uniforms[1]?;
        (bytes.len() >= MotionUniforms::SIZE).then(|| MotionUniforms::read_from(bytes))
    }

    /// The traced view's block, uniform slot 1 of its draws.
    fn trace(&self) -> Option<TraceUniforms> {
        let bytes = self.uniforms[1]?;
        (bytes.len() >= TraceUniforms::SIZE).then(|| TraceUniforms::read_from(bytes))
    }

    /// The joint palette's rows, uniform slot 2.
    fn palette(&self) -> Vec<[f32; 4]> {
        let bytes = self.uniforms[2].unwrap_or(&[]);
        bytes
            .as_chunks::<16>()
            .0
            .iter()
            .map(|row| {
                core::array::from_fn(|k| {
                    let c = &row[k * 4..k * 4 + 4];
                    f32::from_le_bytes([c[0], c[1], c[2], c[3]])
                })
            })
            .collect()
    }
}

impl SceneTextures for Bound<'_> {
    fn sample(&self, slot: usize, uv: [f32; 2], dx: [f32; 2], dy: [f32; 2]) -> [f32; 4] {
        let Some(texture) = self.textures.get(slot).copied().flatten() else {
            return [0.0; 4];
        };
        let sampler = &self.samplers[TEXTURE_SAMPLERS[slot] as usize];
        let base = View::whole(texture.view());
        if sampler.filter != FilterMode::MipmapLinear || texture.levels() == 1 {
            return sample(&base, sampler, uv[0], uv[1]);
        }
        // The level whose texels the pixel's footprint spans one of.
        let (w, h) = (texture.width as f32, texture.height as f32);
        let len = |d: [f32; 2]| ((d[0] * w).powi(2) + (d[1] * h).powi(2)).sqrt();
        let rho = len(dx).max(len(dy));
        let last = (texture.levels() - 1) as f32;
        let lod = if rho > 1.0 { rho.log2().min(last) } else { 0.0 };
        let k0 = lod.floor();
        let at = |k: f32| {
            let view = View::whole(texture.level(k as usize));
            sample(&view, sampler, uv[0], uv[1])
        };
        let a = at(k0);
        let t = lod - k0;
        if t <= 0.0 {
            return a;
        }
        let b = at((k0 + 1.0).min(last));
        core::array::from_fn(|i| a[i] + (b[i] - a[i]) * t)
    }
}

/// Draws `commands`, the scene draws of a pass, into `target`.
pub(super) fn run<P: Px>(
    res: &Resources,
    target: &mut SceneTarget<'_, P>,
    commands: &[DrawCommand],
) {
    for cmd in commands {
        let Geometry::InstancedMesh {
            vertex_buffer,
            index_buffer,
            index_format,
            index_offset,
            index_count,
            count,
        } = cmd.geometry
        else {
            continue;
        };
        let pipe = res
            .pipelines
            .get(cmd.pipeline.into())
            .expect("pipeline handle does not resolve");
        if pipe.builtin != BuiltinShader::Scene {
            continue;
        }
        let Some(program) = SceneProgram::of_variant(pipe.variant) else {
            continue;
        };
        let Some(mut bound) = Bound::of(res, cmd) else {
            continue;
        };
        if pipe.variant & MULTIVIEW_VARIANT != 0 {
            bound.uniforms[0] =
                bound.uniforms[0].and_then(|b| b.get(target.view * FrameUniforms::SIZE..));
        }
        let Some(frame) = bound.frame() else {
            continue;
        };
        // A screen, motion, water, grass, particle or splat program's slot 1
        // holds its own block, not a material.
        let material = match bound.material() {
            _ if program.moves()
                || program.water()
                || program.grass()
                || program.particles()
                || program.splats() =>
            {
                MaterialUniforms::default()
            }
            Some(m) => m,
            None if program.screen() => MaterialUniforms::default(),
            None => continue,
        };
        let motion = if program.moves() {
            let Some(motion) = bound.motion() else {
                continue;
            };
            motion
        } else {
            MotionUniforms::default()
        };
        let sky = if program == SceneProgram::Sky {
            let Some(sky) = bound.sky() else { continue };
            sky
        } else {
            SkyUniforms::default()
        };
        let ao = if matches!(
            program,
            SceneProgram::Ao
                | SceneProgram::AoBlur
                | SceneProgram::AoDepthDown
                | SceneProgram::Gi
                | SceneProgram::SsrDepthDown
        ) {
            let Some(ao) = bound.ao() else { continue };
            ao
        } else {
            AoUniforms::default()
        };
        let post = if matches!(
            program,
            SceneProgram::BloomDown
                | SceneProgram::BloomUp
                | SceneProgram::Post
                | SceneProgram::Meter
        ) {
            let Some(post) = bound.post() else { continue };
            post
        } else {
            PostUniforms::default()
        };
        let taa = if program == SceneProgram::Taa {
            let Some(taa) = bound.taa() else { continue };
            taa
        } else {
            TaaUniforms::default()
        };
        let dof = if matches!(
            program,
            SceneProgram::Dof | SceneProgram::DofDown | SceneProgram::DofGather
        ) {
            let Some(dof) = bound.dof() else { continue };
            dof
        } else {
            DofUniforms::default()
        };
        let outline = if program == SceneProgram::Outline {
            let Some(outline) = bound.outline() else {
                continue;
            };
            outline
        } else {
            OutlineUniforms::default()
        };
        let shafts = if matches!(
            program,
            SceneProgram::ShaftMarch | SceneProgram::Shafts | SceneProgram::FroxelSum
        ) {
            let Some(shafts) = bound.shafts() else {
                continue;
            };
            shafts
        } else {
            ShaftUniforms::default()
        };
        let water = if program.water() {
            let Some(water) = bound.water() else {
                continue;
            };
            water
        } else {
            WaterUniforms::default()
        };
        let grass = if program.grass() {
            let Some(grass) = bound.grass() else {
                continue;
            };
            grass
        } else {
            GrassUniforms::default()
        };
        let particles = if program.particles() {
            let Some(particles) = bound.particles() else {
                continue;
            };
            particles
        } else {
            ParticleUniforms::default()
        };
        let splats = if program.splats() {
            let Some(splats) = bound.splats() else {
                continue;
            };
            splats
        } else {
            SplatUniforms::default()
        };
        let ssr = if program == SceneProgram::Ssr {
            let Some(ssr) = bound.ssr() else {
                continue;
            };
            ssr
        } else {
            SsrUniforms::default()
        };
        let blur = if matches!(
            program,
            SceneProgram::MotionStreak
                | SceneProgram::MotionTile
                | SceneProgram::MotionNear
                | SceneProgram::MotionBlur
        ) {
            let Some(blur) = bound.motion_blur() else {
                continue;
            };
            blur
        } else {
            MotionBlurUniforms::default()
        };
        let trace = if matches!(
            program,
            SceneProgram::Trace
                | SceneProgram::TraceShow
                | SceneProgram::TraceGuide
                | SceneProgram::TraceFilter
                | SceneProgram::LightmapBake
                | SceneProgram::LightmapDilate
                | SceneProgram::LightmapLamp
                | SceneProgram::LightmapPack
                | SceneProgram::LightmapMask
                | SceneProgram::LightmapField
                | SceneProgram::ProbeTrace
                | SceneProgram::ProbeGather
                | SceneProgram::ProbePack
        ) {
            let Some(trace) = bound.trace() else {
                continue;
            };
            trace
        } else {
            TraceUniforms::default()
        };
        let draw = Draw {
            pipe,
            frame: &frame,
            material: &material,
            sky: &sky,
            ao: &ao,
            post: &post,
            taa: &taa,
            dof: &dof,
            outline: &outline,
            shafts: &shafts,
            ssr: &ssr,
            water: &water,
            grass: &grass,
            particles: &particles,
            blur: &blur,
            motion: &motion,
            trace: &trace,
            bound: &bound,
            program,
            scissor: scissor(cmd, target.width, target.height),
            hooks: pipe
                .hooks
                .zip(bound.uniforms[1])
                .map(|(h, block)| Hooked::of(h, block)),
        };
        let vertices = &res.buffer(vertex_buffer)[..];
        let palette = if program.skinned() {
            bound.palette()
        } else {
            Vec::new()
        };
        let stride = program.vertex_size();
        // Vertex `i` moved by its joints, with its second texture
        // coordinate and its color.
        let fetch = |i: usize| {
            let at = i * stride;
            let v = if program.skinned() {
                skin_vertex(
                    &SkinnedVertex::read_from(&vertices[at..at + SkinnedVertex::SIZE]),
                    &palette,
                )
            } else {
                SceneVertex::read_from(&vertices[at..at + SceneVertex::SIZE])
            };
            let (uv1, color) = if program.extra() {
                let at = at + stride - VertexExtra::SIZE;
                let extra = VertexExtra::read_from(&vertices[at..at + VertexExtra::SIZE]);
                (extra.uv1, extra.rgba())
            } else {
                (v.uv, [1.0; 4])
            };
            (v, uv1, color)
        };
        let indices = &res.buffer(index_buffer)[..];
        let instances = &res.buffer(cmd.instance_buffer)[..];
        for n in 0..count as usize {
            let at = cmd.instance_offset + n * SceneInstance::SIZE;
            let Some(bytes) = instances.get(at..at + SceneInstance::SIZE) else {
                break;
            };
            let instance = SceneInstance::read_from(bytes);
            let flat = Flat {
                color: instance.color,
                fade: instance.fade([frame.camera[0], frame.camera[1], frame.camera[2]]),
                moved: [instance.motion[0], instance.motion[1], instance.motion[2]],
                inverse: if program == SceneProgram::Decal {
                    affine_inverse(&instance.rows)
                } else {
                    [[0.0; 4]; 3]
                },
            };
            // A screen or water program reads no instance, so draws whatever
            // fade the one it is given has; a grass tile or a particle chunk
            // is no mesh's.
            if flat.fade == 0.0
                && !program.screen()
                && !program.water()
                && !program.grass()
                && !program.particles()
                && !program.lines()
                && !program.splats()
            {
                continue;
            }
            // The program that drops no fragment draws the instances drawn
            // whole; the full one drawn after it, the others.
            let eye = [frame.camera[0], frame.camera[1], frame.camera[2]];
            if program.whole() && !(flat.fade >= 1.0 && instance.color[3] > 0.0) {
                continue;
            }
            if material.fade[1] > 0.5 && !program.whole() && instance.drawn_before(eye) {
                continue;
            }
            // A motion program draws nothing of an instance that neither
            // moved nor sways.
            if program.moves() && flat.moved == [0.0; 3] && motion.sway[1] <= 0.0 {
                continue;
            }
            for t in 0..index_count / 3 {
                let corner = |k: u32| {
                    let i = read_index(indices, index_format, index_offset + t * 3 + k) as usize;
                    let (mut v, mut uv1, mut color) = fetch(i);
                    // A vertex occlusion baked on the device: the vertex's
                    // texel of the map in the occlusion map's slot.
                    let vo_width = material.parallax[1];
                    if program.extra() && vo_width > 0.0 {
                        let height = bound.textures[3].map_or(1, |t| t.height);
                        let uv = vertex_occlusion_uv(i as u32, vo_width as u32, height);
                        color[3] = bound.sample(3, uv, [0.0; 2], [0.0; 2])[0];
                    }
                    if program.extra() && material.flags() & MATERIAL_IMPOSTOR != 0 {
                        // An impostor's corner: facing the eye, its three
                        // views' tiles in its texture coordinates and the
                        // first two's weights, or a caster's one view.
                        let c = impostor_corner(&frame, &material, &instance, v.position);
                        (v.position, v.normal, v.tangent) = (c.position, c.normal, c.tangent);
                        if program.casts() {
                            v.uv = c.uv[impostor_dominant(c.weights)];
                            (uv1, color) = (v.uv, [1.0; 4]);
                        } else {
                            (v.uv, uv1) = (c.uv[0], c.uv[1]);
                            color = [c.uv[2][0], c.uv[2][1], c.weights[0], c.weights[1]];
                        }
                    }
                    if program.screen() {
                        // Its position is clip-space x and y, at the far
                        // plane.
                        let p = v.position;
                        return Clip {
                            pos: [p[0], p[1], 0.0, 1.0],
                            vary: Varyings {
                                world: [p[0], p[1], 0.0],
                                ..Varyings::default()
                            },
                        };
                    }
                    if program.water() {
                        // The ring mesh moved by the swell; its undisplaced
                        // point as the first texture coordinate.
                        let (world, base) = water_vertex(&water, v.position);
                        return Clip {
                            pos: frame.clip(world),
                            vary: Varyings {
                                world,
                                uv: base,
                                ..Varyings::default()
                            },
                        };
                    }
                    if program.particles() {
                        // A particle of the chunk, or nothing where it is
                        // not alive; its life as its tangent, its quad's
                        // right axis as its normal.
                        return match particle_vertex(&frame, &particles, &instance, v.position) {
                            Some(q) => Clip {
                                pos: frame.clip(q.world),
                                vary: Varyings {
                                    world: q.world,
                                    normal: q.right,
                                    tangent: q.life,
                                    uv: q.corner,
                                    ..Varyings::default()
                                },
                            },
                            None => Clip {
                                pos: [2.0, 2.0, 0.5, 1.0],
                                vary: Varyings::default(),
                            },
                        };
                    }
                    if program.lines() {
                        // A segment's or a quad's corner, its point across
                        // the segment as its texture coordinates, its half
                        // length and width as its tangent.
                        return match line_vertex(&frame, &instance, [v.position[0], v.position[1]])
                        {
                            Some(l) => Clip {
                                pos: l.clip,
                                vary: Varyings {
                                    uv: l.local,
                                    tangent: [l.shape[0], l.shape[1], 0.0, 0.0],
                                    ..Varyings::default()
                                },
                            },
                            None => Clip {
                                pos: [2.0, 2.0, 0.5, 1.0],
                                vary: Varyings::default(),
                            },
                        };
                    }
                    if program.splats() {
                        // A splat's corner, its point in its deviations as
                        // its texture coordinates, its color as its tangent.
                        let least = if program == SceneProgram::SplatDepth {
                            SPLAT_LEAST_CAST
                        } else {
                            SPLAT_LEAST_ALPHA
                        };
                        return match splat_vertex_above(
                            &frame,
                            &splats,
                            &instance,
                            [v.position[0], v.position[1]],
                            least,
                        ) {
                            Some(s) => Clip {
                                pos: s.clip,
                                vary: Varyings {
                                    uv: s.local,
                                    // A caster's: its centre's depth, its
                                    // seed and its opacity.
                                    tangent: if program == SceneProgram::SplatDepth {
                                        [s.clip[2], splat_seed(&instance), 0.0, s.color[3]]
                                    } else {
                                        s.color
                                    },
                                    ..Varyings::default()
                                },
                            },
                            None => Clip {
                                pos: [2.0, 2.0, 0.5, 1.0],
                                vary: Varyings::default(),
                            },
                        };
                    }
                    if program.grass() {
                        // A blade grown from the tile; its `t`, flower and
                        // tint as its tangent.
                        let g = grass_vertex(&frame, &grass, &instance, v.position);
                        return Clip {
                            pos: frame.clip(g.world),
                            vary: Varyings {
                                world: g.world,
                                normal: g.normal,
                                tangent: g.blade,
                                ..Varyings::default()
                            },
                        };
                    }
                    let mut world = instance.place_lagging(v.position, frame.motion[0]);
                    let mut bend = Bend::default();
                    let r = &instance.rows;
                    let origin = [r[0][3], r[1][3], r[2][3]];
                    if material.flags() & MATERIAL_SWAY != 0 {
                        (world, bend) = sway(&frame, &material, origin, world, v.uv);
                    }
                    if program.moves() {
                        // Where it is, and where it was a fill ago, carried
                        // in the normal's place for the fragment.
                        let k = motion.params[0];
                        let back = |p: [f32; 3]| core::array::from_fn(|i| p[i] - flat.moved[i] * k);
                        let mut was = back(world);
                        if motion.sway[1] > 0.0 {
                            let by = motion.sway;
                            was = sway_in(&motion.prev_wind, by, back(origin), was, v.uv).0;
                            world = sway_in(&frame.wind, by, origin, world, v.uv).0;
                        }
                        return Clip {
                            pos: frame.clip(world),
                            vary: Varyings {
                                world,
                                normal: was,
                                tangent: instance.turn_tangent(v.tangent),
                                uv: v.uv,
                                uv1,
                                color,
                            },
                        };
                    }
                    let tangent = instance.turn_tangent(v.tangent);
                    Clip {
                        pos: frame.clip(world),
                        vary: Varyings {
                            world,
                            normal: bend_normal(instance.turn_normal(v.normal), tangent, bend),
                            tangent,
                            uv: v.uv,
                            uv1,
                            color,
                        },
                    }
                };
                let tri = [corner(0), corner(1), corner(2)];
                draw_triangle(target, &draw, flat, &tri);
            }
        }
    }
}

/// One scene draw's state.
struct Draw<'a> {
    pipe: &'a Pipeline,
    frame: &'a FrameUniforms,
    material: &'a MaterialUniforms,
    /// The sky's block, for the sky program.
    sky: &'a SkyUniforms,
    /// The occlusion passes' block, for theirs.
    ao: &'a AoUniforms,
    /// The post passes' block, for theirs.
    post: &'a PostUniforms,
    /// The temporal resolve's block, for its.
    taa: &'a TaaUniforms,
    /// The depth of field's block, for its.
    dof: &'a DofUniforms,
    /// The outline pass's block, for its.
    outline: &'a OutlineUniforms,
    /// The light shafts' block, for theirs.
    shafts: &'a ShaftUniforms,
    /// The screen's reflections' block, for theirs.
    ssr: &'a SsrUniforms,
    /// The water's block, for its.
    water: &'a WaterUniforms,
    /// The grass's block, for its.
    grass: &'a GrassUniforms,
    /// The particles' block, for theirs.
    particles: &'a ParticleUniforms,
    /// The motion blur's block, for its.
    blur: &'a MotionBlurUniforms,
    /// The motion pass's block, for its.
    motion: &'a MotionUniforms,
    /// The traced view's block, for its.
    trace: &'a TraceUniforms,
    bound: &'a Bound<'a>,
    program: SceneProgram,
    scissor: [u32; 4],
    /// A hooked material's hooks.
    hooks: Option<Hooked<'a>>,
}

fn scissor(cmd: &DrawCommand, w: u32, h: u32) -> [u32; 4] {
    match cmd.scissor {
        Some((x, y, sw, sh)) => [x.min(w), y.min(h), (x + sw).min(w), (y + sh).min(h)],
        None => [0, 0, w, h],
    }
}

fn read_index(indices: &[u8], format: IndexFormat, at: u32) -> u32 {
    let at = at as usize;
    match format {
        IndexFormat::U16 => u16::from_le_bytes([indices[at * 2], indices[at * 2 + 1]]).into(),
        IndexFormat::U32 => u32::from_le_bytes([
            indices[at * 4],
            indices[at * 4 + 1],
            indices[at * 4 + 2],
            indices[at * 4 + 3],
        ]),
    }
}

/// Clips `tri` to `0 <= z <= w` (the far and the near plane of a reversed-Z
/// projection) and rasterizes what remains.
fn draw_triangle<P: Px>(
    target: &mut SceneTarget<'_, P>,
    draw: &Draw<'_>,
    flat: Flat,
    tri: &[Clip; 3],
) {
    let mut poly: Vec<Clip> = tri.to_vec();
    for plane in [
        |c: &Clip| c.pos[3] - c.pos[2], // near: z <= w
        |c: &Clip| c.pos[2],            // far: z >= 0
    ] {
        poly = clip_polygon(&poly, plane);
        if poly.len() < 3 {
            return;
        }
    }
    for k in 1..poly.len() - 1 {
        raster(target, draw, flat, [&poly[0], &poly[k], &poly[k + 1]]);
    }
}

/// Sutherland–Hodgman against the half-space `distance >= 0`.
fn clip_polygon(poly: &[Clip], distance: fn(&Clip) -> f32) -> Vec<Clip> {
    let mut out = Vec::with_capacity(poly.len() + 1);
    for i in 0..poly.len() {
        let (a, b) = (&poly[i], &poly[(i + 1) % poly.len()]);
        let (da, db) = (distance(a), distance(b));
        if da >= 0.0 {
            out.push(*a);
        }
        if (da >= 0.0) != (db >= 0.0) {
            out.push(Clip::lerp(a, b, da / (da - db)));
        }
    }
    out
}

/// A clip-space triangle, all of it inside the depth range, rasterized.
fn raster<P: Px>(target: &mut SceneTarget<'_, P>, draw: &Draw<'_>, flat: Flat, v: [&Clip; 3]) {
    let (w, h) = (target.width as f32, target.height as f32);
    // Screen position (y down), depth and 1/w of each corner.
    let screen = v.map(|c| {
        let inv = 1.0 / c.pos[3];
        [
            (c.pos[0] * inv * 0.5 + 0.5) * w,
            (0.5 - c.pos[1] * inv * 0.5) * h,
            c.pos[2] * inv,
            inv,
        ]
    });
    // Taken from the lesser end, so the two triangles that share an edge
    // find exactly opposite values along it and no pixel centre falls
    // between them.
    let edge = |a: [f32; 4], b: [f32; 4], p: [f32; 2]| {
        let from = |a: [f32; 4], b: [f32; 4]| {
            (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0])
        };
        if a[0] < b[0] || (a[0] == b[0] && a[1] <= b[1]) {
            from(a, b)
        } else {
            -from(b, a)
        }
    };
    let area = edge(screen[0], screen[1], [screen[2][0], screen[2][1]]);
    if area == 0.0 {
        return;
    }
    // Counter-clockwise in clip space (y up) is clockwise on screen (y
    // down), where its area is negative: a back face's is positive.
    match draw.pipe.cull {
        CullMode::Back if area > 0.0 => return,
        CullMode::Front if area < 0.0 => return,
        _ => {}
    }
    let scissor = draw.scissor;
    let min_x = screen.iter().map(|s| s[0]).fold(f32::MAX, f32::min);
    let max_x = screen.iter().map(|s| s[0]).fold(f32::MIN, f32::max);
    let min_y = screen.iter().map(|s| s[1]).fold(f32::MAX, f32::min);
    let max_y = screen.iter().map(|s| s[1]).fold(f32::MIN, f32::max);
    let x0 = (min_x.floor().max(scissor[0] as f32)) as u32;
    let x1 = (max_x.ceil().min(scissor[2] as f32)) as u32;
    let y0 = (min_y.floor().max(scissor[1] as f32)) as u32;
    let y1 = (max_y.ceil().min(scissor[3] as f32)) as u32;
    // The top-left rule: a pixel centre on an edge belongs to the triangle
    // whose interior is right of or below the edge.
    let sign = area.signum();
    let owns = |a: [f32; 4], b: [f32; 4]| {
        let (dx, dy) = ((b[0] - a[0]) * sign, (b[1] - a[1]) * sign);
        dy < 0.0 || (dy == 0.0 && dx > 0.0)
    };
    let owned = [
        owns(screen[1], screen[2]),
        owns(screen[2], screen[0]),
        owns(screen[0], screen[1]),
    ];
    let lanes = v.map(|c| c.vary.lanes());
    // The varyings at screen point `p`, perspective-correct; outside the
    // triangle they extend it, as a GPU's helper pixels do.
    let at = |p: [f32; 2]| -> Varyings {
        let b = [
            edge(screen[1], screen[2], p) / area,
            edge(screen[2], screen[0], p) / area,
            edge(screen[0], screen[1], p) / area,
        ];
        let pw = [
            b[0] * screen[0][3],
            b[1] * screen[1][3],
            b[2] * screen[2][3],
        ];
        let sum = pw[0] + pw[1] + pw[2];
        Varyings::of(core::array::from_fn(|i| {
            (pw[0] * lanes[0][i] + pw[1] * lanes[1][i] + pw[2] * lanes[2][i]) / sum
        }))
    };
    let depth_state = draw.pipe.depth;
    for y in y0..y1 {
        for x in x0..x1 {
            let p = [x as f32 + 0.5, y as f32 + 0.5];
            let e = [
                edge(screen[1], screen[2], p) * sign,
                edge(screen[2], screen[0], p) * sign,
                edge(screen[0], screen[1], p) * sign,
            ];
            if e.iter()
                .zip(owned)
                .any(|(&e, own)| e < 0.0 || (e == 0.0 && !own))
            {
                continue;
            }
            let b = e.map(|e| e / (area * sign));
            let z = b[0] * screen[0][2] + b[1] * screen[1][2] + b[2] * screen[2][2];
            let index = y as usize * target.width as usize + x as usize;
            if let Some(DepthState { compare, .. }) = depth_state
                && !compare.passes(z, target.depth[index])
            {
                continue;
            }
            let here = at(p);
            let Some(shaded) = shade(
                draw,
                flat,
                p,
                &here,
                &at([p[0] + 1.0, p[1]]),
                &at([p[0], p[1] + 1.0]),
            ) else {
                continue;
            };
            if let Some(DepthState { write: true, .. }) = depth_state {
                target.depth[index] = z;
            }
            let px = &mut target.px[index..index + 1];
            match draw.pipe.blend {
                BlendMode::Replace => P::replace(px, &[shaded], target.fmt),
                BlendMode::PremultipliedOver => P::blend(px, &[shaded], target.fmt, None),
                BlendMode::DestinationOut => {
                    let mut dst = [[0.0; 4]];
                    P::load(px, &mut dst, target.fmt);
                    P::replace(px, &[dst[0].map(|d| d * (1.0 - shaded[3]))], target.fmt);
                }
                BlendMode::DestinationIn => {
                    let mut dst = [[0.0; 4]];
                    P::load(px, &mut dst, target.fmt);
                    P::replace(px, &[dst[0].map(|d| d * shaded[3])], target.fmt);
                }
                BlendMode::Multiply => {
                    let mut dst = [[0.0; 4]];
                    P::load(px, &mut dst, target.fmt);
                    let d = dst[0];
                    P::replace(
                        px,
                        &[core::array::from_fn(|i| d[i] * shaded[i])],
                        target.fmt,
                    );
                }
                BlendMode::Filtered => unreachable!("the CPU raster blends one source"),
            }
        }
    }
}

/// The program's color of the fragment at `pixel` with varyings `v`, its
/// right and lower neighbours' `right` and `down`; `None` where it
/// discards.
fn shade(
    draw: &Draw<'_>,
    flat: Flat,
    pixel: [f32; 2],
    v: &Varyings,
    right: &Varyings,
    down: &Varyings,
) -> Option<[f32; 4]> {
    let d2 = |a: [f32; 2], b: [f32; 2]| [b[0] - a[0], b[1] - a[1]];
    let d3 = |a: [f32; 3], b: [f32; 3]| [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let n = normalize(v.normal);
    let fragment = MeshFragment {
        world: v.world,
        normal: v.normal,
        tangent: v.tangent,
        uv: v.uv,
        uv1: v.uv1,
        vertex_color: v.color,
        color: flat.color,
        uv_dx: d2(v.uv, right.uv),
        uv_dy: d2(v.uv, down.uv),
        uv1_dx: d2(v.uv1, right.uv1),
        uv1_dy: d2(v.uv1, down.uv1),
        normal_dx: d3(n, normalize(right.normal)),
        normal_dy: d3(n, normalize(down.normal)),
        world_dx: d3(v.world, right.world),
        world_dy: d3(v.world, down.world),
        pixel,
        face_test: draw.program.skinned() && !draw.program.casts(),
        fade: flat.fade,
    };
    let ndc = [v.world[0], v.world[1]];
    match draw.program {
        SceneProgram::Sky => Some(shade_sky(draw.frame, draw.sky, ndc, draw.bound)),
        SceneProgram::Ao => Some(shade_ao(draw.frame, draw.ao, ndc, draw.bound)),
        SceneProgram::AoBlur => Some(shade_ao_blur(draw.ao, ndc, draw.bound)),
        SceneProgram::AoDepthDown => {
            Some(shade_ao_depth_down(draw.frame, draw.ao, ndc, draw.bound))
        }
        SceneProgram::Gi => Some(shade_gi(draw.frame, draw.ao, ndc, draw.bound)),
        SceneProgram::SsrDepthDown => Some(shade_ssr_depth_down(draw.ao, ndc, draw.bound)),
        SceneProgram::BloomDown => Some(shade_bloom_down(draw.post, ndc, draw.bound)),
        SceneProgram::BloomUp => Some(shade_bloom_up(draw.post, ndc, draw.bound)),
        SceneProgram::Post => Some(shade_post(draw.post, ndc, draw.bound)),
        SceneProgram::Meter => Some(shade_meter(draw.post, ndc, draw.bound)),
        SceneProgram::Taa => Some(shade_taa(draw.taa, ndc, draw.bound)),
        SceneProgram::Dof => Some(shade_dof(draw.frame, draw.dof, ndc, draw.bound)),
        SceneProgram::DofDown => Some(shade_dof_down(draw.frame, draw.dof, ndc, draw.bound)),
        SceneProgram::DofGather => Some(shade_dof_gather(draw.dof, ndc, draw.bound)),
        SceneProgram::Outline => Some(shade_outline(draw.outline, ndc, draw.bound)),
        SceneProgram::ShaftMarch => {
            Some(shade_shaft_march(draw.frame, draw.shafts, ndc, draw.bound))
        }
        SceneProgram::Shafts => Some(shade_shafts(draw.frame, draw.shafts, ndc, draw.bound)),
        SceneProgram::FroxelSum => Some(shade_froxel_sum(draw.frame, draw.shafts, ndc, draw.bound)),
        SceneProgram::Ssr => Some(shade_ssr(draw.frame, draw.ssr, ndc, draw.bound)),
        SceneProgram::WaterTrace => Some(shade_water_trace(
            draw.frame, draw.water, &fragment, draw.bound,
        )),
        SceneProgram::WaterFilter => Some(shade_water_filter(
            draw.frame, draw.water, &fragment, draw.bound,
        )),
        SceneProgram::Water => Some(shade_water(draw.frame, draw.water, &fragment, draw.bound)),
        SceneProgram::Grass => Some(shade_grass(draw.frame, draw.grass, &fragment, draw.bound)),
        SceneProgram::GrassDepth | SceneProgram::WaterDepth => {
            Some(shade_world_depth(draw.frame, &fragment))
        }
        SceneProgram::Glass
        | SceneProgram::SkinnedGlass
        | SceneProgram::ExtraGlass
        | SceneProgram::ExtraSkinnedGlass => {
            shade_glass(draw.frame, draw.material, &fragment, draw.bound)
        }
        SceneProgram::Behind => Some(shade_behind(ndc, draw.bound)),
        SceneProgram::BehindBlur => Some(shade_behind_blur(draw.frame, ndc, draw.bound)),
        SceneProgram::Particles => {
            shade_particle(draw.frame, draw.particles, &fragment, draw.bound)
        }
        SceneProgram::Lines => shade_line(draw.frame, &fragment),
        SceneProgram::Splats => shade_splat(draw.frame, &fragment),
        SceneProgram::SplatDepth => shade_splat_depth(&fragment),
        SceneProgram::Decal => shade_decal(
            draw.frame,
            draw.material,
            &fragment,
            &flat.inverse,
            draw.bound,
        ),
        SceneProgram::MotionStreak => Some(shade_motion_streak(draw.blur, ndc, draw.bound)),
        SceneProgram::MotionTile => Some(shade_motion_tile(draw.blur, ndc, draw.bound)),
        SceneProgram::MotionNear => Some(shade_motion_near(draw.blur, ndc, draw.bound)),
        SceneProgram::MotionBlur => Some(shade_motion_blur(draw.blur, ndc, draw.bound)),
        SceneProgram::Trace => Some(shade_trace(draw.trace, ndc, draw.bound)),
        SceneProgram::TraceShow => Some(shade_trace_show(draw.frame, draw.trace, ndc, draw.bound)),
        SceneProgram::TraceGuide => Some(shade_trace_guide(draw.trace, ndc, draw.bound)),
        SceneProgram::TraceFilter => Some(shade_trace_filter(draw.trace, ndc, draw.bound)),
        SceneProgram::LightmapBake => Some(shade_lightmap_bake(draw.trace, ndc, draw.bound)),
        SceneProgram::LightmapDilate => Some(shade_lightmap_dilate(draw.trace, ndc, draw.bound)),
        SceneProgram::LightmapLamp => Some(shade_lightmap_lamp(draw.trace, ndc, draw.bound)),
        SceneProgram::LightmapPack => Some(shade_lightmap_pack(draw.trace, ndc, draw.bound)),
        SceneProgram::LightmapMask => Some(shade_lightmap_mask(draw.trace, ndc, draw.bound)),
        SceneProgram::LightmapField => Some(shade_lightmap_field(draw.trace, ndc, draw.bound)),
        SceneProgram::ProbeTrace => Some(shade_probe_trace(draw.trace, ndc, draw.bound)),
        SceneProgram::ProbeGather => Some(shade_probe_gather(draw.trace, ndc, draw.bound)),
        SceneProgram::ProbePack => Some(shade_probe_pack(draw.trace, ndc, draw.bound)),
        p if p.moves() => shade_motion(
            draw.frame,
            draw.motion,
            &fragment,
            fragment.normal,
            draw.bound,
        ),
        p if p.casts() => shade_depth_hooked(
            draw.frame,
            draw.material,
            &fragment,
            draw.bound,
            draw.hooks.as_ref(),
        ),
        _ => shade_mesh_hooked(
            draw.frame,
            draw.material,
            &fragment,
            draw.bound,
            draw.hooks.as_ref(),
        ),
    }
}
