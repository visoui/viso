//! A view through an off-centre frustum ([`Projection::Fov`]), as each eye
//! of a headset sees: a symmetric one draws as the plain perspective does,
//! and an off-centre one as its part of a wider view, shadows and all; both
//! eyes of a frame drawn at once into an array's layers
//! ([`Renderer::render_views_to_texture`]) as each drawn alone; on the CPU
//! raster and each GPU device here.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{Camera, Projection, SceneFrame, Shape, Sky, instance};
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
    drawn_frame(gpu, frame(projection), size, TextureFormat::Bgra8UnormSrgb)
}

/// `f` drawn on `gpu` into a target of `format`, `size` large.
fn drawn_frame<B: Device>(
    gpu: &mut B,
    mut f: SceneFrame,
    size: [u32; 2],
    format: TextureFormat,
) -> Vec<u8> {
    let [w, h] = size;
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, format);
    r.set_surface_size([w as f32, h as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: w,
        height: h,
        format,
        render_target: true,
        label: "eye",
    });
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

/// A headset's eyes, set wide apart to tell them apart: side by side about
/// the frame's camera, looking its way, each through a frustum wider on its
/// outer side.
fn eyes() -> [Camera; 2] {
    let centre = frame(Projection::Perspective { fov_y: FOV_Y }).camera;
    let forward = (centre.target - centre.eye).normalize();
    let across = forward.cross(centre.up).normalize() * 0.15;
    let eye = |side: f32, projection| Camera {
        eye: centre.eye + across * side,
        target: centre.target + across * side,
        projection,
        ..centre
    };
    let (outer, inner, half) = (0.55, 0.4, FOV_Y * 0.5);
    [
        eye(
            -1.0,
            Projection::Fov {
                left: -outer,
                right: inner,
                down: -half,
                up: half,
            },
        ),
        eye(
            1.0,
            Projection::Fov {
                left: -inner,
                right: outer,
                down: -half,
                up: half,
            },
        ),
    ]
}

/// The frame both eyes see, a sky over it.
fn stereo_frame() -> SceneFrame {
    let [left, right] = eyes();
    let mut f = frame(left.projection);
    f.camera = left;
    f.stereo = Some(right);
    f.sky = Some(Sky::default());
    // Screen-space occlusion reads each eye's depth once drawn.
    f.lighting.occlusion.strength = 0.0;
    f
}

/// `f`'s eyes drawn at once on `gpu` into the layers of an array, each
/// layer read; `None` where the device or the renderer would not.
fn at_once<B: Device>(gpu: &mut B, f: SceneFrame) -> Option<[Vec<u8>; 2]> {
    at_once_in(gpu, f, TextureFormat::Bgra8UnormSrgb)
}

/// [`at_once`] into an array of `format`.
fn at_once_in<B: Device>(
    gpu: &mut B,
    mut f: SceneFrame,
    format: TextureFormat,
) -> Option<[Vec<u8>; 2]> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, format);
    // Read once the renderer has made its resources: a GLES device knows
    // its extensions once its context opens.
    if !gpu.caps().multiview {
        return None;
    }
    r.set_surface_size([W as f32, H as f32], 1.0);
    let array = gpu.create_texture_array(
        &TextureDesc {
            width: W,
            height: H,
            format,
            render_target: true,
            label: "eyes",
        },
        2,
    );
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
    if !r.render_views_to_texture(gpu, array, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]) {
        return None;
    }
    Some([0, 1].map(|k| {
        let layer = gpu.texture_layer(array, k);
        gpu.read(layer)
    }))
}

/// Each eye of the stereo frame drawn alone, into a target of `format`.
fn one_at_a_time<B: Device>(gpu: &mut B, format: TextureFormat) -> [Vec<u8>; 2] {
    eyes().map(|eye| {
        let mut f = stereo_frame();
        f.camera = eye;
        f.stereo = None;
        drawn_frame(gpu, f, [W, H], format)
    })
}

#[test]
fn both_eyes_drawn_at_once_are_each_drawn_alone() {
    let cpu = &mut CpuRaster::new();
    let both = at_once(cpu, stereo_frame()).expect("the CPU raster draws two views a pass");
    let alone = one_at_a_time(cpu, TextureFormat::Bgra8UnormSrgb);
    // The eyes see apart.
    assert!(differing(&both[0], &both[1], 8) * 10 > (W * H) as usize);
    for k in 0..2 {
        let off = differing(&both[k], &alone[k], 3);
        assert!(off * 100 < (W * H) as usize, "eye {k}: {off} pixels apart");
    }
    for (name, px) in on_devices(&BothEyes(TextureFormat::Bgra8UnormSrgb)) {
        let n = px.len() / 2;
        for k in 0..2 {
            let off = differing(&both[k], &px[k * n..(k + 1) * n], 4);
            assert!(
                off * 100 < (W * H) as usize,
                "eye {k}: {off} pixels differ between the CPU and {name}"
            );
        }
    }
}

#[test]
fn both_eyes_draw_at_once_into_an_array_of_the_surfaces_format() {
    let cpu = &mut CpuRaster::new();
    let bgra = at_once(cpu, stereo_frame()).expect("into the scene's own format");
    let rgba = at_once_in(cpu, stereo_frame(), TextureFormat::Rgba8UnormSrgb)
        .expect("into an RGBA swapchain's format");
    // The CPU raster reads back BGRA whatever the format.
    for k in 0..2 {
        assert_eq!(differing(&bgra[k], &rgba[k], 1), 0, "eye {k}");
    }
    // A device reads back the format's own order.
    let rgba = rgba.map(|px| {
        px.chunks(4)
            .flat_map(|p| [p[2], p[1], p[0], p[3]])
            .collect::<Vec<u8>>()
    });
    for (name, px) in on_devices(&BothEyes(TextureFormat::Rgba8UnormSrgb)) {
        let n = px.len() / 2;
        for k in 0..2 {
            let off = differing(&rgba[k], &px[k * n..(k + 1) * n], 4);
            assert!(
                off * 100 < (W * H) as usize,
                "eye {k}: {off} pixels differ between the CPU and {name}"
            );
        }
    }
}

#[test]
fn a_frame_reading_its_view_is_drawn_an_eye_at_a_time() {
    let mut f = stereo_frame();
    f.post.bloom = 0.5;
    assert!(at_once(&mut CpuRaster::new(), f).is_none());
}

/// The stereo frame's eyes on a device, into an array of the format: at
/// once where it draws two views a pass, else one at a time, the second's
/// rows after the first's.
struct BothEyes(TextureFormat);

impl Draw for BothEyes {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let eyes = match at_once_in(gpu, stereo_frame(), self.0) {
            Some(eyes) => eyes,
            None => {
                assert!(
                    !gpu.caps().multiview,
                    "a device drawing two views a pass would not"
                );
                one_at_a_time(gpu, self.0)
            }
        };
        eyes.concat()
    }
}
