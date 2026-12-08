//! The wind sways a tree's crown along it while its foot stays, and not at
//! all when it is still, its surface lit as it leans; cloth sways from
//! where it hangs; and each GPU device here draws them as the CPU raster
//! does.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{
    Camera, Material, MaterialId, MotionBlur, Post, Projection, SceneFrame, Shadows, Shape, Sway,
    Wind, instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// A dark `shape` in `material` before a light background, standing up
/// (cone) or hanging facing the eye (plane), in `wind`; drawn on `gpu`.
fn drawn<B: Device>(gpu: &mut B, shape: Shape, material: &Material, wind: Wind) -> Vec<u8> {
    drawn_lit(gpu, shape, material, wind, false, Vec3::ZERO)
}

/// [`drawn`], or where `overhead` a white `shape` before black under a sun
/// straight above; standing at `at`.
fn drawn_lit<B: Device>(
    gpu: &mut B,
    shape: Shape,
    material: &Material,
    wind: Wind,
    overhead: bool,
    at: Vec3,
) -> Vec<u8> {
    filled(gpu, material, 1, |m, _| {
        frame_of(m, shape, wind, overhead, at)
    })
    .0
}

/// The scene [`drawn_lit`] draws, its shape in material `m`.
fn frame_of(m: MaterialId, shape: Shape, wind: Wind, overhead: bool, at: Vec3) -> SceneFrame {
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 0.0, 5.0),
        target: vec3(0.0, 0.0, 0.0),
        ..Camera::default()
    };
    f.background = match overhead {
        true => LinearStraight::new(0.0, 0.0, 0.0, 1.0),
        false => LinearStraight::new(0.9, 0.9, 0.9, 1.0),
    };
    f.lighting.sky = [0.1; 3];
    f.lighting.ground = [0.05; 3];
    f.lighting.direction = match overhead {
        true => vec3(0.0, 1.0, 0.0),
        false => vec3(0.3, 1.0, 0.6),
    };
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
            at,
            turn,
            size,
            match overhead {
                true => LinearStraight::new(1.0, 1.0, 1.0, 1.0),
                false => LinearStraight::new(0.1, 0.3, 0.1, 1.0),
            },
        ),
    );
    f
}

/// `n` frames drawn one after another on `gpu`, `frame` making the `k`th
/// with `material`: the last picture and the motion pass's draws over them
/// all.
fn filled<B: Device>(
    gpu: &mut B,
    material: &Material,
    n: usize,
    frame: impl Fn(MaterialId, usize) -> SceneFrame,
) -> (Vec<u8>, u32) {
    viso_render::scene3d::link_for(gpu);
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
    let mut motion_draws = 0;
    for k in 0..n {
        let mut f = frame(m, k);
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
                revision: k as u64 + 1,
                mask: None,
            })],
        );
        r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
        motion_draws += r.take_scene_stats().motion_draws;
    }
    (gpu.read(target), motion_draws)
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

/// The mean green of the lit pixels of BGRA bytes `px` in rows `ys`, left
/// and right of each row's middle.
fn halves(px: &[u8], ys: std::ops::Range<u32>) -> [f32; 2] {
    let (mut sum, mut n) = ([0.0f32; 2], [0.0f32; 2]);
    for y in ys {
        let lit: Vec<u32> = (0..W)
            .filter(|&x| px[((y * W + x) * 4 + 1) as usize] > 8)
            .collect();
        let Some((&first, &last)) = lit.first().zip(lit.last()) else {
            continue;
        };
        let mid = (first + last) / 2;
        for x in lit {
            let side = usize::from(x > mid);
            sum[side] += f32::from(px[((y * W + x) * 4 + 1) as usize]);
            n[side] += 1.0;
        }
    }
    [sum[0] / n[0].max(1.0), sum[1] / n[1].max(1.0)]
}

#[test]
fn a_leaning_crown_is_lit_as_it_leans() {
    // Under a sun straight above, the wind to the right tilts the crown's
    // left side up toward it and its right side down, away.
    let cone = |w: Wind| {
        drawn_lit(
            &mut CpuRaster::new(),
            Shape::Cone,
            &swayed_crown(),
            w,
            true,
            Vec3::ZERO,
        )
    };
    let [l0, r0] = halves(&cone(Wind::STILL), 8..H / 2 - 4);
    let [l1, r1] = halves(&cone(GALE), 8..H / 2 - 4);
    assert!(
        l1 > l0 + 3.0 && r1 < r0 - 3.0,
        "left {l0} → {l1}, right {r0} → {r1}"
    );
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

/// A wind blowing away from the eye, into a plane that faces it.
const AWAY: Wind = Wind {
    direction: [0.0, -1.0],
    ..GALE
};

/// A white cloth hanging from its right edge before black, blown by `wind`
/// under a sun at `sun`: the mean green of its pixels.
fn cloth_lit(wind: Wind, sun: Vec3) -> f32 {
    let cloth = swaying(Sway::cloth(2.0));
    let (px, _) = filled(&mut CpuRaster::new(), &cloth, 1, |m, _| {
        let mut f = frame_of(m, Shape::Plane, wind, true, Vec3::ZERO);
        f.lighting.direction = sun;
        f
    });
    let lit: Vec<f32> = px
        .chunks(4)
        .map(|p| f32::from(p[1]))
        .filter(|&g| g > 8.0)
        .collect();
    lit.iter().sum::<f32>() / lit.len().max(1) as f32
}

#[test]
fn cloth_blown_back_faces_where_it_streams() {
    // Blown away from the eye, it streams back from its right edge, so its
    // face turns left: a sun from the left lights more of it, one from the
    // right less.
    let left = vec3(-1.0, 0.0, 0.6);
    let right = vec3(1.0, 0.0, 0.6);
    let (l0, l1) = (cloth_lit(Wind::STILL, left), cloth_lit(AWAY, left));
    let (r0, r1) = (cloth_lit(Wind::STILL, right), cloth_lit(AWAY, right));
    assert!(
        l1 > l0 + 4.0 && r1 < r0 - 4.0,
        "sun on the left {l0} → {l1}, on the right {r0} → {r1}"
    );
}

/// The far end of the shadow of a swaying sapling on a floor, seen from
/// above, under a low sun from `-x`, the sapling itself out of view, in
/// `wind`.
fn shadowed(wind: Wind) -> Vec<u8> {
    let sapling = swaying(Sway {
        bend: 1.0,
        ..Sway::tree(0.5)
    });
    filled(&mut CpuRaster::new(), &sapling, 1, |m, _| {
        let mut f = SceneFrame::new();
        f.camera = Camera {
            eye: vec3(4.5, 10.0, 0.0),
            target: vec3(4.5, 0.0, 0.0),
            up: vec3(0.0, 0.0, -1.0),
            projection: Projection::Orthographic { height: 3.0 },
            ..Camera::default()
        };
        f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
        f.lighting.direction = vec3(-1.0, 0.45, 0.0);
        f.lighting.shadows = Shadows::default();
        f.wind = wind;
        f.push(
            Shape::Plane,
            instance(
                vec3(1.5, -1.0, 0.0),
                Quat::IDENTITY,
                Vec3::new(10.0, 1.0, 8.0),
                LinearStraight::new(0.8, 0.8, 0.8, 1.0),
            ),
        );
        f.push_with(
            Shape::Cone,
            m,
            instance(
                Vec3::ZERO,
                Quat::IDENTITY,
                Vec3::new(0.5, 1.0, 0.5),
                LinearStraight::new(0.1, 0.3, 0.1, 1.0),
            ),
        );
        f
    })
    .0
}

#[test]
fn a_swaying_crown_casts_a_swaying_shadow() {
    let (still, blown) = (shadowed(Wind::STILL), shadowed(GALE));
    // Its shadow's far end, all the view holds, moves with it.
    let moved = (0..H)
        .flat_map(|y| (0..W).map(move |x| ((y * W + x) * 4) as usize))
        .filter(|&i| (0..3).any(|c| still[i + c].abs_diff(blown[i + c]) > 12))
        .count();
    assert!(moved > 10, "{moved} pixels of the shadow's far end moved");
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
        px.extend(drawn_lit(
            gpu,
            Shape::Cone,
            &swayed_crown(),
            GALE,
            true,
            Vec3::ZERO,
        ));
        let cloth = swaying(Sway::cloth(2.0));
        px.extend(
            filled(gpu, &cloth, 1, |m, _| {
                let mut f = frame_of(m, Shape::Plane, AWAY, true, Vec3::ZERO);
                f.lighting.direction = vec3(-1.0, 0.0, 0.6);
                f
            })
            .0,
        );
        px
    }
}

#[test]
fn swaying_draws_alike_on_every_device_here() {
    let cpu = Swayed.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Swayed) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (4 * W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

#[test]
fn a_crown_blown_into_view_is_not_culled() {
    // A sapling that bends far: its top moves metres.
    let sapling = swaying(Sway {
        bend: 6.0,
        ..Sway::tree(0.5)
    });
    let dark = |px: &[u8]| {
        (0..W * H)
            .filter(|i| px[(i * 4 + 1) as usize] < 128)
            .count()
    };
    let at = |x: f32, m: &Material, w: Wind| {
        drawn_lit(
            &mut CpuRaster::new(),
            Shape::Cone,
            m,
            w,
            false,
            vec3(x, 0.0, 0.0),
        )
    };
    // Just past the right edge of the view, standing still.
    let mut x = 3.5;
    while dark(&at(x, &Material::default(), Wind::STILL)) > 0 {
        x += 0.05;
    }
    // Its box clear of the view, its far corners too.
    x += 0.8;
    assert_eq!(dark(&at(x, &sapling, Wind::STILL)), 0);
    // Blown left, its crown leans into the view and is drawn.
    let leaning = dark(&at(x, &sapling, LEFTWARD));
    assert!(
        leaning > 10,
        "{leaning} pixels of the crown blown into view at {x}"
    );
}

/// The motion blur at its longest shutter.
const STREAKING: Post = Post {
    motion_blur: MotionBlur {
        shutter: 1.0,
        most: MotionBlur::MOST,
    },
    ..Post::NONE
};

/// A sapling's crown swinging in the gusts, seen still through `post` over
/// three fills a third of a second apart, the last as it swings back; and
/// the motion pass's draws.
fn swinging<B: Device>(gpu: &mut B, post: Post, wind: Wind) -> (Vec<u8>, u32) {
    let sapling = swaying(Sway {
        bend: 3.0,
        ..Sway::tree(0.5)
    });
    filled(gpu, &sapling, 3, |m, k| {
        let mut f = frame_of(
            m,
            Shape::Cone,
            Wind {
                time: wind.time + k as f64 / 3.0,
                ..wind
            },
            false,
            Vec3::ZERO,
        );
        f.post = post;
        f
    })
}

#[test]
fn a_swinging_crown_has_motion_vectors_and_a_still_one_none() {
    let (sharp, _) = swinging(&mut CpuRaster::new(), Post::NONE, GALE);
    let (streaked, draws) = swinging(&mut CpuRaster::new(), STREAKING, GALE);
    assert!(draws > 0, "the swaying crown is in the motion pass");
    // Where the crown swings, the blur streaks it; its foot holds.
    let off = |a: &[u8], b: &[u8], ys: std::ops::Range<u32>| {
        ys.flat_map(|y| (0..W).map(move |x| ((y * W + x) * 4) as usize))
            .filter(|&i| (0..3).any(|c| a[i + c].abs_diff(b[i + c]) > 6))
            .count()
    };
    let crown = off(&sharp, &streaked, 4..H / 2 - 4);
    assert!(crown > 20, "{crown} pixels of the crown streaked");
    // In a still wind nothing sways: no motion, drawn as it is.
    let (calm, draws) = swinging(&mut CpuRaster::new(), STREAKING, Wind::STILL);
    let (calm_sharp, _) = swinging(&mut CpuRaster::new(), Post::NONE, Wind::STILL);
    assert_eq!(draws, 0);
    assert!(off(&calm, &calm_sharp, 0..H) <= 2);
}

struct Swinging;

impl Draw for Swinging {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut px = swinging(gpu, STREAKING, GALE).0;
        px.extend(swinging(gpu, Post::TEMPORAL, GALE).0);
        px
    }
}

#[test]
fn swinging_draws_alike_on_every_device_here() {
    let cpu = Swinging.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Swinging) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (2 * W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
