//! A frame's irradiance probes light its surfaces in place of the
//! environment's diffuse light: white ground beside a sunlit red wall takes
//! its red, ground under a roof darkens, a frame without them draws as
//! before, and each GPU device here draws them as the CPU raster does;
//! traced on the device, they light it as traced on the CPU.

mod devices;

use std::sync::Arc;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Mat4, Quat, Vec3, vec3};
use viso_render::scene3d::{
    BakeScene, Camera, ProbeGrid, ProbeLight, Probes, SceneFrame, SceneMesh, Shadows, Shape,
    TracedWorld, instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 96;
const SLOT: SceneSlot = SceneSlot(0);

/// A box, its centre and half extents, and its color.
type Block = ([f32; 3], [f32; 3], [f32; 3]);

/// The ground, a red wall standing on it at `-x` and a white roof over the
/// ground at `+x`.
const BLOCKS: [Block; 3] = [
    ([0.0, -0.5, 0.0], [6.0, 0.5, 6.0], [0.8, 0.8, 0.8]),
    ([-1.4, 1.0, 0.0], [0.1, 1.0, 2.5], [0.9, 0.05, 0.05]),
    ([1.8, 0.8, 0.0], [1.2, 0.05, 1.2], [0.8, 0.8, 0.8]),
];

fn frame(sun: bool) -> SceneFrame {
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 1.5, 6.0),
        target: vec3(0.0, 0.3, 0.0),
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    f.lighting.direction = vec3(1.0, 1.4, 0.4);
    f.lighting.shadows = Shadows::NONE;
    if !sun {
        f.lighting.intensity = 0.0;
    }
    for (at, half, c) in BLOCKS {
        f.push(
            Shape::Cube,
            instance(
                Vec3::new(at[0], at[1], at[2]),
                Quat::IDENTITY,
                Vec3::new(half[0], half[1], half[2]),
                LinearStraight::new(c[0], c[1], c[2], 1.0),
            ),
        );
    }
    f
}

/// The blocks' world.
fn world() -> BakeScene {
    let (vertices, indices) = Shape::Cube.geometry();
    let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
    let cube = SceneMesh::new(vertices, &[], &indices);
    BakeScene::tinted(BLOCKS.iter().map(|(at, half, c)| {
        let place = Mat4::from_translation(Vec3::new(at[0], at[1], at[2]))
            .mul(&Mat4::from_scale(Vec3::new(half[0], half[1], half[2])));
        (&cube, place, *c)
    }))
}

fn probes() -> Probes {
    let mut probes = Probes::new([12, 4, 12], 0.5, 1);
    probes.follow([0.0, 0.75, 0.0]);
    probes
}

/// The frame's probes, settled over its blocks.
fn settled(f: &SceneFrame) -> Probes {
    let world = world();
    let mut probes = probes();
    let light = ProbeLight::of(&f.lighting, &f.lighting.sky_environment());
    while probes.trace(&world, &light, 4096) > 0 {}
    probes
}

/// The sunlit frame drawn on `gpu` frame after frame as its probes are
/// traced on it, a batch of `budget` a frame, until they settle; the last
/// frame, and how many frames.
fn traced_on<B: Device>(gpu: &mut B, budget: usize) -> (Vec<u8>, usize) {
    let world = Arc::new(TracedWorld::new(&world()).expect("a world"));
    let mut probes = probes();
    let lighting = frame(true).lighting;
    let light = ProbeLight::of(&lighting, &lighting.sky_environment());
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "probed",
    });
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
    };
    for frames in 1.. {
        let traced = probes.trace_on_device(&world, &light, budget);
        let mut f = frame(true);
        f.probes = Some(probes.grid());
        r.swap_scene(SLOT, &mut f);
        r.upload(
            gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot: SLOT,
                revision: frames as u64,
                mask: None,
            })],
        );
        r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
        if traced == 0 {
            return (gpu.read(target), frames);
        }
    }
    unreachable!()
}

/// The frame drawn on `gpu`, with its probes where `probed`.
fn drawn<B: Device>(gpu: &mut B, sun: bool, grid: Option<&Arc<ProbeGrid>>) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "probed",
    });
    let mut f = frame(sun);
    f.probes = grid.cloned();
    r.swap_scene(SLOT, &mut f);
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
    };
    r.upload(
        gpu,
        &[Primitive::Scene(SceneDraw {
            rect,
            slot: SLOT,
            revision: 1,
            mask: None,
        })],
    );
    r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    gpu.read(target)
}

/// The red, green and blue at `(x, y)` of BGRA bytes.
fn at(px: &[u8], x: u32, y: u32) -> [i32; 3] {
    let i = ((y * W + x) * 4) as usize;
    [i32::from(px[i + 2]), i32::from(px[i + 1]), i32::from(px[i])]
}

/// The pixels of `x` across where `changed` holds of white ground in
/// `plain` against `probed`.
fn white_where(
    plain: &[u8],
    probed: &[u8],
    changed: impl Fn([i32; 3], [i32; 3]) -> bool,
) -> Vec<u32> {
    let mut out = Vec::new();
    for y in 0..H {
        for x in 0..W {
            let (a, b) = (at(plain, x, y), at(probed, x, y));
            if a[0] >= 40 && (a[0] - a[1]).abs() <= 3 && changed(a, b) {
                out.push(x);
            }
        }
    }
    out
}

fn mean(v: &[u32]) -> u32 {
    v.iter().sum::<u32>() / v.len().max(1) as u32
}

#[test]
fn probes_bleed_a_lit_wall_onto_the_ground_and_darken_under_a_roof() {
    // In the sun the red wall reddens the ground by it: red up, green and
    // blue down alike.
    let mut probes = settled(&frame(true));
    let grid = probes.grid();
    let plain = drawn(&mut CpuRaster::new(), true, None);
    let probed = drawn(&mut CpuRaster::new(), true, Some(&grid));
    let white = white_where(&plain, &probed, |_, _| true);
    assert!(white.len() > 1000, "{} white pixels", white.len());
    // How much redder the ground turned at a world point: by the wall's
    // sunlit face, and as far out from it on the other side of the scene.
    let f = frame(true);
    let view = f.camera.view_proj(W as f32 / H as f32);
    let reddening = |x: f32, z: f32| {
        let c = view.transform_vec4(viso_math::Vec4::new(x, 0.0, z, 1.0));
        let (px, py) = (
            ((c.x / c.w * 0.5 + 0.5) * W as f32) as u32,
            ((0.5 - c.y / c.w * 0.5) * H as f32) as u32,
        );
        let (a, b) = (at(&plain, px, py), at(&probed, px, py));
        (b[0] - b[1]) - (a[0] - a[1])
    };
    let (near, far) = (reddening(-0.9, 0.5), reddening(2.4, 1.6));
    assert!(
        near > 24 && near > far * 2,
        "{near} by the wall, {far} away"
    );
    // The same grid until the probes change; a frame without them draws
    // as before.
    assert!(Arc::ptr_eq(&grid, &probes.grid()));
    assert_eq!(drawn(&mut CpuRaster::new(), true, None), plain);
    // Under the sky alone the roof shuts out most of it, the wall some.
    let grid = settled(&frame(false)).grid();
    let plain = drawn(&mut CpuRaster::new(), false, None);
    let probed = drawn(&mut CpuRaster::new(), false, Some(&grid));
    let mut darker = Vec::new();
    for y in 0..H {
        for x in 0..W {
            let (a, b) = (at(&plain, x, y), at(&probed, x, y));
            if b.iter().sum::<i32>() + 30 < a.iter().sum::<i32>() {
                darker.push(x);
            }
        }
    }
    assert!(darker.len() > 40, "{} darkened", darker.len());
    assert!(
        mean(&darker) > W / 2,
        "under the roof, at +x: {}",
        mean(&darker)
    );
}

struct Probed(Arc<ProbeGrid>);

impl Draw for Probed {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        drawn(gpu, true, Some(&self.0))
    }
}

#[test]
fn probes_draw_alike_on_every_device_here() {
    let grid = settled(&frame(true)).grid();
    let cpu = Probed(Arc::clone(&grid)).draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Probed(grid)) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

#[test]
fn probes_traced_on_the_device_light_it_as_on_the_cpu() {
    let on_cpu = drawn(
        &mut CpuRaster::new(),
        true,
        Some(&settled(&frame(true)).grid()),
    );
    let (on_device, frames) = traced_on(&mut CpuRaster::new(), 4096);
    // Twelve traces a probe, a batch a frame, and one more frame.
    assert_eq!(frames, 13);
    let off = differing(&on_cpu, &on_device, 4);
    assert!(off * 200 < (W * H) as usize, "{off} pixels differ");
    // And the probes' light is there.
    let plain = drawn(&mut CpuRaster::new(), true, None);
    let lit = differing(&plain, &on_device, 4);
    assert!(lit > 1500, "{lit} pixels lit by the probes");
    // In smaller batches, over more frames, to the same light.
    let (in_parts, frames) = traced_on(&mut CpuRaster::new(), 100);
    assert!(frames > 60, "{frames} frames");
    let off = differing(&on_device, &in_parts, 4);
    assert!(off * 200 < (W * H) as usize, "{off} pixels differ");
}

struct TracedOnDevice;

impl Draw for TracedOnDevice {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        traced_on(gpu, 4096).0
    }
}

#[test]
fn probes_trace_alike_on_every_device_here() {
    let cpu = TracedOnDevice.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&TracedOnDevice) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
