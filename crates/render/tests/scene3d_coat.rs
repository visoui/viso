//! A clear coat lays a sharp highlight over a rough base; flakes under it
//! glint where a pixel holds them and smooth out where it holds many; and
//! each GPU device here draws car paint as the CPU raster does.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{Camera, Material, SceneFrame, Shadows, Shape, instance};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// `shape` in `material` before a dark sky, the sun behind the eye and
/// above, drawn on `gpu`.
fn drawn<B: Device>(gpu: &mut B, shape: Shape, material: &Material) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "coated",
    });
    let paint = r.create_scene_material(gpu, material);
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 0.0, 4.0),
        target: vec3(0.0, 0.0, 0.0),
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    f.lighting.sky = [0.05, 0.06, 0.08];
    f.lighting.ground = [0.02; 3];
    f.lighting.direction = vec3(0.3, 0.4, 1.0);
    f.lighting.shadows = Shadows::NONE;
    let (turn, size) = match shape {
        // A square facing the eye.
        Shape::Plane => (
            Quat::from_axis_angle(vec3(1.0, 0.0, 0.0), core::f32::consts::FRAC_PI_2),
            Vec3::new(1.6, 1.0, 1.6),
        ),
        _ => (Quat::IDENTITY, Vec3::new(1.2, 1.2, 1.2)),
    };
    f.push_with(
        shape,
        paint,
        instance(
            Vec3::ZERO,
            turn,
            size,
            LinearStraight::new(1.0, 1.0, 1.0, 1.0),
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

/// The brightest green of BGRA bytes `px`.
fn brightest(px: &[u8]) -> u8 {
    px.chunks(4).map(|p| p[1]).max().unwrap_or(0)
}

/// How far each pixel over the middle of the view strays from its
/// neighbour to the right, its channels summed: fine detail, not the
/// highlight's slow rise and fall.
fn grain(px: &[u8]) -> f32 {
    let at = |x: u32, y: u32| {
        let i = ((y * W + x) * 4) as usize;
        f32::from(px[i]) + f32::from(px[i + 1]) + f32::from(px[i + 2])
    };
    let (xs, ys) = (W / 2 - 16..W / 2 + 16, H / 2 - 12..H / 2 + 12);
    let n = (xs.len() * ys.len()) as f32;
    ys.flat_map(|y| xs.clone().map(move |x| (at(x, y) - at(x + 1, y)).abs()))
        .sum::<f32>()
        / n
}

fn rough_red() -> Material {
    Material {
        base_color: LinearStraight::new(0.6, 0.04, 0.03, 1.0),
        roughness: 0.9,
        ..Material::default()
    }
}

#[test]
fn a_clear_coat_lays_a_sharp_highlight_over_a_rough_base() {
    let plain = drawn(&mut CpuRaster::new(), Shape::Sphere, &rough_red());
    let coated = drawn(
        &mut CpuRaster::new(),
        Shape::Sphere,
        &Material {
            clearcoat: 1.0,
            ..rough_red()
        },
    );
    // The red base has no highlight of its own to speak of; the coat's is
    // white and bright, and small.
    let (a, b) = (brightest(&plain), brightest(&coated));
    assert!(b > a + 60, "the brightest green: {a} plain, {b} coated");
    let lit = differing(&plain, &coated, 40);
    assert!(
        (4..300).contains(&lit),
        "{lit} pixels the coat's highlight brightens"
    );
    // A rough coat spreads the same light wider and dimmer.
    let dull = drawn(
        &mut CpuRaster::new(),
        Shape::Sphere,
        &Material {
            clearcoat: 1.0,
            clearcoat_roughness: 0.5,
            ..rough_red()
        },
    );
    assert!(brightest(&dull) + 30 < b);
}

fn flaked(density: f32) -> Material {
    Material {
        flakes: 0.8,
        flake_density: density,
        ..Material::car_paint([0.05, 0.12, 0.5])
    }
}

#[test]
fn flakes_glint_where_a_pixel_holds_them_and_smooth_out_where_it_holds_many() {
    let even = grain(&drawn(
        &mut CpuRaster::new(),
        Shape::Plane,
        &Material {
            flakes: 0.0,
            ..flaked(12.0)
        },
    ));
    let near = grain(&drawn(&mut CpuRaster::new(), Shape::Plane, &flaked(12.0)));
    let far = grain(&drawn(&mut CpuRaster::new(), Shape::Plane, &flaked(4096.0)));
    assert!(near > even + 8.0, "grain: {even} even, {near} flaked");
    assert!(far < even + 1.5, "grain: {even} even, {far} fine flakes");
}

struct Painted;

impl Draw for Painted {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut px = drawn(gpu, Shape::Sphere, &Material::car_paint([0.5, 0.05, 0.03]));
        px.extend(drawn(gpu, Shape::Plane, &flaked(12.0)));
        px
    }
}

#[test]
fn car_paint_draws_alike_on_every_device_here() {
    let cpu = Painted.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Painted) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (2 * W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
