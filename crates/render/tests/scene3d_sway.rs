//! The wind sways a tree's crown along it while its foot stays, and not at
//! all when it is still; cloth sways from where it hangs; and each GPU
//! device here draws them as the CPU raster does.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{Camera, Material, SceneFrame, Shadows, Shape, Sway, Wind, instance};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// A dark `shape` in `material` before a light background, standing up
/// (cone) or hanging facing the eye (plane), in `wind`; drawn on `gpu`.
fn drawn<B: Device>(gpu: &mut B, shape: Shape, material: &Material, wind: Wind) -> Vec<u8> {
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "swayed",
    });
    let m = r.create_scene_material(gpu, material);
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 0.0, 5.0),
        target: vec3(0.0, 0.0, 0.0),
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.9, 0.9, 0.9, 1.0);
    f.lighting.sky = [0.1; 3];
    f.lighting.ground = [0.05; 3];
    f.lighting.direction = vec3(0.3, 1.0, 0.6);
    f.lighting.shadows = Shadows::NONE;
    f.wind = wind;
    let (turn, size) = match shape {
        Shape::Plane => (
            Quat::from_axis_angle(vec3(1.0, 0.0, 0.0), core::f32::consts::FRAC_PI_2),
            Vec3::new(1.0, 1.0, 1.0),
        ),
        _ => (Quat::IDENTITY, Vec3::new(0.5, 1.0, 0.5)),
    };
    f.push_with(
        shape,
        m,
        instance(
            Vec3::ZERO,
            turn,
            size,
            LinearStraight::new(0.1, 0.3, 0.1, 1.0),
        ),
    );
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

/// The mean column of the dark pixels of BGRA bytes `px` in rows `ys`.
fn middle(px: &[u8], ys: std::ops::Range<u32>) -> f32 {
    let (mut sum, mut n) = (0.0f32, 0.0f32);
    for y in ys {
        for x in 0..W {
            if px[((y * W + x) * 4 + 1) as usize] < 128 {
                sum += x as f32;
                n += 1.0;
            }
        }
    }
    sum / n.max(1.0)
}

fn swaying(sway: Sway) -> Material {
    Material {
        sway: Some(sway),
        ..Material::default()
    }
}

/// A crown that bends far, to be seen at this size.
fn crown() -> Sway {
    Sway {
        bend: 0.4,
        ..Sway::tree(1.0)
    }
}

const GALE: Wind = Wind {
    direction: [1.0, 0.0],
    strength: 1.0,
    ..Wind::BREEZE
};

#[test]
fn the_wind_sways_a_crown_along_it_and_its_foot_stays() {
    let cone = |m: &Material, w: Wind| drawn(&mut CpuRaster::new(), Shape::Cone, m, w);
    let still = cone(&Material::default(), GALE);
    let blown = cone(&swayed_crown(), GALE);
    // Its top half leans along the wind, to the right.
    let (a, b) = (middle(&still, 6..H / 2 - 4), middle(&blown, 6..H / 2 - 4));
    assert!(
        b > a + 2.0,
        "the crown's middle: {a} unswayed, {b} in the wind"
    );
    // Its foot hardly moves.
    let foot = H / 2 + 10..H / 2 + 14;
    let (c, d) = (middle(&still, foot.clone()), middle(&blown, foot));
    assert!(
        d - c < (b - a) * 0.3,
        "its foot's middle: {c} unswayed, {d} in the wind"
    );
    // A still wind sways nothing: it is drawn as it stands.
    let calm = cone(&swayed_crown(), Wind::STILL);
    assert_eq!(
        differing(&cone(&Material::default(), Wind::STILL), &calm, 0),
        0
    );
    // And it swings as the gusts pass.
    let later = cone(&swayed_crown(), Wind { time: 0.9, ..GALE });
    assert!(differing(&blown, &later, 8) > 4);
}

fn swayed_crown() -> Material {
    swaying(crown())
}

/// How many pixels of columns `xs` differ by more than `by` in a channel.
fn moved_across(a: &[u8], b: &[u8], xs: std::ops::Range<u32>, by: u8) -> usize {
    (0..H)
        .flat_map(|y| xs.clone().map(move |x| ((y * W + x) * 4) as usize))
        .filter(|&i| (0..4).any(|c| a[i + c].abs_diff(b[i + c]) > by))
        .count()
}

/// A wind blowing to the left, away from where a plane hangs (its right
/// edge, where its texture coordinates' `v` is `0`).
const LEFTWARD: Wind = Wind {
    direction: [-1.0, 0.0],
    ..GALE
};

#[test]
fn cloth_sways_from_where_it_hangs() {
    let plane = |m: &Material| drawn(&mut CpuRaster::new(), Shape::Plane, m, LEFTWARD);
    let still = plane(&Material::default());
    let blown = plane(&swaying(Sway::cloth(2.0)));
    // It streams away from its right edge, which stays.
    let (a, b) = (middle(&still, 0..H), middle(&blown, 0..H));
    assert!(b < a - 2.0, "its middle: {a} unswayed, {b} in the wind");
    let (held, free) = (
        moved_across(&still, &blown, W / 2 + 12..W / 2 + 18, 8),
        moved_across(&still, &blown, W / 2 - 24..W / 2 - 12, 8),
    );
    assert!(
        held < 4 && free > 20,
        "{held} pixels moved where it hangs, {free} at its free edge"
    );
}

struct Swayed;

impl Draw for Swayed {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut px = drawn(gpu, Shape::Cone, &swayed_crown(), GALE);
        px.extend(drawn(
            gpu,
            Shape::Plane,
            &swaying(Sway::cloth(2.0)),
            LEFTWARD,
        ));
        px
    }
}

#[test]
fn swaying_draws_alike_on_every_device_here() {
    let cpu = Swayed.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Swayed) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (2 * W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
