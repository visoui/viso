//! Impostors: a mesh's baked pictures drawn as a quad facing the eye, lit
//! as the mesh is, its colors where the mesh has them from every side
//! about it, its shadow the mesh's; a mesh's farthest level, pushed, in a
//! group or in a body set, let go of with the impostor; and each GPU
//! device here draws alike.

#![cfg(not(target_arch = "wasm32"))]

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::model::{ImageKind, ModelImage};
use viso_render::scene3d::{
    Camera, ImpostorLook, Material, MaterialMaps, Post, SceneBodies, SceneFrame, SceneGroup,
    SceneStats, SceneVertex, Shadows, Shape, bake_impostor, instance, lods,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 72;
const SLOT: SceneSlot = SceneSlot(0);

/// A sphere of `rings` rings and twice as many columns, unit radius, its
/// foot at the origin.
fn sphere(rings: u32) -> (Vec<SceneVertex>, Vec<u32>) {
    let cols = rings * 2;
    let mut vertices = Vec::new();
    for i in 0..=rings {
        let phi = core::f32::consts::PI * i as f32 / rings as f32;
        for j in 0..=cols {
            let theta = core::f32::consts::TAU * j as f32 / cols as f32;
            let n = [phi.sin() * theta.cos(), phi.cos(), phi.sin() * theta.sin()];
            vertices.push(SceneVertex {
                position: [n[0], n[1] + 1.0, n[2]],
                normal: n,
                uv: [j as f32 / cols as f32, i as f32 / rings as f32],
                tangent: [-theta.sin(), 0.0, theta.cos(), 1.0],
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

/// A map of four bands around: red, green, blue, white.
fn bands() -> ModelImage {
    let colors = [[255, 40, 40], [40, 255, 40], [40, 40, 255], [255, 255, 255]];
    let mut rgba = Vec::new();
    for _ in 0..4 {
        for x in 0..16 {
            let c = colors[x / 4];
            rgba.extend([c[0], c[1], c[2], 255]);
        }
    }
    ModelImage {
        width: 16,
        height: 4,
        rgba,
        kind: ImageKind::Color,
        mips: Vec::new(),
        encoded: None,
    }
}

/// The banded sphere seen from `eye`, drawn whole or by its impostor, on
/// a ground: the picture, and what the frame counted.
fn drawn<B: Device>(gpu: &mut B, eye: Vec3, impostor: bool) -> (Vec<u8>, SceneStats) {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "impostors",
    });
    let (vertices, indices) = sphere(24);
    let surface = Material {
        roughness: 0.7,
        ..Material::default()
    };
    let maps = MaterialMaps {
        color: Some(bands()),
        ..MaterialMaps::default()
    };
    let (mesh, material) = if impostor {
        let map = bands();
        let look = ImpostorLook {
            color: Some(&map),
            ..ImpostorLook::default()
        };
        let baked = bake_impostor(&vertices, &indices, &look, 12, 64).expect("baked");
        r.create_scene_impostor(gpu, &baked, &surface)
            .expect("made")
    } else {
        let mesh = r.create_scene_mesh(gpu, &vertices, &indices);
        let material = r
            .create_scene_material_mapped(gpu, &surface, &maps)
            .expect("mapped");
        (mesh, material)
    };
    let ground = r.create_scene_material(
        gpu,
        &Material {
            base_color: LinearStraight::new(0.6, 0.6, 0.6, 1.0),
            ..Material::default()
        },
    );
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye,
        target: vec3(0.0, 1.0, 0.0),
        ..Camera::default()
    };
    f.post = Post::NONE;
    f.lighting.direction = vec3(0.4, 1.0, 0.3).normalize();
    f.lighting.shadows = Shadows::default();
    let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
    f.push_with(
        Shape::Plane,
        ground,
        instance(Vec3::ZERO, Quat::IDENTITY, vec3(20.0, 1.0, 20.0), white),
    );
    f.push_with(
        mesh,
        material,
        instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, white),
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
fn an_impostor_looks_as_its_mesh_does_from_every_side() {
    for eye in [
        vec3(0.0, 1.5, 6.0),
        vec3(6.0, 2.0, 0.0),
        vec3(-4.0, 3.0, -4.0),
        vec3(1.0, 6.0, 2.0),
    ] {
        let (mesh, _) = drawn(&mut CpuRaster::new(), eye, false);
        let (imp, stats) = drawn(&mut CpuRaster::new(), eye, true);
        assert_eq!(stats.draws, 2, "{stats:?}");
        let off = differing(&mesh, &imp, 40);
        assert!(off * 100 < (W * H) as usize * 4, "{eye:?}: {off}");
    }
}

/// How many pixels of the ground about the sphere's foot are in shadow.
fn shaded(px: &[u8]) -> usize {
    px.as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .filter(|(i, p)| {
            // Bluish dark grey: the sky's light alone.
            let (b, g, r) = (p[0], p[1], p[2]);
            (*i as u32) / W > H / 2 && b > r && b > 20 && r > 10 && g > 20 && b < 90
        })
        .count()
}

#[test]
fn an_impostor_casts_its_meshs_shadow() {
    let eye = vec3(0.0, 4.0, 7.0);
    let (mesh, _) = drawn(&mut CpuRaster::new(), eye, false);
    let (imp, _) = drawn(&mut CpuRaster::new(), eye, true);
    let (a, b) = (shaded(&mesh), shaded(&imp));
    assert!(a > 20 && b.abs_diff(a) * 4 < a, "{a} {b}");
}

struct Far;

impl Draw for Far {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        drawn(gpu, vec3(-4.0, 3.0, 4.0), true).0
    }
}

#[test]
fn impostors_draw_alike_on_every_device_here() {
    let cpu = Far.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Far) {
        let off = differing(&cpu, &px, 10);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

/// How a test's spheres reach the frame.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Held {
    Pushed,
    Group,
    Bodies,
}

/// What a row's spheres are drawn by.
#[derive(Clone, Copy, Debug, PartialEq)]
enum By {
    Whole,
    Levels,
    Impostor,
    /// Its impostor set, then let go of.
    Released,
}

/// Two rows of spheres running far away: the picture, and what the frame
/// counted.
fn far_rows<B: Device>(gpu: &mut B, by: By, held: Held) -> (Vec<u8>, SceneStats) {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "impostor-rows",
    });
    let (vertices, indices) = sphere(16);
    let ball = r.create_scene_mesh(gpu, &vertices, &indices);
    let surface = Material {
        base_color: LinearStraight::new(0.8, 0.5, 0.3, 1.0),
        roughness: 0.6,
        ..Material::default()
    };
    let clay = r.create_scene_material(gpu, &surface);
    if by != By::Whole {
        let positions: Vec<[f32; 3]> = vertices.iter().map(|v| v.position).collect();
        assert!(r.set_scene_mesh_lods(gpu, ball, &lods(&positions, &indices, 3)));
    }
    if matches!(by, By::Impostor | By::Released) {
        let look = ImpostorLook {
            base_color: surface.base_color,
            ..ImpostorLook::default()
        };
        let baked = bake_impostor(&vertices, &indices, &look, 8, 32).unwrap();
        let tinted = Material {
            base_color: LinearStraight::new(1.0, 1.0, 1.0, 1.0),
            ..surface
        };
        let (quad, paint) = r.create_scene_impostor(gpu, &baked, &tinted).unwrap();
        assert!(r.set_scene_mesh_impostor(ball, Some(quad)));
        assert!(
            !r.set_scene_mesh_impostor(quad, Some(ball)),
            "not an impostor's"
        );
        if by == By::Released {
            r.release_scene_mesh(gpu, quad);
            r.release_scene_material(gpu, paint);
        }
    }
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 1.5, 6.0),
        target: vec3(0.0, 0.5, -10.0),
        ..Camera::default()
    };
    f.post = Post::NONE;
    f.lod_pixels = 1.0;
    let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
    let placed = (0..300).map(|k| {
        let z = 2.0 - (k / 2) as f32 * 3.0;
        let x = if k % 2 == 0 { -1.5 } else { 1.5 };
        instance(vec3(x, 0.0, z), Quat::IDENTITY, Vec3::splat(0.5), white)
    });
    let mut bodies = SceneBodies::new();
    match held {
        Held::Pushed => {
            for i in placed {
                f.push_with(ball, clay, i);
            }
        }
        Held::Group => {
            let mut group = SceneGroup::new();
            for i in placed {
                group.push_with(ball, clay, i);
            }
            f.push_group(&std::sync::Arc::new(group));
        }
        Held::Bodies => {
            for (key, i) in placed.enumerate() {
                let cell = (i.rows[2][3] / -12.0) as u32;
                bodies.put(key as u32, ball, clay, cell, i);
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
fn far_instances_are_drawn_by_their_meshs_impostor() {
    for held in [Held::Pushed, Held::Group, Held::Bodies] {
        let (whole, _) = far_rows(&mut CpuRaster::new(), By::Whole, held);
        let (levels, _) = far_rows(&mut CpuRaster::new(), By::Levels, held);
        let (imp, stats) = far_rows(&mut CpuRaster::new(), By::Impostor, held);
        assert!(stats.simpler > 0, "{held:?} {stats:?}");
        // The impostor drawn far away, all but the same.
        let changed = differing(&imp, &levels, 4);
        assert!(changed > 0, "{held:?}: the impostor was not drawn");
        let off = differing(&imp, &whole, 24);
        assert!(off * 100 < (W * H) as usize * 2, "{held:?}: {off}");
        // Let go of, the levels again.
        let (gone, _) = far_rows(&mut CpuRaster::new(), By::Released, held);
        assert_eq!(gone, levels, "{held:?}");
    }
}

struct Rows;

impl Draw for Rows {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        far_rows(gpu, By::Impostor, Held::Pushed).0
    }
}

#[test]
fn impostor_levels_draw_alike_on_every_device_here() {
    let cpu = Rows.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Rows) {
        let off = differing(&cpu, &px, 10);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
