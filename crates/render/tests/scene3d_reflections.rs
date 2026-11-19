//! The screen's reflections show on a mirror floor what stands on it, as
//! the fill before drew it, where the environment's reflection shows only
//! the dark sky; a rough floor keeps the environment's; and each GPU device
//! here draws them as the CPU raster does.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{
    Camera, Material, SceneFrame, ScreenReflections, Shadows, Shape, instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// A red box on a floor `roughness` rough, under a black sky, drawn
/// `fills` times on `gpu`.
fn drawn<B: Device>(
    gpu: &mut B,
    mirrors: ScreenReflections,
    roughness: f32,
    fills: u64,
) -> Vec<u8> {
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "mirrored",
    });
    let floor = r.create_scene_material(
        gpu,
        &Material {
            base_color: LinearStraight::new(0.9, 0.9, 0.9, 1.0),
            metallic: 1.0,
            roughness,
            ..Material::default()
        },
    );
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
    };
    for fill in 1..=fills {
        let mut f = SceneFrame::new();
        f.camera = Camera {
            eye: vec3(0.0, 1.2, 6.0),
            target: vec3(0.0, 0.4, 0.0),
            ..Camera::default()
        };
        f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
        f.lighting.sky = [0.0; 3];
        f.lighting.ground = [0.0; 3];
        f.lighting.direction = vec3(0.3, 1.0, 0.8);
        f.lighting.shadows = Shadows::NONE;
        f.lighting.screen_reflections = mirrors;
        f.push_with(
            Shape::Cube,
            floor,
            instance(
                Vec3::new(0.0, -0.5, 0.0),
                Quat::IDENTITY,
                Vec3::new(8.0, 0.5, 8.0),
                LinearStraight::new(1.0, 1.0, 1.0, 1.0),
            ),
        );
        f.push(
            Shape::Cube,
            instance(
                Vec3::new(0.0, 0.6, 0.0),
                Quat::IDENTITY,
                Vec3::new(0.6, 0.6, 0.6),
                LinearStraight::new(0.9, 0.05, 0.05, 1.0),
            ),
        );
        r.swap_scene(SLOT, &mut f);
        r.upload(
            gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot: SLOT,
                revision: fill,
                mask: None,
            })],
        );
        r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    }
    gpu.read(target)
}

/// The red over the floor below the box: the sum of red less green over
/// the lower rows of the middle columns.
fn red_below(px: &[u8]) -> i64 {
    let mut sum = 0i64;
    for y in H * 3 / 4..H - 2 {
        for x in W / 2 - 8..W / 2 + 8 {
            let i = ((y * W + x) * 4) as usize;
            sum += i64::from(px[i + 2]) - i64::from(px[i + 1]);
        }
    }
    sum
}

#[test]
fn a_mirror_floor_shows_the_box_on_it_and_a_rough_one_does_not() {
    let plain = drawn(&mut CpuRaster::new(), ScreenReflections::NONE, 0.05, 2);
    let mirrored = drawn(&mut CpuRaster::new(), ScreenReflections::ON, 0.05, 2);
    let (before, after) = (red_below(&plain), red_below(&mirrored));
    assert!(
        after > before + 4000,
        "red below the box: {before} plain, {after} mirrored"
    );
    // The first fill has no picture before it to look up.
    assert_eq!(
        drawn(&mut CpuRaster::new(), ScreenReflections::ON, 0.05, 1),
        drawn(&mut CpuRaster::new(), ScreenReflections::NONE, 0.05, 1)
    );
    // Past the roughness the environment's reflection stands alone.
    let rough = drawn(&mut CpuRaster::new(), ScreenReflections::NONE, 0.6, 2);
    let rough_on = drawn(&mut CpuRaster::new(), ScreenReflections::ON, 0.6, 2);
    assert_eq!(differing(&rough, &rough_on, 1), 0);
}

struct Mirrored;

impl Draw for Mirrored {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        drawn(gpu, ScreenReflections::ON, 0.05, 2)
    }
}

#[test]
fn reflections_draw_alike_on_every_device_here() {
    let cpu = Mirrored.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Mirrored) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
