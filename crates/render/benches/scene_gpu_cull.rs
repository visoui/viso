//! Culling on the GPU against the CPU's, on a device: crowds of cubes (one
//! bucket each, culled by pages or by the rows kernel) and a dense mesh
//! placed four times (drawn whole or culled by its clusters), the camera
//! turning each frame. For each, the CPU time of a frame (built, filled,
//! encoded) and its time back to back (frames queued, then waited for: the
//! slower of the CPU and the device), with `gpu_cull` off and on.
//!
//! Run release on the device: `cargo bench -p viso-render --bench
//! scene_gpu_cull` (Metal on Apple; add `--features vulkan` for Vulkan).

use std::time::{Duration, Instant};

use viso_gpu::{GpuBackend, TextureDesc, TextureFormat, TextureId};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{
    Camera, MaterialId, MeshId, SceneBodies, SceneFrame, SceneVertex, Shape, instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 1280;
const H: u32 = 720;
const WARM: u32 = 30;
const FRAMES: u32 = 300;
const SLOT: SceneSlot = SceneSlot(0);

/// A device whose textures read back, the read waiting for its work.
trait Device: GpuBackend {
    fn wait(&mut self, texture: TextureId);
}

#[cfg(target_vendor = "apple")]
impl Device for viso_gpu::MetalBackend {
    fn wait(&mut self, texture: TextureId) {
        std::hint::black_box(self.read_texture(texture));
    }
}

#[cfg(any(feature = "vulkan", target_os = "linux"))]
impl Device for viso_gpu::VulkanBackend {
    fn wait(&mut self, texture: TextureId) {
        std::hint::black_box(self.read_texture(texture));
    }
}

/// What a frame draws besides the camera.
enum Content {
    Crowd(SceneBodies),
    /// The mesh's geometry, and its id on the renderer measuring it.
    Mesh(Vec<SceneVertex>, Vec<u32>, Option<MeshId>),
}

/// A crowd of `n` cubes on a grid about the origin, half a metre apart.
fn crowd(n: u32) -> SceneBodies {
    let mut bodies = SceneBodies::new();
    let side = (n as f32).sqrt().ceil() as u32;
    let half = side as f32 * 0.25;
    for k in 0..n {
        let (x, z) = ((k % side) as f32, (k / side) as f32);
        let at = vec3(x * 0.5 - half, 0.0, z * 0.5 - half);
        let c = 0.3 + 0.6 * ((k * 37) % 11) as f32 / 10.0;
        let color = LinearStraight::new(c, 0.4, 1.0 - c, 1.0);
        let i = instance(at, Quat::IDENTITY, vec3(0.2, 0.2, 0.2), color);
        bodies.put(k, Shape::Cube, MaterialId::LIT, 0, i);
    }
    bodies
}

/// A sphere of `rings × segments` quads about the origin, radius one.
fn dense_sphere(rings: u32, segments: u32) -> (Vec<SceneVertex>, Vec<u32>) {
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

fn frame(t: u32, content: &mut Content, on: bool) -> SceneFrame {
    let mut f = SceneFrame::new();
    let a = t as f32 * 0.01;
    f.camera = Camera {
        eye: vec3(a.sin() * 8.0, 4.0, a.cos() * 8.0),
        target: Vec3::ZERO,
        ..Camera::default()
    };
    f.lighting.direction = vec3(-1.0, 1.2, 0.3);
    f.gpu_cull = on;
    match content {
        Content::Crowd(bodies) => f.push_bodies(bodies),
        Content::Mesh(_, _, mesh) => {
            let mesh = mesh.expect("made on the renderer");
            let color = LinearStraight::new(0.9, 0.5, 0.2, 1.0);
            // Four placements about the camera's target, most across the
            // view's edges, each turned half away.
            for (x, z) in [(-5.0, 0.0), (5.0, 0.0), (0.0, -5.0), (0.0, 5.0)] {
                let at = vec3(x, 1.0, z);
                f.push(mesh, instance(at, Quat::IDENTITY, Vec3::splat(3.0), color));
            }
        }
    }
    f
}

/// Per frame: the CPU's time and the time back to back.
fn measure<B: Device>(gpu: &mut B, content: &mut Content, on: bool) -> (Duration, Duration) {
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "gpu-cull-bench",
    });
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    let size = [W as f32, H as f32];
    r.set_surface_size(size, 1.0);
    if let Content::Mesh(vertices, indices, mesh) = content {
        *mesh = Some(r.create_scene_mesh(gpu, vertices, indices));
    }
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: size[0],
        h: size[1],
    };
    let mut draw = |r: &mut Renderer, gpu: &mut B, t: u32| {
        let mut f = frame(t, content, on);
        r.swap_scene(SLOT, &mut f);
        r.upload(
            gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot: SLOT,
                revision: u64::from(t) + 1,
                mask: None,
            })],
        );
        r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], size);
    };
    for t in 0..WARM {
        draw(&mut r, gpu, t);
    }
    gpu.wait(target);
    r.take_scene_stats();
    let mut cpu = Duration::ZERO;
    let start = Instant::now();
    for t in WARM..WARM + FRAMES {
        let at = Instant::now();
        draw(&mut r, gpu, t);
        cpu += at.elapsed();
    }
    gpu.wait(target);
    let all = start.elapsed();
    let stats = r.take_scene_stats();
    if on {
        assert!(stats.compute_dispatches > 0, "culled on the GPU: {stats:?}");
    }
    gpu.destroy_texture(target);
    (cpu / FRAMES, all / FRAMES)
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn run<B: Device>(name: &str, gpu: &mut B) {
    if !gpu.caps().compute_dispatch || !gpu.caps().indirect_draw {
        println!("{name}: no dispatches or indirect draws; skipped");
        return;
    }
    println!("{name}, {W}×{H}, {FRAMES} frames; per frame, ms: cpu / back to back");
    let mut cases: Vec<(String, Content)> = [1024u32, 4096, 16384, 65536]
        .into_iter()
        .map(|n| (format!("crowd {n:>6} cubes"), Content::Crowd(crowd(n))))
        .collect();
    for (rings, segments) in [(32u32, 64u32), (64, 128), (128, 256)] {
        let (vertices, indices) = dense_sphere(rings, segments);
        cases.push((
            format!("mesh  {:>6} tris ×4", rings * segments * 2),
            Content::Mesh(vertices, indices, None),
        ));
    }
    for (label, content) in &mut cases {
        let (off_cpu, off_all) = measure(gpu, content, false);
        let (on_cpu, on_all) = measure(gpu, content, true);
        println!(
            "  {label}   off {:>6.3} / {:>6.3}   on {:>6.3} / {:>6.3}   back to back on/off {:>4.2}×",
            ms(off_cpu),
            ms(off_all),
            ms(on_cpu),
            ms(on_all),
            on_all.as_secs_f64() / off_all.as_secs_f64(),
        );
    }
}

fn main() {
    // `cargo bench` passes `--bench`; a `cargo test` of the benches passes
    // nothing and wants no device work.
    if !std::env::args().any(|a| a == "--bench") {
        return;
    }
    #[cfg(target_vendor = "apple")]
    match viso_gpu::MetalBackend::try_new() {
        Some(mut gpu) => run("metal", &mut gpu),
        None => println!("no Metal device; skipped"),
    }
    #[cfg(any(feature = "vulkan", target_os = "linux"))]
    match viso_gpu::VulkanBackend::try_new_with(false) {
        Some(mut gpu) => run("vulkan", &mut gpu),
        None => println!("no Vulkan device; skipped"),
    }
}
