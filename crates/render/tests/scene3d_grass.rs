//! Grass grows over its field where the field covers the ground, and not
//! elsewhere; it flowers where the field flowers; the wind bends it and
//! something standing in it pushes it down; and each GPU device here draws
//! it as the CPU raster does.

mod devices;

use std::sync::Arc;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{
    Camera, Grass, GrassField, Light, Outline, Post, SceneFrame, Shadows, Shape, Wind, instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// A field over `[-10, 10]` along both axes, half a unit a sample, its
/// grass on the `-x` side alone, flowering by `flowers`.
fn field(flowers: u8) -> Arc<GrassField> {
    let (columns, rows) = (41u32, 41u32);
    let cover = (0..rows)
        .flat_map(|_| (0..columns).map(|c| if c <= 20 { 255 } else { 0 }))
        .collect();
    Arc::new(GrassField {
        origin: [-10.0, -10.0],
        cell: 0.5,
        columns,
        rows,
        ground: Vec::new(),
        cover,
        flowers: vec![flowers; (columns * rows) as usize],
    })
}

/// Grass over [`field`], tall and sparse enough to draw quickly.
fn grass(flowers: u8) -> Grass {
    Grass {
        height: 0.5,
        width: 0.04,
        density: 36.0,
        reach: 14.0,
        ..Grass::new(field(flowers))
    }
}

/// A gray floor at height `0`, under `grass` if any, seen from `eye`.
fn frame(grass: Option<Grass>, eye: Vec3, wind: Wind) -> SceneFrame {
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye,
        target: vec3(0.0, 0.2, 0.0),
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    f.lighting.direction = vec3(0.3, 1.0, 0.4);
    f.lighting.sky = [0.3, 0.4, 0.6];
    f.lighting.ground = [0.1, 0.1, 0.1];
    f.lighting.shadows = Shadows::NONE;
    f.grass = grass;
    f.wind = wind;
    f.push(
        Shape::Cube,
        instance(
            Vec3::new(0.0, -0.5, 0.0),
            Quat::IDENTITY,
            Vec3::new(20.0, 0.5, 20.0),
            LinearStraight::new(0.4, 0.4, 0.4, 1.0),
        ),
    );
    f
}

/// `f` drawn on `gpu`.
fn drawn<B: Device>(gpu: &mut B, f: &SceneFrame) -> Vec<u8> {
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "grassed",
    });
    let mut frame = f.clone();
    r.swap_scene(SLOT, &mut frame);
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

/// How many pixels of columns `xs` and rows `ys` are greener than they are
/// red or blue, of BGRA bytes: grass, not the bluish gray floor.
fn green(px: &[u8], xs: std::ops::Range<u32>, ys: std::ops::Range<u32>) -> usize {
    let mut n = 0;
    for y in ys {
        for x in xs.clone() {
            let i = ((y * W + x) * 4) as usize;
            let (b, g, r) = (i32::from(px[i]), i32::from(px[i + 1]), i32::from(px[i + 2]));
            n += usize::from(g > r + 8 && g > b + 8);
        }
    }
    n
}

fn above() -> Vec3 {
    vec3(0.0, 2.0, 6.0)
}

#[test]
fn grass_grows_where_its_field_covers_the_ground_and_nowhere_else() {
    let bare = drawn(&mut CpuRaster::new(), &frame(None, above(), Wind::STILL));
    let grown = drawn(
        &mut CpuRaster::new(),
        &frame(Some(grass(0)), above(), Wind::STILL),
    );
    let rows = H / 2..H;
    let (left, right) = (2..W / 2 - 10, W / 2 + 10..W - 2);
    assert_eq!(green(&bare, 0..W, 0..H), 0);
    let area = ((W / 2 - 12) * (H / 2)) as usize;
    let (l, r) = (
        green(&grown, left, rows.clone()),
        green(&grown, right, rows),
    );
    assert!(l * 6 > area, "{l} of {area} pixels green where it grows");
    assert!(
        r * 50 < area,
        "{r} of {area} pixels green where it does not"
    );
}

/// How many pixels are a flower's cream: red over blue, bright.
fn cream(px: &[u8]) -> usize {
    px.chunks(4)
        .filter(|p| p[2] > 110 && i32::from(p[2]) > i32::from(p[0]) + 15)
        .count()
}

#[test]
fn grass_flowers_where_its_field_flowers() {
    let plain = drawn(
        &mut CpuRaster::new(),
        &frame(Some(grass(0)), above(), Wind::STILL),
    );
    let flowering = drawn(
        &mut CpuRaster::new(),
        &frame(Some(grass(60)), above(), Wind::STILL),
    );
    let (none, some) = (cream(&plain), cream(&flowering));
    assert!(
        none == 0 && some > 40,
        "{none} cream pixels plain, {some} flowering"
    );
}

#[test]
fn the_wind_sways_the_grass_and_something_standing_in_it_pushes_it_aside() {
    let low = vec3(0.0, 0.6, 4.0);
    let at =
        |grass: Grass, wind: Wind| drawn(&mut CpuRaster::new(), &frame(Some(grass), low, wind));
    let still = at(grass(0), Wind::STILL);
    let standing = green(&still, 0..W, 0..H);
    // The wind bends it, and moves it as its time goes on.
    let windy = Wind {
        strength: 1.0,
        ..Wind::BREEZE
    };
    let bent = at(grass(0), windy);
    let later = at(grass(0), Wind { time: 0.7, ..windy });
    let (moved, swayed) = (differing(&still, &bent, 8), differing(&bent, &later, 8));
    assert!(
        moved * 5 > standing && swayed * 10 > standing,
        "{standing} green pixels: {moved} bent by the wind, {swayed} swayed on"
    );
    // Something standing in the grass before the camera pushes the blades
    // about it aside, and no others.
    let mut trampled = grass(0);
    trampled.trample[0] = [-0.8, 0.0, 1.0, 0.8];
    let pushed = at(trampled, Wind::STILL);
    let mut about = 0;
    for y in 0..H {
        for x in 0..W {
            let i = ((y * W + x) * 4) as usize;
            if (0..3).any(|k| still[i + k].abs_diff(pushed[i + k]) > 8) {
                assert!((24..48).contains(&y) && x < W / 2, "pushed at {x}, {y}");
                about += 1;
            }
        }
    }
    assert!(about > 60, "{about} pixels pushed");
}

/// [`frame`] at night, its sun and sky out, a lamp over the grass at `x`
/// if any.
fn night(lamp: Option<f32>) -> SceneFrame {
    let mut f = frame(Some(grass(0)), above(), Wind::STILL);
    f.lighting.intensity = 0.0;
    f.lighting.ambient = 0.0;
    if let Some(x) = lamp {
        f.push_light(Light::point(vec3(x, 0.8, 0.0), [1.0, 1.0, 1.0], 3.0, 2.5));
    }
    f
}

/// The mean green of the pixels of columns `xs` and rows `ys`.
fn greenness(px: &[u8], xs: std::ops::Range<u32>, ys: std::ops::Range<u32>) -> f32 {
    let (mut sum, mut n) = (0.0, 0.0);
    for y in ys {
        for x in xs.clone() {
            sum += f32::from(px[((y * W + x) * 4 + 1) as usize]);
            n += 1.0;
        }
    }
    sum / n
}

#[test]
fn a_lamp_lights_the_grass_about_it() {
    let dark = drawn(&mut CpuRaster::new(), &night(None));
    let lamp = drawn(&mut CpuRaster::new(), &night(Some(-2.0)));
    // Under the lamp, on the grass's side, the grass shows lit; across,
    // beyond the lamp's reach, all stays dark.
    let (under, across) = (8..48, 70..90);
    let (g0, g1) = (
        greenness(&dark, under.clone(), 28..44),
        greenness(&lamp, under.clone(), 28..44),
    );
    // Its floor alone, the blades unlit, comes to about 21.
    assert!(g1 > g0 + 32.0, "under the lamp: {g0} dark, {g1} lit");
    assert!(green(&lamp, under, 28..44) > 40, "the lit grass is green");
    assert!(greenness(&lamp, across, 30..60) < 4.0, "beyond its reach");
}

/// The mean brightness, red, green and blue, of the pixels of columns
/// `xs` and rows `ys`.
fn brightness(px: &[u8], xs: std::ops::Range<u32>, ys: std::ops::Range<u32>) -> f32 {
    let (mut sum, mut n) = (0.0, 0.0);
    for y in ys {
        for x in xs.clone() {
            let i = ((y * W + x) * 4) as usize;
            sum += f32::from(px[i]) + f32::from(px[i + 1]) + f32::from(px[i + 2]);
            n += 3.0;
        }
    }
    sum / n
}

/// [`frame`] under a low sun from the bare side, its shadows on where
/// `shadows`.
fn low_sun(shadows: bool) -> SceneFrame {
    let mut f = frame(Some(grass(0)), above(), Wind::STILL);
    f.lighting.direction = vec3(1.0, 0.6, 0.3);
    f.lighting.shadows = if shadows {
        Shadows::default()
    } else {
        Shadows::NONE
    };
    f
}

#[test]
fn the_grass_shades_the_ground_it_grows_on() {
    let lit = drawn(&mut CpuRaster::new(), &low_sun(false));
    let shaded = drawn(&mut CpuRaster::new(), &low_sun(true));
    // Near the eye, where the nearest cascade reaches, the blades shade
    // the ground between them and each other on the grass's side; on the
    // bare side nothing casts.
    let darkened = |xs: std::ops::Range<u32>| {
        (40..H)
            .flat_map(|y| xs.clone().map(move |x| ((y * W + x) * 4) as usize))
            .filter(|&i| {
                let d: i32 = (0..3)
                    .map(|c| i32::from(lit[i + c]) - i32::from(shaded[i + c]))
                    .sum();
                d > 30
            })
            .count()
    };
    let (grassy, bare) = (darkened(0..44), darkened(72..W));
    assert!(grassy > 40, "{grassy} pixels of the grass shaded");
    assert!(bare < 3, "{bare} pixels of the bare ground shaded");
}

#[test]
fn the_grass_is_in_the_view_depth_its_outlines_trace() {
    let mut f = frame(Some(grass(0)), above(), Wind::STILL);
    f.post = Post {
        outline: Outline {
            width: 1.0,
            color: LinearStraight::new(1.0, 0.0, 0.0, 1.0),
            ..Outline::OFF
        },
        ..Post::NONE
    };
    let px = drawn(&mut CpuRaster::new(), &f);
    let red = |xs: std::ops::Range<u32>| {
        (28..56)
            .flat_map(|y| xs.clone().map(move |x| ((y * W + x) * 4) as usize))
            .filter(|&i| px[i + 2] > 150 && px[i + 1] < 90 && px[i] < 90)
            .count()
    };
    let (grassy, bare) = (red(8..40), red(60..88));
    assert!(grassy > 40, "{grassy} pixels of the grass outlined");
    assert!(bare < 8, "{bare} pixels of the bare ground outlined");
}

struct Grassed;

impl Draw for Grassed {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut px = drawn(gpu, &frame(Some(grass(60)), above(), Wind::BREEZE));
        px.extend(drawn(gpu, &night(Some(-2.0))));
        px.extend(drawn(gpu, &low_sun(true)));
        px
    }
}

#[test]
fn grass_draws_alike_on_every_device_here() {
    let cpu = Grassed.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Grassed) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (3 * W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
