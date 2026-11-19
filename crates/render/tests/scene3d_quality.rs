//! A frame rendered at a share of its pixels is drawn up over its rect:
//! the same scene, softer at its edges; all of them by default; and each
//! GPU device here draws a scaled frame as the CPU raster does.

#![cfg(not(target_arch = "wasm32"))]

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{Camera, Material, Post, SceneFrame, Shape, instance};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// A few shapes on a ground at rendering scale `scale`.
fn drawn<B: Device>(gpu: &mut B, scale: f32) -> Vec<u8> {
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "scaled",
    });
    let clay = r.create_scene_material(
        gpu,
        &Material {
            base_color: LinearStraight::new(0.7, 0.6, 0.5, 1.0),
            metallic: 0.0,
            roughness: 0.7,
            ..Material::default()
        },
    );
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 3.0, 7.0),
        target: vec3(0.0, 0.5, 0.0),
        ..Camera::default()
    };
    f.post = Post::NONE;
    f.render_scale = scale;
    let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
    f.push_with(
        Shape::Plane,
        clay,
        instance(Vec3::ZERO, Quat::IDENTITY, vec3(10.0, 1.0, 10.0), white),
    );
    for (k, shape) in [Shape::Cube, Shape::Sphere, Shape::Cone]
        .into_iter()
        .enumerate()
    {
        f.push_with(
            shape,
            clay,
            instance(
                vec3(k as f32 * 2.2 - 2.2, 1.0, 0.0),
                Quat::IDENTITY,
                Vec3::ONE * 0.8,
                LinearStraight::new(0.9, 0.3 + 0.3 * k as f32, 0.2, 1.0),
            ),
        );
    }
    r.swap_scene(SLOT, &mut f);
    r.upload(
        gpu,
        &[Primitive::Scene(SceneDraw {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                w: W as f32,
                h: H as f32,
            },
            slot: SLOT,
            revision: 1,
            mask: None,
        })],
    );
    r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    gpu.read(target)
}

#[test]
fn a_scaled_frame_is_the_same_scene_drawn_up() {
    let full = drawn(&mut CpuRaster::new(), 1.0);
    assert_eq!(
        drawn(&mut CpuRaster::new(), 0.0),
        full,
        "all of them by default"
    );
    let half = drawn(&mut CpuRaster::new(), 0.5);
    assert_ne!(half, full);
    // Apart at the edges alone.
    let off = differing(&half, &full, 40);
    assert!(off * 8 < (W * H) as usize, "{off}");
    // Never below a quarter.
    assert_eq!(
        drawn(&mut CpuRaster::new(), 0.01),
        drawn(&mut CpuRaster::new(), 0.25)
    );
}

struct Scaled;

impl Draw for Scaled {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        drawn(gpu, 0.6)
    }
}

#[test]
fn scaled_frames_draw_alike_on_every_device_here() {
    let cpu = Scaled.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Scaled) {
        let off = differing(&cpu, &px, 6);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
