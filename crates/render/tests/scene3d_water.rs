//! Water lets through what lies under it by how deep the view looks into
//! it, tinted by what it takes of each color, and shows its own deep color
//! past that; it mirrors a box standing over it where the fill before drew
//! the box; seen from under it, the view fades into the water and looks
//! up through Snell's window; and each GPU device here draws it as the CPU
//! raster does.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{
    Camera, DepthOfField, Post, SceneFrame, Shadows, Shape, Sky, Water, Wave, instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// Still, clear water: no wave, no foam.
const STILL: Water = Water {
    swell: [Wave::NONE; 4],
    ripples: 0.0,
    foam: 0.0,
    scatter: [0.01, 0.04, 0.05],
    absorption: [0.5, 0.12, 0.08],
    ..Water::CALM
};

/// A white floor just under the water at `-x` and far under it at `+x`,
/// and a red box standing out of the water in the middle where `boxed`.
fn frame(water: Option<Water>, boxed: bool) -> SceneFrame {
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 2.5, 7.0),
        target: vec3(0.0, -0.5, 0.0),
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    f.lighting.direction = vec3(0.3, 1.0, 0.4);
    f.lighting.sky = [0.3, 0.4, 0.6];
    f.lighting.ground = [0.1, 0.1, 0.1];
    f.lighting.shadows = Shadows::NONE;
    f.water = water;
    let white = LinearStraight::new(0.8, 0.8, 0.8, 1.0);
    for (at, half) in [
        ([-10.0, -0.6, 0.0], [10.0, 0.4, 20.0]),
        ([10.0, -8.0, 0.0], [10.0, 0.4, 20.0]),
    ] {
        f.push(
            Shape::Cube,
            instance(
                Vec3::new(at[0], at[1], at[2]),
                Quat::IDENTITY,
                Vec3::new(half[0], half[1], half[2]),
                white,
            ),
        );
    }
    if boxed {
        f.push(
            Shape::Cube,
            instance(
                Vec3::new(0.0, 0.8, -1.0),
                Quat::IDENTITY,
                Vec3::new(0.5, 0.8, 0.5),
                LinearStraight::new(0.9, 0.05, 0.05, 1.0),
            ),
        );
    }
    f
}

/// `f` drawn `fills` times on `gpu`.
fn drawn<B: Device>(gpu: &mut B, f: &SceneFrame, fills: u64) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "watered",
    });
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
    };
    for fill in 1..=fills {
        let mut frame = f.clone();
        r.swap_scene(SLOT, &mut frame);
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

/// The mean red, green and blue over the pixels of columns `xs` and rows
/// `ys`, of BGRA bytes.
fn mean(px: &[u8], xs: std::ops::Range<u32>, ys: std::ops::Range<u32>) -> [f32; 3] {
    let mut sum = [0.0f32; 3];
    let mut n = 0.0;
    for y in ys {
        for x in xs.clone() {
            let i = ((y * W + x) * 4) as usize;
            sum[0] += f32::from(px[i + 2]);
            sum[1] += f32::from(px[i + 1]);
            sum[2] += f32::from(px[i]);
            n += 1.0;
        }
    }
    sum.map(|s| s / n)
}

#[test]
fn shallow_water_tints_the_floor_and_deep_water_shows_its_own_color() {
    let dry = drawn(&mut CpuRaster::new(), &frame(None, false), 1);
    let wet = drawn(&mut CpuRaster::new(), &frame(Some(STILL), false), 1);
    let rows = H * 3 / 4..H - 2;
    let (shallow_dry, shallow) = (
        mean(&dry, 4..W / 2 - 8, rows.clone()),
        mean(&wet, 4..W / 2 - 8, rows.clone()),
    );
    let deep = mean(&wet, W / 2 + 8..W - 4, rows.clone());
    // Under shallow water the floor still shows, its red taken most.
    assert!(
        shallow[1] > 60.0 && shallow[0] < shallow_dry[0] - 10.0 && shallow[0] < shallow[2],
        "{shallow:?} under shallow water, {shallow_dry:?} dry"
    );
    // Under deep water the floor is gone into the water's own color.
    assert!(
        deep.iter().zip(shallow).all(|(d, s)| *d < s) && deep[0] < 25.0,
        "{deep:?} deep, {shallow:?} shallow"
    );
}

#[test]
fn still_water_mirrors_the_box_standing_over_it() {
    let mirrors = |steps| {
        let water = Water {
            reflection_steps: steps,
            ..STILL
        };
        let mut f = frame(Some(water), true);
        // Low over the water, which mirrors the more the flatter it is
        // seen.
        f.camera.eye = vec3(0.0, 0.9, 7.0);
        f.camera.target = vec3(0.0, 0.4, 0.0);
        let px = drawn(&mut CpuRaster::new(), &f, 2);
        // Red over green just below the box's foot, on the water.
        let c = mean(&px, W / 2 - 4..W / 2 + 4, H / 2 + 6..H / 2 + 12);
        c[0] - c[1]
    };
    let (sky_only, traced) = (mirrors(0), mirrors(16));
    assert!(
        traced > sky_only + 15.0,
        "red below the box: {sky_only} mirroring the sky, {traced} marched"
    );
}

#[test]
fn the_waves_focus_the_sun_into_caustics_on_the_floor_under_them() {
    let lit = |caustics| {
        // A metre over the shallow floor.
        let water = Water {
            caustics,
            foam: 0.0,
            level: 1.0,
            ..Water::CALM
        };
        let mut f = frame(Some(water), false);
        f.lighting.direction = vec3(0.1, 1.0, 0.2);
        drawn(&mut CpuRaster::new(), &f, 1)
    };
    let (flat, focused) = (lit(0.0), lit(Water::CALM.caustics));
    // Over the shallow floor some pixels gather the sun, some lose it.
    let (mut brighter, mut darker) = (0, 0);
    for y in H / 2..H - 2 {
        for x in 4..W / 2 - 8 {
            let i = ((y * W + x) * 4 + 1) as usize;
            let d = i32::from(focused[i]) - i32::from(flat[i]);
            brighter += usize::from(d > 3);
            darker += usize::from(d < -3);
        }
    }
    assert!(
        brighter > 40 && darker > 40,
        "{brighter} pixels brighter, {darker} darker"
    );
}

/// The eye a metre under still water over the floor, under a daylight
/// sky, looking toward `target`.
fn under(target: Vec3) -> SceneFrame {
    let mut f = frame(
        Some(Water {
            level: 1.5,
            ..STILL
        }),
        false,
    );
    f.camera.eye = vec3(0.0, 0.5, 7.0);
    f.camera.target = target;
    f.sky = Some(Sky {
        sun: vec3(0.3, 1.0, 0.4),
        turbidity: 3.0,
        strength: 1.0,
        sun_disc: false,
        stars: 0.0,
        star_turn: 0.0,
    });
    f
}

#[test]
fn under_the_water_the_view_fades_into_it() {
    let level = |water: bool| {
        let mut f = under(vec3(0.0, 0.5, 0.0));
        if !water {
            f.water = None;
        }
        drawn(&mut CpuRaster::new(), &f, 1)
    };
    let (dry, wet) = (level(false), level(true));
    // The floor at the eye's feet still shows; past it, and below the
    // horizon where the sky was, the water's own color, its red taken.
    let near = (
        mean(&dry, 8..W - 8, H - 6..H - 2),
        mean(&wet, 8..W - 8, H - 6..H - 2),
    );
    let far = mean(&wet, 8..W - 8, H / 2 + 1..H / 2 + 4);
    assert!(
        near.1[1] > far[1] + 10.0 && near.1[0] < near.0[0] - 20.0,
        "{near:?} near, dry and wet, {far:?} far"
    );
    assert!(
        far[0] + 5.0 < far[1] && far[0] + 5.0 < far[2],
        "{far:?} far"
    );
    let horizon_dry = mean(&dry, 8..W - 8, H / 2 + 1..H / 2 + 4);
    assert!(
        (0..3).any(|k| (far[k] - horizon_dry[k]).abs() > 20.0),
        "{far:?} under water, {horizon_dry:?} dry"
    );
}

#[test]
fn from_under_the_water_the_sky_shows_through_snells_window() {
    // Looking up at the window's edge: the steep rays at the top pass out
    // to the sky, the flat ones at the bottom are mirrored back.
    let mut f = under(vec3(0.0, 0.5 + 0.88, 6.0));
    f.camera.near = 0.05;
    let px = drawn(&mut CpuRaster::new(), &f, 1);
    let top = mean(&px, 8..W - 8, 2..8);
    let bottom = mean(&px, 8..W - 8, H - 8..H - 2);
    assert!(
        top[2] > bottom[2] + 30.0 && top[1] > bottom[1] + 15.0,
        "{top:?} in the window, {bottom:?} past it"
    );
}

struct Watered;

impl Draw for Watered {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let water = Water {
            foam: 0.6,
            ..Water::CALM
        };
        drawn(gpu, &frame(Some(water), true), 2)
    }
}

struct Under;

impl Draw for Under {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut f = under(vec3(0.0, 1.0, 6.0));
        if let Some(w) = &mut f.water {
            w.swell = Water::CALM.swell;
            w.ripples = Water::CALM.ripples;
            w.foam = 0.6;
        }
        drawn(gpu, &f, 2)
    }
}

/// In focus where the view meets the water's right half.
const LENS: DepthOfField = DepthOfField {
    distance: 4.5,
    range: 0.8,
    blur: DepthOfField::MOST,
};

/// The water over the floor, seen through `focus`.
fn focused(focus: DepthOfField) -> SceneFrame {
    let mut f = frame(Some(Water::CALM), false);
    f.post = Post {
        focus,
        ..Post::NONE
    };
    f
}

struct Focused;

impl Draw for Focused {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        drawn(gpu, &focused(LENS), 1)
    }
}

/// How sharp BGRA bytes `px` are over the pixels of columns `xs` and rows
/// `ys`: the mean difference of each to the next across.
fn sharpness(px: &[u8], xs: std::ops::Range<u32>, ys: std::ops::Range<u32>) -> f32 {
    let mut sum = 0.0;
    let mut n = 0.0;
    for y in ys {
        for x in xs.clone() {
            let i = ((y * W + x) * 4) as usize;
            for c in 0..3 {
                sum += (f32::from(px[i + c]) - f32::from(px[i + 4 + c])).abs();
            }
            n += 1.0;
        }
    }
    sum / n
}

#[test]
fn the_depth_of_field_holds_the_waters_surface_in_focus_over_the_deep() {
    // In focus where the view meets the water, the floor far under it
    // out of it: the surface, its waves and their light, stays sharp.
    let seen = |focus| drawn(&mut CpuRaster::new(), &focused(focus), 1);
    let (xs, ys) = (W / 2 + 8..W - 8, H / 2 + 4..H - 8);
    let sharp = sharpness(&seen(DepthOfField::OFF), xs.clone(), ys.clone());
    let focused = sharpness(&seen(LENS), xs, ys);
    assert!(
        focused > sharp * 0.75,
        "the surface blurred: {sharp} sharp, {focused} in focus"
    );
}

#[test]
fn water_draws_alike_on_every_device_here() {
    let cpu = Watered.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Watered) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
    let cpu = Under.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Under) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (W * H) as usize,
            "{off} pixels differ under the water between the CPU raster and {device}"
        );
    }
    let cpu = Focused.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Focused) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (W * H) as usize,
            "{off} pixels differ in focus on the water between the CPU raster and {device}"
        );
    }
}
