//! The GPU-driven scene pictures each device draws, a target a frame, read
//! back by the caller (WebGPU reads asynchronously): a crowd culled by pages
//! and then twice on the GPU, a dense mesh drawn whole and then twice culled
//! by its clusters, and a ground without and with a lightmap of a fixed sun.

#![allow(dead_code)]

use std::sync::Arc;

use viso_gpu::{GpuBackend, TextureDesc, TextureFormat, TextureId};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{
    Camera, Lightmap, MaterialId, SceneBodies, SceneFrame, SceneGroup, SceneInstance, SceneMesh,
    SceneStats, SceneVertex, Shadows, Shape, instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

/// The side of a picture, in pixels.
pub const SIDE: u32 = 128;

const SLOT: SceneSlot = SceneSlot(0);

/// What a picture drew: a target a frame and that frame's stats, and the
/// renderer that drew them, held until they are read.
pub struct Drawn {
    pub targets: Vec<TextureId>,
    pub stats: Vec<SceneStats>,
    renderer: Renderer,
}

fn frame() -> SceneFrame {
    let mut frame = SceneFrame::new();
    frame.camera = Camera {
        eye: vec3(0.0, 4.0, 6.0),
        target: Vec3::ZERO,
        ..Camera::default()
    };
    frame.background = LinearStraight::new(0.0, 0.0, 1.0, 1.0);
    frame.lighting.direction = vec3(-1.0, 1.2, 0.0);
    frame.lighting.shadows = Shadows::default();
    frame
}

fn renderer<B: GpuBackend>(gpu: &mut B) -> Drawn {
    viso_render::scene3d::link_for(gpu);
    let mut renderer = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    renderer.set_surface_size([SIDE as f32; 2], 1.0);
    Drawn {
        targets: Vec::new(),
        stats: Vec::new(),
        renderer,
    }
}

impl Drawn {
    /// Draws `f` into a new target as the frame of `revision`.
    fn draw<B: GpuBackend>(&mut self, gpu: &mut B, f: &mut SceneFrame, revision: u64) {
        let target = gpu.create_texture(&TextureDesc {
            width: SIDE,
            height: SIDE,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "driven",
        });
        let r = &mut self.renderer;
        r.swap_scene(SLOT, f);
        let side = SIDE as f32;
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: side,
            h: side,
        };
        r.upload(
            gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot: SLOT,
                revision,
                mask: None,
            })],
        );
        r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [side, side]);
        self.stats.push(r.take_scene_stats());
        self.targets.push(target);
    }
}

/// How many pixels of `a` and `b` differ by more than 2 in a channel.
fn off(a: &[u8], b: &[u8]) -> usize {
    a.chunks(4)
        .zip(b.chunks(4))
        .filter(|(p, q)| p.iter().zip(q.iter()).any(|(x, y)| x.abs_diff(*y) > 2))
        .count()
}

fn computes<B: GpuBackend>(gpu: &B) -> bool {
    gpu.caps().compute_dispatch && gpu.caps().indirect_draw
}

/// A crowd of `n` cubes on a grid, most of them past the view's edges.
pub fn crowd_instances(n: u32) -> Vec<SceneInstance> {
    let side = (n as f32).sqrt().ceil() as u32;
    (0..n)
        .map(|k| {
            let (x, z) = ((k % side) as f32, (k / side) as f32);
            let at = vec3(x * 0.5 - side as f32 * 0.25, 0.0, -z * 0.5 + 2.0);
            let c = 0.3 + 0.6 * ((k * 37) % 11) as f32 / 10.0;
            let color = LinearStraight::new(c, 0.4, 1.0 - c, 1.0);
            instance(at, Quat::IDENTITY, vec3(0.2, 0.2, 0.2), color)
        })
        .collect()
}

/// The crowd of [`crowd_instances`] as bodies.
pub fn crowd_bodies(n: u32) -> SceneBodies {
    let mut bodies = SceneBodies::new();
    for (k, i) in crowd_instances(n).into_iter().enumerate() {
        bodies.put(k as u32, Shape::Cube, MaterialId::LIT, 0, i);
    }
    bodies
}

/// A crowd drawn culled by pages, then twice culled on the GPU; `None` on a
/// device without dispatches and indirect draws.
pub fn crowd<B: GpuBackend>(gpu: &mut B) -> Option<Drawn> {
    if !computes(gpu) {
        return None;
    }
    let mut drawn = renderer(gpu);
    let mut bodies = crowd_bodies(4096);
    for (revision, on) in [(1, false), (2, true), (3, true)] {
        let mut f = frame();
        f.gpu_cull = on;
        f.push_bodies(&mut bodies);
        drawn.draw(gpu, &mut f, revision);
    }
    Some(drawn)
}

/// The pictures match and the second kernel run starts over.
pub fn check_crowd(stats: &[SceneStats], pixels: &[Vec<u8>]) {
    assert_eq!(stats[0].compute_dispatches, 0);
    assert!(
        stats[0].bodies_culled > 0,
        "most of the crowd is out of view"
    );
    assert_eq!(stats[1].gpu_culled_buckets, 1, "{:?}", stats[1]);
    // The arguments' reset, then the bucket's cull.
    assert_eq!(stats[1].compute_dispatches, 2);
    assert!(pixels[0].chunks(4).any(|p| p[2] > 60), "the crowd shows");
    assert_eq!(off(&pixels[0], &pixels[1]), 0);
    // Drawn again on the GPU, unchanged: the arguments start over.
    assert_eq!(off(&pixels[1], &pixels[2]), 0);
}

/// A crowd of 4096 cubes pushed as one batch between two small ones of
/// spheres, in a frame that casts no shadow, drawn culled one by one, then
/// twice culled on the GPU; `None` on a device without dispatches and
/// indirect draws.
pub fn batched<B: GpuBackend>(gpu: &mut B) -> Option<Drawn> {
    if !computes(gpu) {
        return None;
    }
    let mut drawn = renderer(gpu);
    let cubes = crowd_instances(4096);
    for (revision, on) in [(1, false), (2, true), (3, true)] {
        let mut f = frame();
        f.lighting.shadows = Shadows::NONE;
        f.gpu_cull = on;
        let ball = |x: f32, c: f32| {
            let color = LinearStraight::new(c, 0.9, 0.2, 1.0);
            instance(vec3(x, 1.0, 0.0), Quat::IDENTITY, Vec3::splat(0.3), color)
        };
        f.push_with(Shape::Sphere, MaterialId::LIT, ball(-1.0, 0.2));
        f.push_all(Shape::Cube, MaterialId::LIT, &cubes);
        f.push_with(Shape::Sphere, MaterialId::UNLIT, ball(1.0, 0.8));
        drawn.draw(gpu, &mut f, revision);
    }
    Some(drawn)
}

/// The pictures match, the spheres either side of the batch drawn where
/// they are, and the second kernel run starts over.
pub fn check_batched(stats: &[SceneStats], pixels: &[Vec<u8>]) {
    assert_eq!(stats[0].compute_dispatches, 0);
    assert!(stats[0].culled > 0, "most of the crowd is out of view");
    assert_eq!(stats[1].gpu_culled_batches, 1, "{:?}", stats[1]);
    // Read where it lies on a device that can, and copied on one that can
    // not: the pictures match either way.
    assert!(stats[1].batches_in_place <= 1);
    assert_eq!(stats[1].compute_dispatches, 2);
    assert!(pixels[0].chunks(4).any(|p| p[2] > 60), "the crowd shows");
    assert!(pixels[0].chunks(4).any(|p| p[1] > 150), "the spheres show");
    assert_eq!(off(&pixels[0], &pixels[1]), 0);
    assert_eq!(off(&pixels[1], &pixels[2]), 0);
}

/// A sphere of `rings × segments` quads about the origin, radius one.
pub fn dense_sphere(rings: u32, segments: u32) -> (Vec<SceneVertex>, Vec<u32>) {
    let mut vertices = Vec::new();
    for r in 0..=rings {
        let v = r as f32 / rings as f32;
        let (sp, cp) = (v * core::f32::consts::PI).sin_cos();
        for g in 0..=segments {
            let u = g as f32 / segments as f32;
            let (st, ct) = (u * core::f32::consts::TAU).sin_cos();
            let n = [sp * ct, cp, sp * st];
            vertices.push(SceneVertex {
                position: n,
                normal: n,
                uv: [u, v],
                tangent: [-st, 0.0, ct, 1.0],
            });
        }
    }
    let at = |r: u32, g: u32| r * (segments + 1) + g;
    let mut indices = Vec::new();
    for r in 0..rings {
        for g in 0..segments {
            let (a, b, c, d) = (at(r, g), at(r + 1, g), at(r + 1, g + 1), at(r, g + 1));
            indices.extend([a, c, b, a, d, c]);
        }
    }
    (vertices, indices)
}

/// A dense sphere placed twice, one in view and one across the view's edge,
/// drawn whole, then twice culled by clusters on the GPU; `None` on a device
/// without dispatches and indirect draws.
pub fn clustered<B: GpuBackend>(gpu: &mut B) -> Option<Drawn> {
    if !computes(gpu) {
        return None;
    }
    let mut drawn = renderer(gpu);
    let (vertices, indices) = dense_sphere(128, 256);
    assert!(indices.len() / 3 >= 65536, "large enough to cluster");
    let mesh = drawn.renderer.create_scene_mesh(gpu, &vertices, &indices);
    let color = LinearStraight::new(0.9, 0.5, 0.2, 1.0);
    for (revision, on) in [(1, false), (2, true), (3, true)] {
        let mut f = frame();
        f.gpu_cull = on;
        for x in [0.0, 3.2] {
            f.push(
                mesh,
                instance(vec3(x, 0.5, 0.0), Quat::IDENTITY, Vec3::splat(1.5), color),
            );
        }
        drawn.draw(gpu, &mut f, revision);
    }
    Some(drawn)
}

/// The pictures match, each placement culled as its own job.
pub fn check_clustered(stats: &[SceneStats], pixels: &[Vec<u8>]) {
    assert_eq!(
        (stats[0].gpu_clustered_draws, stats[0].compute_dispatches),
        (0, 0)
    );
    // One placement a job: the arguments' reset, then each placement's.
    assert_eq!(stats[1].gpu_clustered_draws, 2, "{:?}", stats[1]);
    assert_eq!(stats[1].compute_dispatches, 3);
    assert_eq!(stats[1].culled, 0, "{:?}", stats[1]);
    assert!(pixels[0].chunks(4).any(|p| p[2] > 60), "the sphere shows");
    assert_eq!(off(&pixels[0], &pixels[1]), 0);
    assert_eq!(off(&pixels[1], &pixels[2]), 0);
}

/// A ground lit by a lightmap in shadow at `-x` and in the sun at `+x`,
/// after the same ground without it.
pub fn lightmapped<B: GpuBackend>(gpu: &mut B) -> Drawn {
    let mut drawn = renderer(gpu);
    let corner = |x: f32, z: f32| SceneVertex {
        position: [x, 0.0, z],
        normal: [0.0, 1.0, 0.0],
        uv: [0.0; 2],
        tangent: [1.0, 0.0, 0.0, 1.0],
    };
    let vertices = vec![
        corner(-3.0, -3.0),
        corner(3.0, -3.0),
        corner(-3.0, 3.0),
        corner(3.0, 3.0),
    ];
    let plain = SceneMesh::new(vertices, &[[0.8, 0.8, 0.8, 1.0]; 4], &[0, 2, 1, 1, 2, 3]);
    let sun = Lightmap::new(4, 1, vec![0, 0, 255, 255]).expect("four texels");
    let uv1 = [[0.0, 0.5], [1.0, 0.5], [0.0, 0.5], [1.0, 0.5]];
    let lit = plain.clone().lit_by(sun.clone(), &uv1);
    // The same, a red lamp baked over it.
    let red = viso_gpu::scene::pack_lamp([0.4, 0.0, 0.0]);
    let lamps = plain.clone().lit_by(sun.with_lamps(vec![red; 4]), &uv1);
    let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
    for (revision, mesh) in [plain, lit, lamps].into_iter().enumerate() {
        let mut group = SceneGroup::new();
        group.push_mesh(
            &Arc::new(mesh),
            MaterialId::LIT,
            instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, white),
        );
        let mut f = frame();
        f.push_group(&Arc::new(group));
        drawn.draw(gpu, &mut f, revision as u64 + 1);
    }
    drawn
}

/// The plain ground is lit alike across; the lit one as the plain in the sun
/// and darker in the shadow.
pub fn check_lightmapped(name: &str, pixels: &[Vec<u8>]) {
    let px = |frame: usize, x: u32| {
        let i = ((80 * SIDE + x) * 4) as usize;
        let p = &pixels[frame][i..i + 4];
        u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2])
    };
    let (plain_left, plain_right, left, right) = (px(0, 24), px(0, 104), px(1, 24), px(1, 104));
    assert!(
        plain_left.abs_diff(plain_right) < 12,
        "{name}: the plain ground is lit alike across: {plain_left} {plain_right}"
    );
    assert!(
        right.abs_diff(plain_right) < 12,
        "{name}: in the sun as without it: {right} {plain_right}"
    );
    assert!(
        left + 60 < right,
        "{name}: the shadow takes the sun: {left} {right}"
    );
    // The baked lamp reddens the shadow: one channel up, the others as
    // they were.
    let channels = |frame: usize, x: u32| {
        let i = ((80 * SIDE + x) * 4) as usize;
        [0, 1, 2].map(|c| i32::from(pixels[frame][i + c]))
    };
    let (was, now) = (channels(1, 24), channels(2, 24));
    let up: Vec<i32> = (0..3).map(|c| now[c] - was[c]).collect();
    assert!(
        up.iter().filter(|&&d| d > 40).count() == 1 && up.iter().all(|&d| d > 40 || d.abs() < 12),
        "{name}: the lamp reddens the shadow: {was:?} {now:?}"
    );
}
