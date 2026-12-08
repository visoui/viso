//! The light shafts' march lights the fog about a point light, not only
//! where the sun shines, and not past what a casting one is shadowed by; a fog volume hides what lies past it and glows in
//! the light; smoke is broken up and drifts with the wind; and each GPU
//! device here draws them as the CPU raster does.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{
    Camera, FogVolume, Light, LightShafts, Post, SceneFrame, Shadows, Shape, Wind, instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// A dark floor and a red box at the back, in a thin black fog, the sun
/// at `sun`, the shafts' march on.
fn frame(sun: f32, fog: f32) -> SceneFrame {
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 1.0, 8.0),
        target: vec3(0.0, 1.0, 0.0),
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    f.lighting.direction = vec3(0.2, 1.0, 0.3);
    f.lighting.intensity = sun;
    f.lighting.sky = [0.1, 0.12, 0.15];
    f.lighting.ground = [0.02; 3];
    f.lighting.fog = [0.0; 3];
    f.lighting.fog_density = fog;
    f.lighting.shadows = Shadows::NONE;
    f.post = Post {
        shafts: LightShafts {
            steps: 24,
            reach: 30.0,
            ..LightShafts::HAZE
        },
        ..Post::NONE
    };
    for (at, half, color) in [
        ([0.0, -0.5, 0.0], [20.0, 0.5, 20.0], [0.1, 0.1, 0.1]),
        ([0.0, 1.0, -4.0], [1.5, 1.0, 0.5], [0.9, 0.05, 0.05]),
    ] {
        f.push(
            Shape::Cube,
            instance(
                Vec3::new(at[0], at[1], at[2]),
                Quat::IDENTITY,
                Vec3::new(half[0], half[1], half[2]),
                LinearStraight::new(color[0], color[1], color[2], 1.0),
            ),
        );
    }
    f
}

fn drawn<B: Device>(gpu: &mut B, mut f: SceneFrame) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "fogged",
    });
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

/// The mean red, green and blue over columns `xs` and rows `ys`, of BGRA
/// bytes.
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

fn lamp() -> Light {
    Light::point(vec3(-2.0, 1.5, 2.0), [1.0, 0.8, 0.5], 6.0, 5.0)
}

#[test]
fn a_point_light_lights_the_fog_about_it() {
    let lit = |local_lights| {
        let mut f = frame(0.0, 0.08);
        f.push_light(lamp());
        f.post.shafts.local_lights = local_lights;
        drawn(&mut CpuRaster::new(), f)
    };
    let (dark, glowing) = (lit(false), lit(true));
    // The air about the lamp, on the left, glows; far from it, at the
    // right, it hardly does.
    let near = |px: &[u8]| mean(px, 14..34, 14..30)[0];
    let far = |px: &[u8]| mean(px, 80..94, 4..14)[0];
    let (d, g) = (near(&dark), near(&glowing));
    assert!(
        g > d + 12.0,
        "the air about the lamp: {d} without its light, {g} with"
    );
    assert!(far(&glowing) < far(&dark) + 6.0 + (g - d) * 0.3);
}

/// A casting lamp lights the fog only where it reaches: the air past a
/// wall it stands behind stays darker than under the same lamp casting
/// nothing.
#[test]
fn a_casting_lamp_s_shadow_falls_through_the_fog() {
    let lit = |casting: bool| {
        let mut f = frame(0.0, 0.08);
        f.lighting.shadows = Shadows::default();
        f.push_light(if casting { lamp().casting() } else { lamp() });
        // A wall on the lamp's right, from the floor to over it, along z.
        f.push(
            Shape::Cube,
            instance(
                Vec3::new(-1.2, 1.5, 1.0),
                Quat::IDENTITY,
                Vec3::new(0.05, 1.5, 3.0),
                LinearStraight::new(0.1, 0.1, 0.1, 1.0),
            ),
        );
        drawn(&mut CpuRaster::new(), f)
    };
    let (open, shaded) = (lit(false), lit(true));
    let beyond = |px: &[u8]| mean(px, 50..70, 12..30)[0];
    let before = |px: &[u8]| mean(px, 8..24, 12..30)[0];
    let (o, s) = (beyond(&open), beyond(&shaded));
    assert!(
        s + 4.0 < o,
        "the air past the wall: {o} lit through, {s} shaded"
    );
    let (bo, bs) = (before(&open), before(&shaded));
    assert!(
        (bo - bs).abs() < (o - s) * 0.5,
        "the lamp's side: {bo}, {bs}"
    );
}

#[test]
fn a_fog_volume_hides_what_lies_past_it_and_glows_in_the_sun() {
    let seen = |volume: Option<FogVolume>| {
        let mut f = frame(2.0, 0.0);
        f.fog_volumes.extend(volume);
        drawn(&mut CpuRaster::new(), f)
    };
    let mist = FogVolume {
        density: 0.8,
        ..FogVolume::mist(vec3(0.0, 1.0, -1.5), vec3(2.5, 1.5, 1.5))
    };
    let (clear, misty) = (seen(None), seen(Some(mist)));
    // The red box behind it, at the middle.
    let (a, b) = (
        mean(&clear, W / 2 - 6..W / 2 + 6, H / 2 - 6..H / 2 + 2),
        mean(&misty, W / 2 - 6..W / 2 + 6, H / 2 - 6..H / 2 + 2),
    );
    // How much its red stands out over the green: the mist veils it.
    let (stands, veiled) = (a[0] - a[1], b[0] - b[1]);
    assert!(
        veiled < stands * 0.5,
        "the box's red: {a:?} clear, {b:?} through the mist"
    );
    // The mist itself glows gray where only black stood above the box.
    let (sky, glow) = (
        mean(&clear, W / 2 - 6..W / 2 + 6, 19..24),
        mean(&misty, W / 2 - 6..W / 2 + 6, 19..24),
    );
    assert!(
        glow[1] > sky[1] + 8.0,
        "above the box: {sky:?} clear, {glow:?} misty"
    );
    // Without the shafts there is no march, and the volume shows nothing.
    let mut off = frame(2.0, 0.0);
    off.post.shafts = LightShafts::OFF;
    off.fog_volumes.push(mist);
    let mut plain = frame(2.0, 0.0);
    plain.post.shafts = LightShafts::OFF;
    assert_eq!(
        differing(
            &drawn(&mut CpuRaster::new(), off),
            &drawn(&mut CpuRaster::new(), plain),
            0
        ),
        0
    );
}

/// The spread of the green over columns `xs` and rows `ys`: how far its
/// pixels stray from their mean.
fn spread(px: &[u8], xs: std::ops::Range<u32>, ys: std::ops::Range<u32>) -> f32 {
    let m = mean(px, xs.clone(), ys.clone())[1];
    let (mut sum, mut n) = (0.0f32, 0.0);
    for y in ys {
        for x in xs.clone() {
            let g = f32::from(px[((y * W + x) * 4 + 1) as usize]);
            sum += (g - m).abs();
            n += 1.0;
        }
    }
    sum / n
}

#[test]
fn smoke_is_broken_up_and_drifts_with_the_wind() {
    let at = |volume: FogVolume, time: f64| {
        let mut f = frame(2.0, 0.0);
        f.wind = Wind {
            strength: 1.0,
            time,
            ..Wind::BREEZE
        };
        f.fog_volumes.push(volume);
        drawn(&mut CpuRaster::new(), f)
    };
    let (centre, half) = (vec3(0.0, 2.0, 0.0), vec3(3.0, 1.2, 1.5));
    let even = at(
        FogVolume {
            density: 1.2,
            ..FogVolume::mist(centre, half)
        },
        0.0,
    );
    let smoke = at(
        FogVolume {
            color: [0.9; 3],
            ..FogVolume::smoke(centre, half)
        },
        0.0,
    );
    let later = at(
        FogVolume {
            color: [0.9; 3],
            ..FogVolume::smoke(centre, half)
        },
        1.5,
    );
    let (xs, ys) = (W / 2 - 14..W / 2 + 14, 4..20);
    let (e, s) = (
        spread(&even, xs.clone(), ys.clone()),
        spread(&smoke, xs.clone(), ys),
    );
    assert!(s > e + 3.0, "the green's spread: {e} even, {s} smoky");
    let moved = differing(&smoke, &later, 6);
    assert!(moved > 60, "{moved} pixels changed as the smoke drifted");
}

/// `f` lit froxel by froxel.
fn through_froxels(mut f: SceneFrame) -> SceneFrame {
    f.post.shafts.froxels = true;
    f
}

/// The mean difference of each channel between BGRA bytes `a` and `b`.
fn apart(a: &[u8], b: &[u8]) -> f32 {
    let sum: u32 = a
        .iter()
        .zip(b)
        .map(|(x, y)| u32::from(x.abs_diff(*y)))
        .sum();
    sum as f32 / a.len() as f32
}

#[test]
fn froxels_light_the_air_as_the_march_does() {
    let lit = |local_lights, froxels: bool| {
        let mut f = frame(0.0, 0.08);
        f.push_light(lamp());
        f.post.shafts.local_lights = local_lights;
        f.post.shafts.froxels = froxels;
        drawn(&mut CpuRaster::new(), f)
    };
    // The air about the lamp glows through them as through the march.
    let near = |px: &[u8]| mean(px, 14..34, 14..30)[0];
    let (dark, glowing, marched) = (lit(false, true), lit(true, true), lit(true, false));
    let (d, g) = (near(&dark), near(&glowing));
    assert!(
        g > d + 12.0,
        "the air about the lamp: {d} without, {g} with"
    );
    let off = apart(&glowing, &marched);
    assert!(off < 2.0, "froxels and the march differ by {off} a channel");
    // A volume veils what lies past it.
    let mist = FogVolume {
        density: 0.8,
        ..FogVolume::mist(vec3(0.0, 1.0, -1.5), vec3(2.5, 1.5, 1.5))
    };
    let seen = |volume: Option<FogVolume>, froxels: bool| {
        let mut f = frame(2.0, 0.0);
        f.fog_volumes.extend(volume);
        f.post.shafts.froxels = froxels;
        drawn(&mut CpuRaster::new(), f)
    };
    let (clear, misty) = (seen(None, true), seen(Some(mist), true));
    let box_red = |px: &[u8]| {
        let m = mean(px, W / 2 - 6..W / 2 + 6, H / 2 - 6..H / 2 + 2);
        m[0] - m[1]
    };
    let (stands, veiled) = (box_red(&clear), box_red(&misty));
    assert!(
        veiled < stands * 0.5,
        "the box's red: {stands} clear, {veiled} misty"
    );
    let off = apart(&misty, &seen(Some(mist), false));
    assert!(
        off < 2.0,
        "froxels and the march differ by {off} a channel in the mist"
    );
}

/// A casting lamp's shadow falls through the froxels' air too.
#[test]
fn a_casting_lamp_s_shadow_falls_through_the_froxels() {
    let lit = |casting: bool| {
        let mut f = through_froxels(frame(0.0, 0.08));
        f.lighting.shadows = Shadows::default();
        f.push_light(if casting { lamp().casting() } else { lamp() });
        f.push(
            Shape::Cube,
            instance(
                Vec3::new(-1.2, 1.5, 1.0),
                Quat::IDENTITY,
                Vec3::new(0.05, 1.5, 3.0),
                LinearStraight::new(0.1, 0.1, 0.1, 1.0),
            ),
        );
        drawn(&mut CpuRaster::new(), f)
    };
    let (open, shaded) = (lit(false), lit(true));
    let beyond = |px: &[u8]| mean(px, 50..70, 12..30)[0];
    let (o, s) = (beyond(&open), beyond(&shaded));
    assert!(
        s + 4.0 < o,
        "the air past the wall: {o} lit through, {s} shaded"
    );
}

struct Fogged;

impl Draw for Fogged {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut f = frame(2.0, 0.04);
        f.push_light(lamp());
        f.fog_volumes.push(FogVolume {
            color: [0.9; 3],
            ..FogVolume::smoke(vec3(0.0, 2.0, 0.0), vec3(3.0, 1.2, 1.5))
        });
        let mut px = drawn(gpu, f);
        // A casting lamp behind a wall, its shadow through the fog.
        let mut f = frame(0.0, 0.08);
        f.lighting.shadows = Shadows::default();
        f.push_light(lamp().casting());
        f.push(
            Shape::Cube,
            instance(
                Vec3::new(-1.2, 1.5, 1.0),
                Quat::IDENTITY,
                Vec3::new(0.05, 1.5, 3.0),
                LinearStraight::new(0.1, 0.1, 0.1, 1.0),
            ),
        );
        px.extend(drawn(gpu, f));
        // Both through froxels.
        let mut f = through_froxels(frame(2.0, 0.04));
        f.push_light(lamp());
        f.fog_volumes.push(FogVolume {
            color: [0.9; 3],
            ..FogVolume::smoke(vec3(0.0, 2.0, 0.0), vec3(3.0, 1.2, 1.5))
        });
        px.extend(drawn(gpu, f));
        px
    }
}

#[test]
fn fog_draws_alike_on_every_device_here() {
    let cpu = Fogged.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Fogged) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (3 * W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
