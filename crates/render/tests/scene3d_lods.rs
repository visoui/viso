//! A mesh's simpler levels: drawn where an instance is small enough on
//! screen for their error, the picture all but the same, crossfading in a
//! dither near a switch; the whole mesh near, or with levels off; levels
//! refused where they do not fit the mesh, and gone with it; retained
//! groups and body sets by their runs and pages; and each GPU device here
//! draws alike.

#![cfg(not(target_arch = "wasm32"))]

mod devices;

use std::sync::OnceLock;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{
    Camera, Dither, Material, MeshId, Post, SceneFrame, SceneStats, SceneVertex, Shadows, Shape,
    Simplified, instance, lods,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// A sphere of `rings` rings and twice as many columns, unit radius.
fn sphere(rings: u32) -> (Vec<SceneVertex>, Vec<u32>) {
    let cols = rings * 2;
    let mut vertices = Vec::new();
    for i in 0..=rings {
        let phi = core::f32::consts::PI * i as f32 / rings as f32;
        for j in 0..=cols {
            let theta = core::f32::consts::TAU * j as f32 / cols as f32;
            let n = [phi.sin() * theta.cos(), phi.cos(), phi.sin() * theta.sin()];
            vertices.push(SceneVertex {
                position: n,
                normal: n,
                uv: [j as f32 / cols as f32, i as f32 / rings as f32],
                ..SceneVertex::default()
            });
        }
    }
    let mut indices = Vec::new();
    for i in 0..rings {
        for j in 0..cols {
            let a = i * (cols + 1) + j;
            let b = a + cols + 1;
            indices.extend([a, a + 1, b, a + 1, b + 1, b]);
        }
    }
    (vertices, indices)
}

/// A row of spheres from near to far, seen from the side: the picture, and
/// what the frame counted.
fn drawn<B: Device>(
    gpu: &mut B,
    lod_pixels: f32,
    levels: bool,
    shadows: bool,
) -> (Vec<u8>, SceneStats) {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "lods",
    });
    let (vertices, indices) = sphere(32);
    let ball: MeshId = r.create_scene_mesh(gpu, &vertices, &indices);
    if levels {
        // Made once: simplifying is slow unoptimized.
        static MADE: OnceLock<Vec<Simplified>> = OnceLock::new();
        let made = MADE.get_or_init(|| {
            let positions: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
            lods(&positions, &indices, 5)
        });
        assert!(made.len() >= 4, "{}", made.len());
        assert!(r.set_scene_mesh_lods(gpu, ball, made));
    }
    let clay = r.create_scene_material(
        gpu,
        &Material {
            base_color: LinearStraight::new(0.8, 0.5, 0.3, 1.0),
            metallic: 0.0,
            roughness: 0.6,
            ..Material::default()
        },
    );
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 1.0, 6.0),
        target: vec3(0.0, 0.5, -10.0),
        ..Camera::default()
    };
    f.post = Post::NONE;
    f.lod_pixels = lod_pixels;
    if !shadows {
        f.lighting.shadows = Shadows::NONE;
    }
    let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
    f.push_with(
        Shape::Plane,
        clay,
        instance(Vec3::ZERO, Quat::IDENTITY, vec3(40.0, 1.0, 40.0), white),
    );
    for k in 0..8 {
        let z = 2.0 - k as f32 * 5.0;
        f.push_with(
            ball,
            clay,
            instance(vec3(-1.5, 1.0, z), Quat::IDENTITY, Vec3::ONE, white),
        );
        f.push_with(
            ball,
            clay,
            instance(vec3(1.5, 1.0, z), Quat::IDENTITY, Vec3::ONE, white),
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
    let stats = r.take_scene_stats();
    (gpu.read(target), stats)
}

#[test]
fn far_instances_draw_by_simpler_levels_and_look_the_same() {
    // Casting, each instance placed on its own; and not, the batch drawn
    // in runs.
    for shadows in [true, false] {
        let (whole, plain) = drawn(&mut CpuRaster::new(), 1.0, false, shadows);
        assert_eq!(plain.simpler, 0);
        let (off, none) = drawn(&mut CpuRaster::new(), 0.0, true, shadows);
        assert_eq!(none.simpler, 0);
        assert_eq!(off, whole);
        // Strict, the far ones simpler and the nearest whole.
        let (strict, few) = drawn(&mut CpuRaster::new(), 0.02, true, shadows);
        assert!(few.simpler >= 4 && few.simpler < 16, "{few:?}");
        // Within a pixel's error, every one simpler, and a few pixels'
        // shading apart at most.
        let (on, stats) = drawn(&mut CpuRaster::new(), 1.0, true, shadows);
        assert_eq!(stats.simpler, 16, "{stats:?}");
        for px in [&strict, &on] {
            let off_by = differing(px, &whole, 12);
            assert!(off_by * 100 < (W * H) as usize, "{shadows}: {off_by}");
        }
    }
}

#[test]
fn levels_that_do_not_fit_the_mesh_are_refused() {
    let mut gpu = CpuRaster::new();
    viso_render::scene3d::link_for(&gpu);
    let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
    let (vertices, indices) = sphere(8);
    let ball = r.create_scene_mesh(&mut gpu, &vertices, &indices);
    let positions: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
    let mut made = lods(&positions, &indices, 2);
    assert!(!r.set_scene_mesh_lods(&mut gpu, Shape::Cube.into(), &made));
    made[0].indices[0] = vertices.len() as u32;
    assert!(!r.set_scene_mesh_lods(&mut gpu, ball, &made));
    made[0].indices.truncate(2);
    assert!(!r.set_scene_mesh_lods(&mut gpu, ball, &made));
    // Set, replaced, cleared, and gone with the mesh: its ids handed out
    // again.
    let good = lods(&positions, &indices, 2);
    assert!(r.set_scene_mesh_lods(&mut gpu, ball, &good));
    assert!(r.set_scene_mesh_lods(&mut gpu, ball, &good));
    assert!(r.set_scene_mesh_lods(&mut gpu, ball, &[]));
    assert!(r.set_scene_mesh_lods(&mut gpu, ball, &good));
    r.release_scene_mesh(&mut gpu, ball);
    let again = r.create_scene_mesh(&mut gpu, &vertices, &indices);
    assert!(r.set_scene_mesh_lods(&mut gpu, again, &good));
}

#[test]
fn instances_near_a_levels_switch_crossfade_without_holes() {
    for shadows in [true, false] {
        let (whole, _) = drawn(&mut CpuRaster::new(), 1.0, false, shadows);
        let (on, stats) = drawn(&mut CpuRaster::new(), 0.1, true, shadows);
        assert!(stats.crossfading > 0, "{stats:?}");
        let off_by = differing(&on, &whole, 12);
        assert!(off_by * 100 < (W * H) as usize, "{shadows}: {off_by}");
        // Each copy draws the pixels the other drops: no background shows
        // through where a sphere was.
        let bare = |px: &[u8]| {
            px.as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[..3] == [0; 3])
                .count()
        };
        assert!(
            bare(&on).abs_diff(bare(&whole)) * 500 < (W * H) as usize,
            "{shadows}"
        );
    }
}

struct Levels;

impl Draw for Levels {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let (px, stats) = drawn(gpu, 0.1, true, true);
        assert!(stats.simpler > 0 && stats.crossfading > 0, "{stats:?}");
        px
    }
}

#[test]
fn simpler_levels_draw_alike_on_every_device_here() {
    let cpu = Levels.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Levels) {
        let off = differing(&cpu, &px, 6);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

/// How a test's spheres reach the frame.
#[derive(Clone, Copy, Debug)]
enum Held {
    Group,
    Bodies,
}

/// Two long rows of small spheres running far away, held in a retained
/// group or a body set: the picture, and what the frame counted.
fn far_rows<B: Device>(
    gpu: &mut B,
    lod_pixels: f32,
    levels: bool,
    held: Held,
) -> (Vec<u8>, SceneStats) {
    use std::sync::Arc;
    use viso_render::scene3d::{SceneBodies, SceneGroup};
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "lods",
    });
    let (vertices, indices) = sphere(12);
    let ball: MeshId = r.create_scene_mesh(gpu, &vertices, &indices);
    if levels {
        let positions: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
        assert!(r.set_scene_mesh_lods(gpu, ball, &lods(&positions, &indices, 4)));
    }
    let clay = r.create_scene_material(
        gpu,
        &Material {
            base_color: LinearStraight::new(0.8, 0.5, 0.3, 1.0),
            roughness: 0.6,
            ..Material::default()
        },
    );
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 1.5, 6.0),
        target: vec3(0.0, 0.5, -10.0),
        ..Camera::default()
    };
    f.post = Post::NONE;
    f.lod_pixels = lod_pixels;
    let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
    let placed = (0..600).map(|k| {
        let z = 2.0 - (k / 2) as f32 * 2.0;
        let x = if k % 2 == 0 { -1.5 } else { 1.5 };
        instance(vec3(x, 1.0, z), Quat::IDENTITY, Vec3::splat(0.5), white)
    });
    let mut bodies = SceneBodies::new();
    match held {
        Held::Group => {
            let mut group = SceneGroup::new();
            for i in placed {
                group.push_with(ball, clay, i);
            }
            f.push_group(&Arc::new(group));
        }
        Held::Bodies => {
            for (key, i) in placed.enumerate() {
                bodies.put(key as u32, ball, clay, 0, i);
            }
            f.push_bodies(&mut bodies);
        }
    }
    f.push_with(
        Shape::Plane,
        clay,
        instance(Vec3::ZERO, Quat::IDENTITY, vec3(40.0, 1.0, 1400.0), white),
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
    let stats = r.take_scene_stats();
    (gpu.read(target), stats)
}

#[test]
fn a_groups_runs_and_a_sets_pages_draw_by_simpler_levels_far_away() {
    for held in [Held::Group, Held::Bodies] {
        let (whole, plain) = far_rows(&mut CpuRaster::new(), 1.0, false, held);
        assert_eq!(plain.simpler, 0, "{held:?}");
        let (off, none) = far_rows(&mut CpuRaster::new(), 0.0, true, held);
        assert_eq!(none.simpler, 0, "{held:?}");
        assert_eq!(off, whole, "{held:?}");
        let (on, stats) = far_rows(&mut CpuRaster::new(), 0.2, true, held);
        // The far runs or pages simpler, the near whole.
        assert!(
            stats.simpler >= 200 && stats.simpler < 600,
            "{held:?} {stats:?}"
        );
        let off_by = differing(&on, &whole, 12);
        assert!(off_by * 100 < (W * H) as usize, "{held:?}: {off_by}");
    }
}

struct Rows(Held);

impl Draw for Rows {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        far_rows(gpu, 0.2, true, self.0).0
    }
}

#[test]
fn simpler_runs_and_pages_draw_alike_on_every_device_here() {
    for held in [Held::Group, Held::Bodies] {
        let cpu = Rows(held).draw(&mut CpuRaster::new());
        for (device, px) in on_devices(&Rows(held)) {
            let off = differing(&cpu, &px, 8);
            assert!(
                off * 100 < (W * H) as usize,
                "{held:?}: {off} pixels differ between the CPU raster and {device}"
            );
        }
    }
}

/// A row of spheres (or, for `true`, cubes in their places) on the ground
/// for each of `parts`, held in a retained group drawn in that part of the
/// pixels, the sun casting.
fn crossfaded<B: Device>(gpu: &mut B, parts: &[(bool, Dither)]) -> Vec<u8> {
    use std::sync::Arc;
    use viso_render::scene3d::SceneGroup;
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "crossfade",
    });
    let (vertices, indices) = sphere(12);
    let ball: MeshId = r.create_scene_mesh(gpu, &vertices, &indices);
    let clay = r.create_scene_material(
        gpu,
        &Material {
            base_color: LinearStraight::new(0.8, 0.5, 0.3, 1.0),
            roughness: 0.6,
            ..Material::default()
        },
    );
    let slate = r.create_scene_material(
        gpu,
        &Material {
            base_color: LinearStraight::new(0.2, 0.3, 0.8, 1.0),
            roughness: 0.8,
            ..Material::default()
        },
    );
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 2.0, 6.0),
        target: vec3(0.0, 0.5, -4.0),
        ..Camera::default()
    };
    f.post = Post::NONE;
    let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
    for &(cubes, dither) in parts {
        let mut group = SceneGroup::new();
        for k in 0..12 {
            let z = 2.0 - (k / 2) as f32 * 1.5;
            let x = if k % 2 == 0 { -1.2 } else { 1.2 };
            let i = instance(vec3(x, 0.6, z), Quat::IDENTITY, Vec3::splat(0.5), white);
            if cubes {
                group.push_with(Shape::Cube, slate, i);
            } else {
                group.push_with(ball, clay, i);
            }
        }
        f.push_group_dithered(&Arc::new(group), dither);
    }
    f.push_with(
        Shape::Plane,
        clay,
        instance(Vec3::ZERO, Quat::IDENTITY, vec3(40.0, 1.0, 40.0), white),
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

#[test]
fn a_groups_crossfade_with_its_stand_in_leaves_no_hole_and_one_shadow() {
    let whole = crossfaded(&mut CpuRaster::new(), &[(false, Dither::ALL)]);
    for share in [0.1, 0.5, 0.8] {
        let (from, to) = Dither::crossfade(share);
        // Crossfading into the same spheres draws them whole, shadow and
        // all: each pixel from one side, the shadow cast by one.
        let same = crossfaded(&mut CpuRaster::new(), &[(false, from), (false, to)]);
        assert_eq!(same, whole, "{share}");
    }
    // Into cubes: the spheres' share of the pixels shows each.
    let slate = |px: &[u8]| {
        px.as_chunks::<4>()
            .0
            .iter()
            .filter(|p| p[0] > p[2] + 30)
            .count()
    };
    let cubes = slate(&crossfaded(&mut CpuRaster::new(), &[(true, Dither::ALL)]));
    assert!(cubes > 300, "{cubes}");
    for share in [0.25, 0.5, 0.75] {
        let (from, to) = Dither::crossfade(share);
        let px = crossfaded(&mut CpuRaster::new(), &[(false, from), (true, to)]);
        let got = slate(&px) as f32 / cubes as f32;
        assert!((got - share).abs() < 0.15, "{share}: {got}");
    }
    // A part of none draws nothing; all of it draws as `push_group`.
    let (all, none) = Dither::crossfade(0.0);
    assert!(none.is_empty() && all == Dither::ALL);
    assert_eq!(
        crossfaded(&mut CpuRaster::new(), &[(false, all), (true, none)]),
        whole
    );
}

struct Crossfade;

impl Draw for Crossfade {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let (from, to) = Dither::crossfade(0.5);
        crossfaded(gpu, &[(false, from), (true, to)])
    }
}

#[test]
fn a_groups_crossfade_draws_alike_on_every_device_here() {
    let cpu = Crossfade.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Crossfade) {
        let off = differing(&cpu, &px, 6);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
