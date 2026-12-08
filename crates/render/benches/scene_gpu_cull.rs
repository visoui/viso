//! Culling on the GPU against the CPU's, on a device: crowds of cubes (one
//! bucket each, culled by pages or by the rows kernel) and a dense mesh
//! placed four times (drawn whole or culled by its clusters), the camera
//! turning each frame.
//!
//! Frames are drawn offscreen back to back, then waited for: the CPU's part
//! of a frame (built, filled, encoded) is a small share of the device's, so
//! the device never idles, keeps its clock up, and a batch's time a frame is
//! the device's. Off and on each keep their own renderer and alternate batch
//! by batch, so a drift in the machine's clock or heat falls on both alike;
//! each reports the median and range of its batches and its CPU time, and
//! how many of the pairs on won, with a sign test's p.
//! Surface frames are not used: their GPU time runs from a frame's first
//! pass to its last, waits for a drawable included.
//!
//! Run release on the device: `cargo bench -p viso-render --bench
//! scene_gpu_cull` (Metal on Apple; add `--features vulkan` for Vulkan).
//! Elsewhere it has no device and times nothing.
#![cfg_attr(
    not(any(target_vendor = "apple", feature = "vulkan", target_os = "linux")),
    allow(dead_code)
)]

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
const BATCH: u32 = 100;
const BATCHES: u32 = 12;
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

/// What a case draws besides the camera.
#[derive(Clone, Copy)]
enum Case {
    /// A crowd of this many cubes.
    Crowd(u32),
    /// A dense sphere of `rings × segments` quads, placed four times.
    Mesh(u32, u32),
}

impl Case {
    fn label(self) -> String {
        match self {
            Case::Crowd(n) => format!("crowd {n:>6} cubes"),
            Case::Mesh(rings, segments) => format!("mesh  {:>6} tris ×4", rings * segments * 2),
        }
    }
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

/// What a lane's frames draw.
enum Content {
    Crowd(SceneBodies),
    Mesh(MeshId),
}

/// One path's renderer, target and content, and what its batches took.
struct Lane {
    r: Renderer,
    target: TextureId,
    content: Content,
    on: bool,
    t: u32,
    /// Each batch's time a frame, in milliseconds.
    batches: Vec<f64>,
    cpu: Duration,
    dispatched: bool,
}

impl Lane {
    fn new<B: Device>(gpu: &mut B, case: Case, on: bool) -> Lane {
        let target = gpu.create_texture(&TextureDesc {
            width: W,
            height: H,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "gpu-cull-bench",
        });
        viso_render::scene3d::link_for(gpu);
        let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
        r.set_surface_size([W as f32, H as f32], 1.0);
        let content = match case {
            Case::Crowd(n) => Content::Crowd(crowd(n)),
            Case::Mesh(rings, segments) => {
                let (vertices, indices) = dense_sphere(rings, segments);
                Content::Mesh(r.create_scene_mesh(gpu, &vertices, &indices))
            }
        };
        let mut lane = Lane {
            r,
            target,
            content,
            on,
            t: 0,
            batches: Vec::new(),
            cpu: Duration::ZERO,
            dispatched: false,
        };
        for _ in 0..WARM {
            lane.draw(gpu);
        }
        gpu.wait(target);
        lane.r.take_scene_stats();
        lane
    }

    fn draw<B: Device>(&mut self, gpu: &mut B) {
        let mut f = SceneFrame::new();
        let a = self.t as f32 * 0.01;
        f.camera = Camera {
            eye: vec3(a.sin() * 8.0, 4.0, a.cos() * 8.0),
            target: Vec3::ZERO,
            ..Camera::default()
        };
        f.lighting.direction = vec3(-1.0, 1.2, 0.3);
        f.gpu_cull = self.on;
        match &mut self.content {
            Content::Crowd(bodies) => f.push_bodies(bodies),
            Content::Mesh(mesh) => {
                let color = LinearStraight::new(0.9, 0.5, 0.2, 1.0);
                // Four placements about the camera's target, most across
                // the view's edges, each turned half away.
                for (x, z) in [(-5.0, 0.0), (5.0, 0.0), (0.0, -5.0), (0.0, 5.0)] {
                    let at = vec3(x, 1.0, z);
                    f.push(*mesh, instance(at, Quat::IDENTITY, Vec3::splat(3.0), color));
                }
            }
        }
        self.t += 1;
        let size = [W as f32, H as f32];
        self.r.swap_scene(SLOT, &mut f);
        self.r.upload(
            gpu,
            &[Primitive::Scene(SceneDraw {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: size[0],
                    h: size[1],
                },
                slot: SLOT,
                revision: u64::from(self.t),
                mask: None,
            })],
        );
        self.r
            .render_to_texture(gpu, self.target, [0.0, 0.0, 0.0, 1.0], size);
    }

    fn batch<B: Device>(&mut self, gpu: &mut B) {
        let start = Instant::now();
        for _ in 0..BATCH {
            let at = Instant::now();
            self.draw(gpu);
            self.cpu += at.elapsed();
        }
        gpu.wait(self.target);
        self.batches
            .push(start.elapsed().as_secs_f64() * 1e3 / f64::from(BATCH));
        self.dispatched |= self.r.take_scene_stats().compute_dispatches > 0;
    }

    /// The median, least and most of its batches.
    fn spread(&mut self) -> (f64, f64, f64) {
        let b = &mut self.batches;
        b.sort_by(f64::total_cmp);
        (b[b.len() / 2], b[0], b[b.len() - 1])
    }

    fn cpu_ms(&self) -> f64 {
        self.cpu.as_secs_f64() * 1e3 / f64::from(BATCH * BATCHES)
    }
}

/// The two-sided sign test's p of `wins` of `n` fair coin flips.
fn sign_test(wins: u32, n: u32) -> f64 {
    let k = wins.min(n - wins);
    let choose = |n: u32, k: u32| (0..k).fold(1.0, |c, i| c * f64::from(n - i) / f64::from(i + 1));
    let tail: f64 = (0..=k).map(|i| choose(n, i)).sum::<f64>() / 2f64.powi(n as i32);
    (2.0 * tail).min(1.0)
}

fn run<B: Device>(name: &str, gpu: &mut B) {
    if !gpu.caps().compute_dispatch || !gpu.caps().indirect_draw {
        println!("{name}: no dispatches or indirect draws; skipped");
        return;
    }
    println!(
        "{name}, {W}×{H}, {BATCHES} batches of {BATCH} frames each way; ms a frame: median [least – most], CPU"
    );
    let cases = [
        Case::Crowd(1024),
        Case::Crowd(4096),
        Case::Crowd(16384),
        Case::Crowd(65536),
        Case::Mesh(32, 64),
        Case::Mesh(64, 128),
        Case::Mesh(128, 256),
    ];
    for case in cases {
        let mut off = Lane::new(gpu, case, false);
        let mut on = Lane::new(gpu, case, true);
        // Each pair's first alternates, so neither runs on a warmer device.
        for k in 0..BATCHES {
            if k % 2 == 0 {
                off.batch(gpu);
                on.batch(gpu);
            } else {
                on.batch(gpu);
                off.batch(gpu);
            }
        }
        // Batches alternate, so each of on's pairs with the off one beside
        // it: how many pairs on won, and the chance of so lopsided a count
        // were the two alike (a two-sided sign test).
        let wins = off
            .batches
            .iter()
            .zip(&on.batches)
            .filter(|(off, on)| on < off)
            .count() as u32;
        let p = sign_test(wins, BATCHES);
        let ((m0, lo0, hi0), (m1, lo1, hi1)) = (off.spread(), on.spread());
        println!(
            "  {}   off {m0:>6.3} [{lo0:>6.3} – {hi0:>6.3}], {:>5.3}   on {m1:>6.3} [{lo1:>6.3} – {hi1:>6.3}], {:>5.3}   {:>4.2}×  on won {wins:>2}/{BATCHES} (p {p:.3}){}",
            case.label(),
            off.cpu_ms(),
            on.cpu_ms(),
            m1 / m0,
            if on.dispatched {
                ""
            } else {
                "; on stays on the CPU, under the threshold"
            },
        );
        for lane in [off, on] {
            gpu.destroy_texture(lane.target);
        }
    }
}

fn main() {
    // `cargo bench` passes `--bench`; a `cargo test` of the benches passes
    // nothing and wants no device work.
    if std::env::args().any(|a| a == "--bench") {
        devices();
    }
}

/// Times each device this build draws with.
fn devices() {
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
