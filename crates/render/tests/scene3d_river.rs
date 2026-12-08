//! A river tints what lies under it by how deep it is over it, its ripples
//! slide along the flow as time runs, it foams where it is shallow; and
//! each GPU device here draws it as the CPU raster does.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{
    Camera, River, SceneFrame, ScreenReflections, Shadows, Shape, Wind, instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// A striped bed `depth` under a stretch of `river` (none: no water), the bed
/// rising to the surface at the right where `shore`, seen from above and
/// ahead at `time`; drawn on `gpu`.
fn drawn<B: Device>(
    gpu: &mut B,
    river: Option<&River>,
    depth: f32,
    shore: bool,
    time: f64,
) -> Vec<u8> {
    drawn_with(gpu, river, depth, shore, time, None)
}

/// As [`drawn`], with a red post standing in the water past the middle and
/// the screen's reflections `mirrors` when given.
fn drawn_with<B: Device>(
    gpu: &mut B,
    river: Option<&River>,
    depth: f32,
    shore: bool,
    time: f64,
    mirrors: Option<ScreenReflections>,
) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "river",
    });
    let water = river.map(|w| r.create_scene_river(gpu, w).expect("the river uploads"));
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 3.0, 2.5),
        target: vec3(0.0, 0.0, 0.0),
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.1, 0.1, 0.1, 1.0);
    f.lighting.direction = vec3(0.3, 1.0, 0.4);
    f.lighting.shadows = Shadows::NONE;
    f.wind = Wind {
        time,
        ..Wind::STILL
    };
    // The bed, pebbled in stripes across the flow.
    for k in -6..6 {
        let shade = if k % 2 == 0 { 0.8 } else { 0.45 };
        f.push(
            Shape::Cube,
            instance(
                vec3(k as f32 * 0.25 + 0.125, -depth - 0.5, 0.0),
                Quat::IDENTITY,
                Vec3::new(0.125, 0.5, 3.0),
                LinearStraight::new(shade, shade * 0.94, shade * 0.75, 1.0),
            ),
        );
    }
    if shore {
        // A bank rising through the surface at the right.
        f.push(
            Shape::Cube,
            instance(
                vec3(1.6, -0.5, 0.0),
                Quat::from_axis_angle(vec3(0.0, 0.0, 1.0), 0.35),
                Vec3::new(1.0, 0.5, 3.0),
                LinearStraight::new(0.8, 0.75, 0.6, 1.0),
            ),
        );
    }
    if let Some(mirrors) = mirrors {
        // Low over the water, where it mirrors most.
        f.camera.eye = vec3(0.0, 0.5, 2.5);
        f.camera.target = vec3(0.0, 0.0, -1.0);
        f.lighting.screen_reflections = mirrors;
        f.push(
            Shape::Cube,
            instance(
                vec3(0.0, 0.2, -1.2),
                Quat::IDENTITY,
                Vec3::new(0.3, 1.2, 0.1),
                LinearStraight::new(0.9, 0.05, 0.05, 1.0),
            ),
        );
    }
    if let Some(water) = water {
        f.push_with(
            Shape::Plane,
            water,
            instance(
                Vec3::ZERO,
                Quat::IDENTITY,
                Vec3::new(2.0, 1.0, 1.5),
                LinearStraight::new(1.0, 1.0, 1.0, 1.0),
            ),
        );
    }
    // The screen's reflections take the fill before's picture: a second.
    let fills = if mirrors.is_some() { 2 } else { 1 };
    for fill in 1..=fills {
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
                revision: fill,
                mask: None,
            })],
        );
        r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
    }
    gpu.read(target)
}

/// The mean red, green and blue of BGRA bytes `px` over the middle.
fn middle(px: &[u8]) -> [f32; 3] {
    let (mut sum, mut n) = ([0.0f32; 3], 0.0);
    for y in H / 2 - 6..H / 2 + 6 {
        for x in W / 2 - 12..W / 2 + 12 {
            let i = ((y * W + x) * 4) as usize;
            sum[0] += f32::from(px[i + 2]);
            sum[1] += f32::from(px[i + 1]);
            sum[2] += f32::from(px[i]);
            n += 1.0;
        }
    }
    sum.map(|s| s / n)
}

fn calm() -> River {
    River {
        foam: 0.0,
        ..River::default()
    }
}

#[test]
fn deeper_water_hides_more_of_its_bed_in_its_tint() {
    let dry = middle(&drawn(&mut CpuRaster::new(), None, 0.3, false, 0.0));
    let shallow = middle(&drawn(
        &mut CpuRaster::new(),
        Some(&calm()),
        0.3,
        false,
        0.0,
    ));
    let deep = middle(&drawn(
        &mut CpuRaster::new(),
        Some(&calm()),
        2.0,
        false,
        0.0,
    ));
    // Under a little water the bed shows, red taken most.
    assert!(
        shallow[0] < dry[0] * 0.9,
        "{dry:?} dry, {shallow:?} shallow"
    );
    assert!(shallow[1] > shallow[0], "{shallow:?}");
    // Under more, it darkens toward the deep color.
    assert!(
        deep[0] < shallow[0] * 0.7 && deep[1] < shallow[1],
        "{shallow:?} {deep:?}"
    );
}

#[test]
fn ripples_slide_along_the_flow_as_time_runs() {
    let now = drawn(&mut CpuRaster::new(), Some(&calm()), 0.5, false, 0.0);
    let later = drawn(&mut CpuRaster::new(), Some(&calm()), 0.5, false, 0.5);
    assert!(differing(&now, &later, 6) > 100, "the water moved");
    let still = River {
        speed: 0.0,
        ..calm()
    };
    let a = drawn(&mut CpuRaster::new(), Some(&still), 0.5, false, 0.0);
    let b = drawn(&mut CpuRaster::new(), Some(&still), 0.5, false, 0.5);
    assert_eq!(differing(&a, &b, 1), 0, "water that does not flow stays");
}

#[test]
fn it_foams_where_it_is_shallow() {
    let bright = |px: &[u8]| {
        px.chunks(4)
            .filter(|p| p[0] > 200 && p[1] > 200 && p[2] > 200)
            .count()
    };
    let plain = bright(&drawn(&mut CpuRaster::new(), Some(&calm()), 0.5, true, 0.0));
    let foamy = bright(&drawn(
        &mut CpuRaster::new(),
        Some(&River {
            foam: 1.0,
            ..River::default()
        }),
        0.5,
        true,
        0.0,
    ));
    assert!(
        foamy > plain + 10,
        "{plain} white pixels calm, {foamy} foaming"
    );
}

struct Flowing;

impl Draw for Flowing {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut px = drawn(gpu, Some(&River::default()), 0.6, true, 0.3);
        px.extend(drawn(gpu, Some(&calm()), 2.0, false, 1.1));
        px
    }
}

/// The pixels of BGRA bytes `px` that are red, below the middle.
fn reds(px: &[u8]) -> usize {
    (H / 2..H)
        .flat_map(|y| (0..W).map(move |x| ((y * W + x) * 4) as usize))
        .filter(|&i| {
            let (r, g, b) = (px[i + 2] as i32, px[i + 1] as i32, px[i] as i32);
            r > g.max(b) + 20
        })
        .count()
}

#[test]
fn a_river_mirrors_what_stands_in_it_on_the_screen() {
    let still = River {
        speed: 0.0,
        ..calm()
    };
    let gpu = &mut CpuRaster::new();
    let plain = reds(&drawn_with(
        gpu,
        Some(&still),
        0.5,
        false,
        0.0,
        Some(ScreenReflections::NONE),
    ));
    let mirrored = reds(&drawn_with(
        gpu,
        Some(&still),
        0.5,
        false,
        0.0,
        Some(ScreenReflections::ON),
    ));
    assert!(mirrored > plain + 20, "plain {plain}, mirrored {mirrored}");
}

#[test]
fn rivers_draw_alike_on_every_device_here() {
    let cpu = Flowing.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Flowing) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (2 * W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
