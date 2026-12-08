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
    drawn_at(gpu, [W, H], mirrors, roughness, fills)
}

/// The red box [`drawn`] stands on its floor: where, and its half size.
const BOX: (Vec3, Vec3) = (Vec3::new(0.0, 0.6, 0.0), Vec3::new(0.6, 0.6, 0.6));

/// [`drawn`] in a picture `size` large.
fn drawn_at<B: Device>(
    gpu: &mut B,
    size: [u32; 2],
    mirrors: ScreenReflections,
    roughness: f32,
    fills: u64,
) -> Vec<u8> {
    drawn_with(gpu, size, mirrors, roughness, fills, BOX)
}

/// [`drawn_at`] with its red box at `at`, `half` its half size.
fn drawn_with<B: Device>(
    gpu: &mut B,
    [w, h]: [u32; 2],
    mirrors: ScreenReflections,
    roughness: f32,
    fills: u64,
    (at, half): (Vec3, Vec3),
) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([w as f32, h as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: w,
        height: h,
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
        w: w as f32,
        h: h as f32,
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
                at,
                Quat::IDENTITY,
                half,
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
        r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [w as f32, h as f32]);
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

/// How many pixels of the row `y` of a `w` wide picture are partly as red
/// as its reddest: the width of the reflection's edges.
fn soft_edge(px: &[u8], w: u32, y: u32) -> usize {
    let red: Vec<i32> = (0..w)
        .map(|x| {
            let i = ((y * w + x) * 4) as usize;
            i32::from(px[i + 2]) - i32::from(px[i + 1])
        })
        .collect();
    let top = *red.iter().max().expect("a row");
    red.iter()
        .filter(|&&r| r * 5 > top && r * 5 < top * 4)
        .count()
}

/// A rough floor's reflection is spread as wide as it is rough: its edges
/// soften from a glossy floor's to a rougher one's, and it still shows.
#[test]
fn a_rougher_floor_spreads_its_reflection_wider() {
    let size = [192, 128];
    // Through the box's reflection, below the box.
    let row = 88;
    let glossy = drawn_at(&mut CpuRaster::new(), size, ScreenReflections::ON, 0.1, 2);
    let rough = drawn_at(&mut CpuRaster::new(), size, ScreenReflections::ON, 0.3, 2);
    let rough_off = drawn_at(&mut CpuRaster::new(), size, ScreenReflections::NONE, 0.3, 2);
    let (sharp, soft) = (soft_edge(&glossy, 192, row), soft_edge(&rough, 192, row));
    assert!(soft >= sharp + 2, "edges {sharp} glossy, {soft} rough");
    assert!(
        differing(&rough, &rough_off, 4) > 100,
        "the rough floor still reflects"
    );
}

/// How many pixels of rows `ys` are red, of a `w` wide picture.
fn reds(px: &[u8], w: u32, ys: std::ops::Range<u32>) -> usize {
    ys.flat_map(|y| (0..w).map(move |x| ((y * w + x) * 4) as usize))
        .filter(|&i| i32::from(px[i + 2]) > i32::from(px[i + 1]) + 40)
        .count()
}

/// Thin poles far down the floor are met in few steps: the march skips
/// the empty floor between by the nearest depth's coarser levels, and in
/// 16 steps finds all of each pole's reflection 64 find, where a march of
/// even steps passes over some of it.
#[test]
fn thin_poles_far_down_the_floor_are_met_in_few_steps() {
    let size = [192, 128];
    let reach = |steps| ScreenReflections {
        steps,
        reach: 30.0,
        ..ScreenReflections::ON
    };
    for (z, half) in [(-5.0, 0.04), (-6.5, 0.06)] {
        let pole = (Vec3::new(1.2, 0.8, z), Vec3::new(half, 0.8, half));
        let red = |mirrors| {
            let px = drawn_with(&mut CpuRaster::new(), size, mirrors, 0.02, 2, pole);
            // Below the floor's horizon, where only the reflection is red.
            reds(&px, 192, 64..128)
        };
        let (none, few, many) = (red(ScreenReflections::NONE), red(reach(16)), red(reach(64)));
        assert!(
            none == 0 && many > 10 && few == many,
            "the pole at {z}: {none} red without, {few} in 16 steps, {many} in 64"
        );
    }
}

struct Mirrored(f32);

impl Draw for Mirrored {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut px = drawn(gpu, ScreenReflections::ON, self.0, 2);
        let pole = (Vec3::new(1.2, 0.8, -5.0), Vec3::new(0.08, 0.8, 0.08));
        let far = ScreenReflections {
            steps: 16,
            reach: 30.0,
            ..ScreenReflections::ON
        };
        px.extend(drawn_with(gpu, [W, H], far, self.0, 2, pole));
        px
    }
}

#[test]
fn reflections_draw_alike_on_every_device_here() {
    for roughness in [0.05, 0.3] {
        let cpu = Mirrored(roughness).draw(&mut CpuRaster::new());
        for (device, px) in on_devices(&Mirrored(roughness)) {
            let off = differing(&cpu, &px, 4);
            assert!(
                off * 50 < (2 * W * H) as usize,
                "{off} pixels differ between the CPU raster and {device} at {roughness}"
            );
        }
    }
}
