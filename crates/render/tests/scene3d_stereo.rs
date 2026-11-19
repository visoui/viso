//! A view through an off-centre frustum ([`Projection::Fov`]), as each eye
//! of a headset sees: a symmetric one draws as the plain perspective does,
//! and an off-centre one as its part of a wider view, shadows and all; on
//! the CPU raster and each GPU device here.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{Camera, Projection, SceneFrame, Shape, instance};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 96;
const SLOT: SceneSlot = SceneSlot(0);
const FOV_Y: f32 = 0.9;

/// A ground and three boxes casting shadows, seen through `projection`.
fn frame(projection: Projection) -> SceneFrame {
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.5, 3.0, 6.0),
        target: vec3(0.5, 0.5, 0.0),
        projection,
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.1, 0.2, 0.4, 1.0);
    f.lighting.direction = vec3(-1.0, 1.5, 0.5);
    let white = LinearStraight::new(0.8, 0.8, 0.8, 1.0);
    f.push(
        Shape::Plane,
        instance(Vec3::ZERO, Quat::IDENTITY, Vec3::splat(8.0), white),
    );
    for (k, x) in [-1.5f32, 0.5, 2.5].into_iter().enumerate() {
        let tint = LinearStraight::new(0.9, 0.3 + 0.3 * k as f32, 0.2, 1.0);
        f.push(
            Shape::Cube,
            instance(
                vec3(x, 0.5, -0.5 * k as f32),
                Quat::IDENTITY,
                Vec3::ONE,
                tint,
            ),
        );
    }
    f
}

/// `projection`'s view `size` large, drawn on `gpu`.
fn drawn<B: Device>(gpu: &mut B, projection: Projection, size: [u32; 2]) -> Vec<u8> {
    let [w, h] = size;
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8UnormSrgb);
    r.set_surface_size([w as f32, h as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: w,
        height: h,
        format: TextureFormat::Bgra8UnormSrgb,
        render_target: true,
        label: "eye",
    });
    let mut f = frame(projection);
    r.swap_scene(SLOT, &mut f);
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: w as f32,
        h: h as f32,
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
    r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [w as f32, h as f32]);
    gpu.read(target)
}

/// The right half of a picture `2W × H` large.
fn right_half(wide: &[u8]) -> Vec<u8> {
    let row = (2 * W * 4) as usize;
    wide.chunks(row)
        .flat_map(|r| r[row / 2..].iter().copied())
        .collect()
}

/// The right eye's frustum: from the wide view's centre to its right side.
fn right_eye() -> Projection {
    let t = (FOV_Y * 0.5).tan();
    Projection::Fov {
        left: 0.0,
        right: (t * 2.0 * W as f32 / H as f32).atan(),
        down: -FOV_Y * 0.5,
        up: FOV_Y * 0.5,
    }
}

#[test]
fn a_symmetric_fov_draws_as_the_plain_perspective() {
    let plain = drawn(
        &mut CpuRaster::new(),
        Projection::Perspective { fov_y: FOV_Y },
        [W, H],
    );
    let half = FOV_Y * 0.5;
    let fov = drawn(
        &mut CpuRaster::new(),
        Projection::Fov {
            left: -half,
            right: half,
            down: -half,
            up: half,
        },
        [W, H],
    );
    let off = differing(&plain, &fov, 1);
    assert!(off * 500 < (W * H) as usize, "{off} pixels apart");
}

#[test]
fn an_off_centre_eye_draws_its_part_of_the_wider_view() {
    let wide = drawn(
        &mut CpuRaster::new(),
        Projection::Perspective { fov_y: FOV_Y },
        [2 * W, H],
    );
    let part = right_half(&wide);
    let eye = drawn(&mut CpuRaster::new(), right_eye(), [W, H]);
    // Not the plain view of its own size.
    let plain = drawn(
        &mut CpuRaster::new(),
        Projection::Perspective { fov_y: FOV_Y },
        [W, H],
    );
    assert!(differing(&plain, &eye, 8) * 4 > (W * H) as usize);
    let off = differing(&part, &eye, 3);
    assert!(off * 100 < (W * H) as usize, "{off} pixels apart");
    for (name, px) in on_devices(&Eye) {
        let off = differing(&part, &px, 4);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU's part and {name}'s eye"
        );
    }
}

struct Eye;

impl Draw for Eye {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        drawn(gpu, right_eye(), [W, H])
    }
}
