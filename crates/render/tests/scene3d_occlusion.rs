//! Occlusion culling leaves undrawn what lies wholly behind a frame's
//! large opaque instances, and nothing else: the picture is the same with
//! it as without; a wall culls what it hides, a one-sided wall seen from
//! behind and a glass one nothing; a large mesh occludes by the triangles
//! given for it; and each GPU device here draws alike.

#![cfg(not(target_arch = "wasm32"))]

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{
    Camera, Material, MeshId, Post, SceneFrame, SceneStats, SceneVertex, Shadows, Shape, instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// What the wall is.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Wall {
    /// A cube, opaque.
    Solid,
    /// A cube of glass.
    Glass,
    /// A plane facing away from the camera.
    Backwards,
    /// A mesh of many triangles, occluding by a box given for it.
    Fine,
    /// The same, given no occluder: too many triangles of its own.
    FineAlone,
}

/// A grid `n` cells a side over `-1..1` in `xy`, facing `+z`, and a box
/// just inside it standing in for it.
fn fine(n: u32) -> (Vec<SceneVertex>, Vec<u32>) {
    let mut vertices = Vec::new();
    let mut indices = Vec::new();
    for y in 0..=n {
        for x in 0..=n {
            let (u, v) = (x as f32 / n as f32, y as f32 / n as f32);
            vertices.push(SceneVertex {
                position: [u * 2.0 - 1.0, v * 2.0 - 1.0, 0.0],
                normal: [0.0, 0.0, 1.0],
                uv: [u, v],
                ..SceneVertex::default()
            });
        }
    }
    for y in 0..n {
        for x in 0..n {
            let i = y * (n + 1) + x;
            indices.extend([i, i + 1, i + n + 2, i, i + n + 2, i + n + 1]);
        }
    }
    (vertices, indices)
}

/// Seen down `-z`: a ground, a wall across the middle and a crowd of
/// spheres behind it, and a few beside it in view; the picture, and what
/// the frame counted.
fn drawn<B: Device>(
    gpu: &mut B,
    wall: Wall,
    culling: bool,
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
        label: "occluded",
    });
    let gray = r.create_scene_material(
        gpu,
        &Material {
            base_color: LinearStraight::new(0.6, 0.6, 0.6, 1.0),
            metallic: 0.0,
            roughness: 0.8,
            ..Material::default()
        },
    );
    let glass = r.create_scene_material(
        gpu,
        &Material {
            transmission: 1.0,
            roughness: 0.05,
            ..Material::default()
        },
    );
    let (vertices, indices) = fine(48);
    let grid: MeshId = r.create_scene_mesh(gpu, &vertices, &indices);
    if wall == Wall::Fine {
        let inside = [
            [-0.99, -0.99, 0.0],
            [0.99, -0.99, 0.0],
            [0.99, 0.99, 0.0],
            [-0.99, 0.99, 0.0],
        ];
        assert!(r.set_scene_mesh_occluder(grid, Some((&inside, &[0, 1, 2, 0, 2, 3]))));
    }
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 1.5, 10.0),
        target: vec3(0.0, 1.0, 0.0),
        ..Camera::default()
    };
    f.lighting.direction = vec3(0.3, 1.0, 0.6).normalize();
    f.lighting.shadows = Shadows {
        strength: if shadows { 1.0 } else { 0.0 },
        ..Shadows::default()
    };
    f.post = Post::NONE;
    f.occlusion_culling = culling;
    let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
    f.push_with(
        Shape::Plane,
        gray,
        instance(Vec3::ZERO, Quat::IDENTITY, vec3(20.0, 1.0, 20.0), white),
    );
    let at = vec3(0.0, 2.0, 2.0);
    let size = vec3(4.0, 2.0, 0.2);
    match wall {
        Wall::Solid | Wall::Glass => f.push_with(
            Shape::Cube,
            if wall == Wall::Glass { glass } else { gray },
            instance(at, Quat::IDENTITY, size, white),
        ),
        Wall::Backwards => f.push_with(
            Shape::Plane,
            gray,
            instance(
                at,
                Quat::from_axis_angle(vec3(1.0, 0.0, 0.0), -core::f32::consts::FRAC_PI_2),
                vec3(4.0, 1.0, 2.0),
                white,
            ),
        ),
        Wall::Fine | Wall::FineAlone => f.push_with(
            grid,
            gray,
            instance(at, Quat::IDENTITY, vec3(4.0, 2.0, 1.0), white),
        ),
    }
    let colors = [
        LinearStraight::new(0.9, 0.2, 0.1, 1.0),
        LinearStraight::new(0.1, 0.7, 0.2, 1.0),
    ];
    for k in 0..40 {
        let (x, z) = ((k % 8) as f32 * 0.8 - 2.8, -((k / 8) as f32) * 0.9 - 0.5);
        f.push_with(
            Shape::Sphere,
            gray,
            instance(
                vec3(x, 1.0, z),
                Quat::IDENTITY,
                vec3(0.3, 0.3, 0.3),
                colors[k % 2],
            ),
        );
    }
    for x in [-6.0, 6.0] {
        f.push_with(
            Shape::Sphere,
            gray,
            instance(
                vec3(x, 1.0, -1.0),
                Quat::IDENTITY,
                vec3(0.5, 0.5, 0.5),
                colors[0],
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
    let stats = r.take_scene_stats();
    (gpu.read(target), stats)
}

#[test]
fn a_wall_culls_what_it_hides_and_the_picture_keeps() {
    let (off, plain) = drawn(&mut CpuRaster::new(), Wall::Solid, false, false);
    let (on, stats) = drawn(&mut CpuRaster::new(), Wall::Solid, true, false);
    assert_eq!(plain.occluded, 0);
    // The wall, the ground and the nearest spheres.
    assert!(stats.occluders >= 2, "{stats:?}");
    // Most of the crowd is behind the wall; the spheres beside it are not.
    assert!(stats.occluded >= 30, "{stats:?}");
    assert!(
        stats.instances + stats.occluded == plain.instances,
        "{stats:?} {plain:?}"
    );
    assert_eq!(on, off);
}

#[test]
fn the_shadows_keep_while_their_casters_are_culled() {
    let (off, _) = drawn(&mut CpuRaster::new(), Wall::Solid, false, true);
    let (on, stats) = drawn(&mut CpuRaster::new(), Wall::Solid, true, true);
    assert!(stats.occluded >= 30, "{stats:?}");
    // The cascades fit to fewer receivers: a texel's shift at most.
    let off_by = differing(&on, &off, 24);
    assert!(off_by * 200 < (W * H) as usize, "{off_by}");
}

#[test]
fn a_wall_seen_through_or_from_behind_culls_nothing_behind_it() {
    for wall in [Wall::Glass, Wall::Backwards] {
        let (off, _) = drawn(&mut CpuRaster::new(), wall, false, false);
        let (on, stats) = drawn(&mut CpuRaster::new(), wall, true, false);
        // The ground alone occludes, hiding nothing standing on it.
        assert_eq!(stats.occluded, 0, "{wall:?}: {stats:?}");
        assert_eq!(on, off, "{wall:?}");
    }
}

#[test]
fn a_fine_mesh_occludes_by_what_is_given_for_it() {
    let (_, alone) = drawn(&mut CpuRaster::new(), Wall::FineAlone, true, false);
    assert_eq!(alone.occluded, 0, "{alone:?}");
    let (off, _) = drawn(&mut CpuRaster::new(), Wall::Fine, false, false);
    let (on, stats) = drawn(&mut CpuRaster::new(), Wall::Fine, true, false);
    assert!(stats.occluded >= 30, "{stats:?}");
    assert_eq!(on, off);
}

struct Culled;

impl Draw for Culled {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let (mut px, stats) = drawn(gpu, Wall::Solid, true, true);
        assert!(stats.occluded >= 30, "{stats:?}");
        px.extend(drawn(gpu, Wall::Solid, false, true).0);
        px
    }
}

#[test]
fn culled_frames_draw_alike_on_every_device_here() {
    let cpu = Culled.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Culled) {
        let off = differing(&cpu, &px, 6);
        assert!(
            off * 100 < (2 * W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
