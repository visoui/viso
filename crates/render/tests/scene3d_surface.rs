//! A sheen glows where the light grazes a ball, at its rim, more than
//! where it faces it; parallax moves a pit's floor toward the eye as it
//! looks in from the side or from above, and not at all straight on; and
//! each GPU device here draws both as the CPU raster does.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::model::{ImageKind, ModelImage};
use viso_render::scene3d::{Camera, Material, MaterialMaps, SceneFrame, Shadows, Shape, instance};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// `shape` in `material` with `maps`, before a dark sky, the sun from
/// `sun`, seen from `eye`; a plane stands facing `+z`; drawn on `gpu`.
fn drawn<B: Device>(
    gpu: &mut B,
    shape: Shape,
    material: &Material,
    maps: &MaterialMaps,
    eye: Vec3,
    sun: Vec3,
) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "surface",
    });
    let m = r
        .create_scene_material_mapped(gpu, material, maps)
        .expect("it uploads");
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye,
        target: Vec3::ZERO,
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    f.lighting.sky = [0.05, 0.06, 0.08];
    f.lighting.ground = [0.02; 3];
    f.lighting.direction = sun;
    f.lighting.shadows = Shadows::NONE;
    let (turn, size) = match shape {
        Shape::Plane => (
            Quat::from_axis_angle(vec3(1.0, 0.0, 0.0), core::f32::consts::FRAC_PI_2),
            Vec3::new(1.6, 1.0, 1.6),
        ),
        _ => (Quat::IDENTITY, Vec3::new(1.2, 1.2, 1.2)),
    };
    f.push_with(
        shape,
        m,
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

/// Green at `x`, `y` of BGRA bytes `px`.
fn green(px: &[u8], x: u32, y: u32) -> u8 {
    px[((y * W + x) * 4 + 1) as usize]
}

/// A dark velvet, sheened or not.
fn velvet(sheen: f32) -> Material {
    Material {
        base_color: LinearStraight::new(0.05, 0.05, 0.08, 1.0),
        roughness: 1.0,
        specular: 0.0,
        sheen: [sheen; 3],
        sheen_roughness: 0.4,
        ..Material::default()
    }
}

#[test]
fn a_sheen_glows_where_the_light_grazes() {
    let ball = |m: &Material| {
        drawn(
            &mut CpuRaster::new(),
            Shape::Sphere,
            m,
            &MaterialMaps::default(),
            vec3(0.0, 0.0, 4.0),
            vec3(0.2, 0.3, 1.0),
        )
    };
    let (plain, sheened) = (ball(&velvet(0.0)), ball(&velvet(0.8)));
    // Along the middle row, from the centre out to the rim.
    let row = H / 2;
    let rim = (W / 2..W)
        .rev()
        .find(|&x| green(&plain, x, row) > 0)
        .expect("the ball's edge");
    let gain = |x: u32| i32::from(green(&sheened, x, row)) - i32::from(green(&plain, x, row));
    let (centre, edge) = (gain(W / 2), gain(rim - 1));
    assert!(
        edge > centre + 10 && edge > 15,
        "the sheen adds {centre} at the centre, {edge} at the rim (x {rim})"
    );
}

/// A square of 64 texels: white with a dark mark in the middle, its height
/// a pit under the middle half.
fn pit() -> MaterialMaps {
    let n = 64u32;
    let mut color = Vec::new();
    let mut normal = Vec::new();
    for y in 0..n {
        for x in 0..n {
            let within = |r: u32| x.abs_diff(n / 2) < r && y.abs_diff(n / 2) < r;
            color.extend(if within(8) {
                [20, 20, 20, 255]
            } else {
                [230, 230, 230, 255]
            });
            normal.extend([128, 128, 255, if within(16) { 0 } else { 255 }]);
        }
    }
    MaterialMaps {
        color: Some(ModelImage::mipped(n, n, color, ImageKind::Color)),
        normal: Some(ModelImage::mipped(n, n, normal, ImageKind::Normal)),
        ..MaterialMaps::default()
    }
}

/// The mean column and row of the dark pixels of `px` on the lit plane.
fn mark(px: &[u8]) -> (f32, f32) {
    let (mut sx, mut sy, mut n) = (0.0, 0.0, 0.0);
    for y in 0..H {
        for x in 0..W {
            let g = green(px, x, y);
            if g > 4 && g < 60 {
                sx += x as f32;
                sy += y as f32;
                n += 1.0;
            }
        }
    }
    assert!(n > 10.0, "{n} dark pixels");
    (sx / n, sy / n)
}

fn deep(parallax: f32) -> Material {
    Material {
        parallax,
        roughness: 1.0,
        ..Material::default()
    }
}

#[test]
fn parallax_moves_a_pits_floor_toward_the_eye() {
    let seen = |eye: Vec3, parallax: f32| {
        mark(&drawn(
            &mut CpuRaster::new(),
            Shape::Plane,
            &deep(parallax),
            &pit(),
            eye,
            vec3(0.0, 0.2, 1.0),
        ))
    };
    // From the right, the floor shows to the right of where it lies flat;
    // from above, higher.
    let right = vec3(2.5, 0.0, 4.0);
    let ((flat_x, _), (deep_x, _)) = (seen(right, 0.0), seen(right, 0.25));
    assert!(deep_x > flat_x + 2.0, "column {flat_x} flat, {deep_x} deep");
    let above = vec3(0.0, 2.5, 4.0);
    let ((_, flat_y), (_, deep_y)) = (seen(above, 0.0), seen(above, 0.25));
    assert!(deep_y < flat_y - 2.0, "row {flat_y} flat, {deep_y} deep");
    // Straight on, it lies where it is.
    let ahead = vec3(0.0, 0.0, 4.0);
    let ((ax, ay), (bx, by)) = (seen(ahead, 0.0), seen(ahead, 0.25));
    assert!(
        (ax - bx).abs() < 0.6 && (ay - by).abs() < 0.6,
        "({ax}, {ay}) flat, ({bx}, {by}) deep"
    );
}

struct Surfaces;

impl Draw for Surfaces {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut px = drawn(
            gpu,
            Shape::Sphere,
            &velvet(0.8),
            &MaterialMaps::default(),
            vec3(0.0, 0.0, 4.0),
            vec3(0.2, 0.3, 1.0),
        );
        px.extend(drawn(
            gpu,
            Shape::Plane,
            &deep(0.25),
            &pit(),
            vec3(2.5, 1.5, 4.0),
            vec3(0.0, 0.2, 1.0),
        ));
        px
    }
}

#[test]
fn sheen_and_parallax_draw_alike_on_every_device_here() {
    let cpu = Surfaces.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Surfaces) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (2 * W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
