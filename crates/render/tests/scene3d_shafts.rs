//! The light shafts gather the sun the fog scatters toward the eye where
//! the shadow cascades hold the air in the light: under a roof the air
//! stays dark, beside it it glows; without the fog they gather nothing;
//! and each GPU device here draws them as the CPU raster does.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{Camera, LightShafts, Post, SceneFrame, Shape, instance};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// Ground, and a roof over the half of it at `-x`, under a high sun, in a
/// black fog.
fn frame(shafts: LightShafts, fog: f32) -> SceneFrame {
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 0.5, 8.0),
        target: vec3(0.0, -0.5, 0.0),
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    f.lighting.direction = vec3(0.15, 1.0, 0.1);
    f.lighting.intensity = 2.0;
    f.lighting.fog = [0.0; 3];
    f.lighting.fog_density = fog;
    f.post = Post {
        shafts,
        ..Post::NONE
    };
    let blocks = [
        ([0.0, -1.5, 0.0], [20.0, 0.5, 20.0]),
        ([-8.0, 2.5, 0.0], [8.0, 0.1, 12.0]),
    ];
    for (at, half) in blocks {
        f.push(
            Shape::Cube,
            instance(
                Vec3::new(at[0], at[1], at[2]),
                Quat::IDENTITY,
                Vec3::new(half[0], half[1], half[2]),
                LinearStraight::new(0.5, 0.5, 0.5, 1.0),
            ),
        );
    }
    f
}

fn drawn<B: Device>(gpu: &mut B, mut f: SceneFrame) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "shafted",
    });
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

/// How much brighter `b` is than `a` over the columns `xs` of the rows
/// about the middle, summed over red, green and blue.
fn gained(a: &[u8], b: &[u8], xs: std::ops::Range<u32>) -> i64 {
    let mut sum = 0i64;
    for y in H / 2 - 4..H / 2 + 4 {
        for x in xs.clone() {
            let i = ((y * W + x) * 4) as usize;
            for c in 0..3 {
                sum += i64::from(b[i + c]) - i64::from(a[i + c]);
            }
        }
    }
    sum
}

const SHAFTS: LightShafts = LightShafts {
    steps: 32,
    ..LightShafts::HAZE
};

#[test]
fn shafts_light_the_air_the_sun_reaches_and_not_under_a_roof() {
    let plain = drawn(&mut CpuRaster::new(), frame(LightShafts::OFF, 0.06));
    let lit = drawn(&mut CpuRaster::new(), frame(SHAFTS, 0.06));
    let (under, beside) = (
        gained(&plain, &lit, 4..W / 2 - 12),
        gained(&plain, &lit, W / 2 + 12..W - 4),
    );
    assert!(beside > 20000, "beside the roof the air gained {beside}");
    assert!(
        under * 10 < beside,
        "{under} under the roof, {beside} beside"
    );
    // Without the fog the air holds no light to scatter.
    let clear = drawn(&mut CpuRaster::new(), frame(LightShafts::OFF, 0.0));
    let none = drawn(&mut CpuRaster::new(), frame(SHAFTS, 0.0));
    assert!(differing(&clear, &none, 2) == 0);
}

struct Shafted;

impl Draw for Shafted {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        drawn(gpu, frame(SHAFTS, 0.06))
    }
}

#[test]
fn shafts_draw_alike_on_every_device_here() {
    let cpu = Shafted.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Shafted) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
