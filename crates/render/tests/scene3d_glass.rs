//! Glass tints what lies behind it and bends it where it is thick, blurs it
//! where it is rough, glints in the sun and under a lamp, and hides nothing
//! in front of it;
//! and each GPU device here draws it as the CPU raster does.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use std::sync::Arc;
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};

use viso_math::{LinearStraight, Mat4, Quat, Vec3, vec3};
use viso_render::scene3d::{
    Camera, Light, Material, Post, SceneFrame, SceneGroup, SceneMesh, ScreenReflections, Shadows,
    Shape, SkinnedVertex, instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// Upright stripes of white and black boxes behind where the glass stands,
/// a pane of `glass` before them (none: no pane), and `wall`, a gray box in
/// front of the pane's left half, where asked; drawn on `gpu`.
fn drawn<B: Device>(gpu: &mut B, glass: Option<Material>, wall: bool, post: Post) -> Vec<u8> {
    drawn_under(gpu, glass, wall, post, None, Shadows::NONE)
}

/// [`drawn`], under a white lamp at `lamp` where asked, reaching two
/// units.
fn drawn_under<B: Device>(
    gpu: &mut B,
    glass: Option<Material>,
    wall: bool,
    post: Post,
    lamp: Option<Light>,
    shadows: Shadows,
) -> Vec<u8> {
    drawn_held(gpu, glass, (wall, post, lamp, shadows), Held::Alone)
}

/// How the pane is pushed.
#[derive(Clone, Copy, PartialEq)]
enum Held {
    /// An instance of the plane.
    Alone,
    /// The plane as a skinned mesh, its one joint unmoved.
    Skinned,
    /// The plane as a mesh of a retained group, its vertices white.
    Grouped,
}

/// [`drawn_under`] with the pane pushed as `held` says.
fn drawn_held<B: Device>(
    gpu: &mut B,
    glass: Option<Material>,
    (wall, post, lamp, shadows): (bool, Post, Option<Light>, Shadows),
    held: Held,
) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "glazed",
    });
    let pane = glass.map(|m| r.create_scene_material(gpu, &m));
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 0.0, 6.0),
        target: vec3(0.0, 0.0, 0.0),
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.1, 0.1, 0.1, 1.0);
    f.lighting.sky = [0.2, 0.22, 0.25];
    f.lighting.ground = [0.05; 3];
    f.lighting.direction = vec3(0.12, 0.1, 1.0);
    f.lighting.shadows = shadows;
    f.post = post;
    if let Some(lamp) = lamp {
        f.push_light(lamp);
    }
    for k in -6..6 {
        let shade = if k % 2 == 0 { 0.9 } else { 0.05 };
        f.push(
            Shape::Cube,
            instance(
                Vec3::new(k as f32 * 0.5 + 0.25, 0.0, -2.0),
                Quat::IDENTITY,
                Vec3::new(0.25, 2.0, 0.25),
                LinearStraight::new(shade, shade, shade, 1.0),
            ),
        );
    }
    if let Some(pane) = pane {
        let placed = instance(
            Vec3::ZERO,
            Quat::from_axis_angle(vec3(1.0, 0.0, 0.0), core::f32::consts::FRAC_PI_2),
            Vec3::new(1.5, 1.0, 1.0),
            LinearStraight::new(1.0, 1.0, 1.0, 1.0),
        );
        let (vertices, indices) = Shape::Plane.geometry();
        let indices: Vec<u32> = indices.iter().map(|&i| u32::from(i)).collect();
        match held {
            Held::Alone => f.push_with(Shape::Plane, pane, placed),
            Held::Skinned => {
                let skinned: Vec<SkinnedVertex> = vertices
                    .iter()
                    .map(|&v| SkinnedVertex::new(v, [0; 4], [1.0, 0.0, 0.0, 0.0]))
                    .collect();
                let mesh = r.create_scene_skinned_mesh(gpu, &skinned, &indices);
                f.push_skinned(mesh, pane, placed, &[Mat4::IDENTITY], ([0.0; 3], [1.0; 3]));
            }
            Held::Grouped => {
                let mesh = Arc::new(SceneMesh::new(vertices.to_vec(), &[], &indices));
                let mut group = SceneGroup::new();
                group.push_mesh(&mesh, pane, placed);
                f.push_group(&Arc::new(group));
            }
        }
    }
    if wall {
        f.push(
            Shape::Cube,
            instance(
                Vec3::new(-0.8, 0.0, 1.0),
                Quat::IDENTITY,
                Vec3::new(0.6, 0.6, 0.1),
                LinearStraight::new(0.4, 0.4, 0.4, 1.0),
            ),
        );
    }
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

/// The mean red, green and blue of BGRA bytes `px` over columns `xs` and
/// rows `ys`.
fn mean(px: &[u8], xs: std::ops::Range<u32>, ys: std::ops::Range<u32>) -> [f32; 3] {
    let (mut sum, mut n) = ([0.0f32; 3], 0.0);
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

/// How far each pixel's green over the middle strays from its neighbour's
/// to the right: the stripes' edges.
fn grain(px: &[u8]) -> f32 {
    let at = |x: u32, y: u32| f32::from(px[((y * W + x) * 4 + 1) as usize]);
    let (xs, ys) = (W / 2 - 12..W / 2 + 12, H / 2 - 6..H / 2 + 6);
    let n = (xs.len() * ys.len()) as f32;
    ys.flat_map(|y| xs.clone().map(move |x| (at(x, y) - at(x + 1, y)).abs()))
        .sum::<f32>()
        / n
}

fn green_pane() -> Material {
    Material::glass([0.3, 0.9, 0.35])
}

#[test]
fn a_pane_tints_what_lies_behind_it_and_leaves_the_rest() {
    let clear = drawn(&mut CpuRaster::new(), None, false, Post::NONE);
    let glazed = drawn(&mut CpuRaster::new(), Some(green_pane()), false, Post::NONE);
    let (xs, ys) = (W / 2 - 12..W / 2 + 12, H / 2 - 6..H / 2 + 6);
    let (a, b) = (mean(&clear, xs.clone(), ys.clone()), mean(&glazed, xs, ys));
    // Through the pane the stripes turn green: red and blue drop, green
    // stays.
    assert!(
        b[0] < a[0] * 0.7 && b[2] < a[2] * 0.7 && b[1] > a[1] * 0.75,
        "{a:?} clear, {b:?} through the pane"
    );
    // The stripes stay sharp through a smooth thin pane.
    assert!(grain(&glazed) > grain(&clear) * 0.5);
    // Above and below it, nothing changes.
    let edge = |px: &[u8]| mean(px, 0..W, 0..6);
    let (c, d) = (edge(&clear), edge(&glazed));
    assert!((0..3).all(|i| (c[i] - d[i]).abs() < 1.5), "{c:?} {d:?}");
}

#[test]
fn a_thick_block_bends_what_lies_behind_it_and_a_rough_one_blurs_it() {
    let thin = drawn(
        &mut CpuRaster::new(),
        Some(Material::glass([1.0; 3])),
        false,
        Post::NONE,
    );
    let thick = drawn(
        &mut CpuRaster::new(),
        Some(Material {
            thickness: 1.5,
            ..Material::glass([1.0; 3])
        }),
        false,
        Post::NONE,
    );
    let moved = differing(&thin, &thick, 24);
    assert!(moved > 80, "{moved} pixels moved through the thick block");
    let rough = drawn(
        &mut CpuRaster::new(),
        Some(Material {
            roughness: 0.6,
            ..Material::glass([1.0; 3])
        }),
        false,
        Post::NONE,
    );
    let (sharp, blurred) = (grain(&thin), grain(&rough));
    assert!(
        blurred < sharp * 0.6,
        "grain: {sharp} smooth, {blurred} rough"
    );
}

#[test]
fn a_frosted_pane_blurs_the_stripes_behind_it_evenly() {
    // Fully rough: the stripes behind it, a few pixels each, are spread
    // over a disc as wide as a third of the picture; through the blurred
    // levels under it they come out as an even gray, not grain.
    let frosted = drawn(
        &mut CpuRaster::new(),
        Some(Material {
            roughness: 1.0,
            ..Material::glass([1.0; 3])
        }),
        false,
        Post::NONE,
    );
    let sharp = drawn(
        &mut CpuRaster::new(),
        Some(Material::glass([1.0; 3])),
        false,
        Post::NONE,
    );
    let (g, s) = (grain(&frosted), grain(&sharp));
    assert!(g < s * 0.1, "grain: {s} clear, {g} frosted");
}

#[test]
fn a_skinned_pane_and_a_group_s_pane_tint_as_a_pane_does() {
    let held = |held| {
        drawn_held(
            &mut CpuRaster::new(),
            Some(Material {
                roughness: 0.3,
                ..green_pane()
            }),
            (false, Post::NONE, None, Shadows::NONE),
            held,
        )
    };
    let (alone, clear) = (
        held(Held::Alone),
        drawn(&mut CpuRaster::new(), None, false, Post::NONE),
    );
    // The pane changes what lies behind it.
    assert!(differing(&clear, &alone, 24) > 300);
    for how in [Held::Skinned, Held::Grouped] {
        let px = held(how);
        let off = differing(&alone, &px, 4);
        assert!(off < 20, "{off} pixels differ from a pane alone");
    }
}

#[test]
fn glass_hides_nothing_in_front_of_it() {
    let bare = drawn(&mut CpuRaster::new(), None, true, Post::NONE);
    let glazed = drawn(&mut CpuRaster::new(), Some(green_pane()), true, Post::NONE);
    // The wall before the pane's left half is the same with it or not.
    let wall = |px: &[u8]| mean(px, 26..34, H / 2 - 3..H / 2 + 3);
    let (a, b) = (wall(&bare), wall(&glazed));
    assert!((0..3).all(|i| (a[i] - b[i]).abs() < 1.5), "{a:?} {b:?}");
    // And the pane's right half still tints.
    let right = |px: &[u8]| mean(px, W / 2 + 4..W / 2 + 16, H / 2 - 6..H / 2 + 6);
    assert!(right(&glazed)[0] < right(&bare)[0] * 0.7);
}

#[test]
fn the_sun_glints_on_glass() {
    let glazed = drawn(&mut CpuRaster::new(), Some(green_pane()), false, Post::NONE);
    let dull = drawn(
        &mut CpuRaster::new(),
        Some(Material {
            ior: 1.0,
            ..green_pane()
        }),
        false,
        Post::NONE,
    );
    // A pane of no index reflects nothing; glass mirrors the sun where its
    // way meets the eye's.
    let glint = differing(&dull, &glazed, 40);
    assert!((1..80).contains(&glint), "{glint} pixels the sun glints on");
}

/// A lamp before a pane glints on it where its way meets the eye's, as the
/// sun does; past its reach it does not.
#[test]
fn a_lamp_glints_on_glass() {
    let rough = Material {
        roughness: 0.3,
        ..green_pane()
    };
    let dark = drawn_under(
        &mut CpuRaster::new(),
        Some(rough),
        false,
        Post::NONE,
        None,
        Shadows::NONE,
    );
    let lit = drawn_under(
        &mut CpuRaster::new(),
        Some(rough),
        false,
        Post::NONE,
        Some(lamp(vec3(0.6, 0.4, 1.5))),
        Shadows::NONE,
    );
    let glint = differing(&dark, &lit, 20);
    assert!(glint >= 10, "{glint} pixels the lamp glints on");
    let far = drawn_under(
        &mut CpuRaster::new(),
        Some(rough),
        false,
        Post::NONE,
        Some(lamp(vec3(0.6, 0.4, 9.0))),
        Shadows::NONE,
    );
    assert_eq!(differing(&dark, &far, 1), 0, "out of its reach");
}

/// A lamp at `at` reaching the pane alone, not what stands behind it.
fn lamp(at: Vec3) -> Light {
    Light::point(at, [1.0, 1.0, 1.0], 6.0, 2.0)
}

/// A small window of light at `at` facing the pane, as far.
fn window(at: Vec3) -> Light {
    Light::point(at, [1.0, 1.0, 1.0], 12.0, 2.0).rect(vec3(0.3, 0.0, 0.0), vec3(0.0, -0.3, 0.0))
}

#[test]
fn a_window_of_light_glints_on_glass() {
    let rough = Material {
        roughness: 0.3,
        ..green_pane()
    };
    let dark = drawn_under(
        &mut CpuRaster::new(),
        Some(rough),
        false,
        Post::NONE,
        None,
        Shadows::NONE,
    );
    let lit = drawn_under(
        &mut CpuRaster::new(),
        Some(rough),
        false,
        Post::NONE,
        Some(window(vec3(0.6, 0.4, 1.5))),
        Shadows::NONE,
    );
    let glint = differing(&dark, &lit, 20);
    assert!(glint >= 10, "{glint} pixels the window glints on");
    // Turned away from the pane, it lights none of it.
    let away = drawn_under(
        &mut CpuRaster::new(),
        Some(rough),
        false,
        Post::NONE,
        Some(
            Light::point(vec3(0.6, 0.4, 1.5), [1.0; 3], 12.0, 2.0)
                .rect(vec3(0.3, 0.0, 0.0), vec3(0.0, 0.3, 0.0)),
        ),
        Shadows::NONE,
    );
    assert_eq!(differing(&dark, &away, 1), 0, "facing away");
}

#[test]
fn a_casting_lamp_s_shadow_falls_on_glass() {
    let rough = Material {
        roughness: 0.3,
        ..green_pane()
    };
    // Behind the wall in front of the pane, from the pane.
    let lamp = |casting: bool| {
        let l = Light::point(vec3(-0.8, 0.0, 2.0), [1.0; 3], 8.0, 3.0);
        if casting { l.casting() } else { l }
    };
    let on = Shadows::default();
    let open = drawn_under(
        &mut CpuRaster::new(),
        Some(rough),
        true,
        Post::NONE,
        Some(lamp(false)),
        on,
    );
    let shaded = drawn_under(
        &mut CpuRaster::new(),
        Some(rough),
        true,
        Post::NONE,
        Some(lamp(true)),
        on,
    );
    let darker = open
        .as_chunks::<4>()
        .0
        .iter()
        .zip(shaded.as_chunks::<4>().0)
        .filter(|(a, b)| {
            (0..3)
                .map(|k| i32::from(a[k]) - i32::from(b[k]))
                .sum::<i32>()
                > 12
        })
        .count();
    let brighter = open
        .as_chunks::<4>()
        .0
        .iter()
        .zip(shaded.as_chunks::<4>().0)
        .filter(|(a, b)| {
            (0..3)
                .map(|k| i32::from(b[k]) - i32::from(a[k]))
                .sum::<i32>()
                > 12
        })
        .count();
    assert!(
        darker >= 10 && brighter == 0,
        "{darker} pixels darker, {brighter} brighter"
    );
}

/// A glass floor over a dark ground, a red box standing on it, seen from
/// above at a slant, the screen's reflections `mirrors`: drawn twice, the
/// march reading the first.
fn floor_under_a_box<B: Device>(gpu: &mut B, mirrors: ScreenReflections) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "glass-floor",
    });
    let pane = r.create_scene_material(
        gpu,
        &Material {
            roughness: 0.02,
            ..Material::glass([0.9, 0.9, 0.9])
        },
    );
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 1.6, 5.0),
        target: vec3(0.0, 0.2, 0.0),
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.1, 0.1, 0.1, 1.0);
    f.lighting.sky = [0.2, 0.22, 0.25];
    f.lighting.ground = [0.05; 3];
    f.lighting.direction = vec3(0.3, 1.0, 0.6);
    f.lighting.shadows = Shadows::NONE;
    f.lighting.screen_reflections = mirrors;
    f.post = Post::NONE;
    f.push(
        Shape::Cube,
        instance(
            Vec3::new(0.0, -0.6, 0.0),
            Quat::IDENTITY,
            Vec3::new(4.0, 0.1, 4.0),
            LinearStraight::new(0.05, 0.05, 0.05, 1.0),
        ),
    );
    f.push(
        Shape::Cube,
        instance(
            Vec3::new(0.0, 0.5, -0.5),
            Quat::IDENTITY,
            Vec3::new(0.5, 0.5, 0.5),
            LinearStraight::new(0.9, 0.05, 0.05, 1.0),
        ),
    );
    f.push_with(
        Shape::Plane,
        pane,
        instance(
            Vec3::ZERO,
            Quat::IDENTITY,
            Vec3::new(3.0, 1.0, 3.0),
            LinearStraight::new(1.0, 1.0, 1.0, 1.0),
        ),
    );
    for fill in 1..=2 {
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

#[test]
fn a_glass_floor_mirrors_the_box_standing_on_it() {
    const ROWS: std::ops::Range<u32> = 40..46;
    let red = |px: &[u8]| {
        // Red over green on the floor just below the box's foot.
        let mut sum = 0.0;
        for y in ROWS {
            for x in W / 2 - 4..W / 2 + 4 {
                let i = ((y * W + x) * 4) as usize;
                sum += f32::from(px[i + 2]) - f32::from(px[i + 1]);
            }
        }
        sum / (ROWS.len() * 8) as f32
    };
    let plain = red(&floor_under_a_box(
        &mut CpuRaster::new(),
        ScreenReflections::NONE,
    ));
    let mirrored = red(&floor_under_a_box(
        &mut CpuRaster::new(),
        ScreenReflections::ON,
    ));
    assert!(
        mirrored > plain + 10.0,
        "red on the floor: {plain} plain, {mirrored} mirrored"
    );
}

struct Glazed;

impl Draw for Glazed {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut px = drawn(gpu, Some(green_pane()), true, Post::NONE);
        for held in [Held::Skinned, Held::Grouped] {
            px.extend(drawn_held(
                gpu,
                Some(Material {
                    roughness: 0.3,
                    ..green_pane()
                }),
                (true, Post::NONE, None, Shadows::NONE),
                held,
            ));
        }
        px.extend(drawn(
            gpu,
            Some(Material {
                roughness: 1.0,
                ..Material::glass([0.9, 0.95, 1.0])
            }),
            false,
            Post::NONE,
        ));
        px.extend(drawn(
            gpu,
            Some(Material {
                thickness: 1.5,
                roughness: 0.3,
                ..Material::glass([0.9, 0.95, 1.0])
            }),
            false,
            Post::TEMPORAL,
        ));
        px.extend(drawn_under(
            gpu,
            Some(Material {
                roughness: 0.3,
                ..green_pane()
            }),
            false,
            Post::NONE,
            Some(lamp(vec3(0.6, 0.4, 1.5))),
            Shadows::NONE,
        ));
        px.extend(drawn_under(
            gpu,
            Some(Material {
                roughness: 0.3,
                ..green_pane()
            }),
            false,
            Post::NONE,
            Some(window(vec3(0.6, 0.4, 1.5))),
            Shadows::NONE,
        ));
        px.extend(drawn_under(
            gpu,
            Some(Material {
                roughness: 0.3,
                ..green_pane()
            }),
            true,
            Post::NONE,
            Some(Light::point(vec3(-0.8, 0.0, 2.0), [1.0; 3], 8.0, 3.0).casting()),
            Shadows::default(),
        ));
        px.extend(floor_under_a_box(gpu, ScreenReflections::ON));
        px
    }
}

#[test]
fn glass_draws_alike_on_every_device_here() {
    let cpu = Glazed.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Glazed) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (9 * W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
