//! Body sets in the 3D scene lane: rows the renderer keeps across frames.
//! A set draws what the same instances pushed with the frame draw; a fill
//! uploads only the pages written since the last that it draws; a page out
//! of view is culled and not written; a row's motion is drawn back by the
//! frame's lag; and a set no frame holds is let go of.

mod devices;

use std::sync::Arc;

use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{
    BODY_PAGE, Camera, MaterialId, SceneBodies, SceneFrame, SceneGroup, SceneInstance, SceneVertex,
    Shadows, Shape, instance,
};
use viso_render::{Border, Primitive, Quad, Rect, Renderer, Rgba, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 96;
const CLEAR: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const SLOT: SceneSlot = SceneSlot(0);

struct Kit {
    gpu: CpuRaster,
    surface: SurfaceId,
    r: Renderer,
}

impl Kit {
    fn new() -> Kit {
        let mut gpu = CpuRaster::new();
        let surface = gpu.create_surface(RawWindowHandle::Headless, W, H);
        let format = gpu.surface_format(surface);
        let mut r = Renderer::new(&mut gpu, format);
        r.set_surface_size([W as f32, H as f32], 1.0);
        Kit { gpu, surface, r }
    }

    fn present(&mut self, revision: u64) -> Vec<u8> {
        let stream = vec![
            Primitive::Quad(Quad {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: W as f32,
                    h: H as f32,
                },
                color: Rgba::new(0.0, 0.0, 0.0, 1.0),
                radius: 0.0,
                border: Border::NONE,
            }),
            Primitive::Scene(SceneDraw {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: W as f32,
                    h: H as f32,
                },
                slot: SLOT,
                revision,
                mask: None,
            }),
        ];
        self.r.upload(&mut self.gpu, &stream);
        self.r
            .submit(&mut self.gpu, self.surface, CLEAR, [W as f32, H as f32]);
        self.gpu.read_pixels_bgra8(self.surface)
    }
}

fn at(px: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * W + x) * 4) as usize;
    [px[i + 2], px[i + 1], px[i]]
}

/// A cube on a ground slab and a sphere beside it.
fn content() -> Vec<(Shape, SceneInstance)> {
    let white = LinearStraight::new(0.8, 0.8, 0.8, 1.0);
    let red = LinearStraight::new(0.9, 0.1, 0.1, 1.0);
    vec![
        (
            Shape::Cube,
            instance(Vec3::ZERO, Quat::IDENTITY, vec3(0.6, 0.6, 0.6), white),
        ),
        (
            Shape::Cube,
            instance(
                vec3(0.0, -0.8, 0.0),
                Quat::IDENTITY,
                vec3(4.0, 0.2, 4.0),
                white,
            ),
        ),
        (
            Shape::Sphere,
            instance(
                vec3(1.5, 0.0, 1.0),
                Quat::IDENTITY,
                vec3(0.4, 0.4, 0.4),
                red,
            ),
        ),
    ]
}

fn frame(shadows: Shadows) -> SceneFrame {
    let mut frame = SceneFrame::new();
    frame.camera = Camera {
        eye: vec3(0.0, 4.0, 6.0),
        target: Vec3::ZERO,
        ..Camera::default()
    };
    frame.background = LinearStraight::new(0.0, 0.0, 1.0, 1.0);
    frame.lighting.direction = vec3(-1.0, 1.2, 0.0);
    frame.lighting.shadows = shadows;
    frame
}

fn pushed(k: &mut Kit, shadows: Shadows) {
    let mut f = frame(shadows);
    for (shape, i) in content() {
        f.push(shape, i);
    }
    k.r.swap_scene(SLOT, &mut f);
}

fn bodies() -> SceneBodies {
    let mut bodies = SceneBodies::new();
    for (key, (shape, i)) in content().into_iter().enumerate() {
        bodies.put(key as u32, shape, MaterialId::LIT, 0, i);
    }
    bodies
}

fn drawn(k: &mut Kit, bodies: &mut SceneBodies, shadows: Shadows, lag: f32) {
    let mut f = frame(shadows);
    f.lag = lag;
    f.push_bodies(bodies);
    k.r.swap_scene(SLOT, &mut f);
}

#[test]
fn a_set_draws_what_its_instances_pushed_draw() {
    for shadows in [Shadows::NONE, Shadows::default()] {
        // Shadowed, as a group of the same instances: the cascades fit
        // the boxes of the draws, a page's or a group run's.
        let mut a = Kit::new();
        if shadows == Shadows::NONE {
            pushed(&mut a, shadows);
        } else {
            let mut group = SceneGroup::new();
            for (shape, i) in content() {
                group.push(shape, i);
            }
            let mut f = frame(shadows);
            f.push_group(&Arc::new(group));
            a.r.swap_scene(SLOT, &mut f);
        }
        let expected = a.present(1);
        let mut b = Kit::new();
        drawn(&mut b, &mut bodies(), shadows, 0.0);
        let px = b.present(1);
        let apart = px
            .chunks(4)
            .zip(expected.chunks(4))
            .filter(|(a, b)| a != b)
            .count();
        assert_eq!(apart, 0, "{shadows:?}: pixel for pixel");
        let stats = b.r.take_scene_stats();
        assert_eq!((stats.bodies, stats.bodies_culled), (3, 0));
        // One draw per bucket: a mesh in a material.
        assert_eq!(stats.draws, 2, "{stats:?}");
    }
}

#[test]
fn a_fill_uploads_only_the_pages_written_since_the_last() {
    let mut k = Kit::new();
    let mut set = SceneBodies::new();
    let white = LinearStraight::new(0.8, 0.8, 0.8, 1.0);
    let n = BODY_PAGE * 4;
    let box_at = |i: usize, y: f32| {
        let (x, z) = ((i % 16) as f32 * 0.3 - 2.4, (i / 16) as f32 * 0.3 - 1.2);
        instance(vec3(x, y, z), Quat::IDENTITY, Vec3::splat(0.1), white)
    };
    for i in 0..n {
        set.put(i as u32, Shape::Cube, MaterialId::LIT, 0, box_at(i, 0.0));
    }
    drawn(&mut k, &mut set, Shadows::NONE, 0.0);
    k.present(1);
    let first = k.r.take_scene_stats();
    // The rows once, and the placeholder instance of the screen passes.
    let row = SceneInstance::SIZE as u64;
    assert_eq!(first.uploaded, (n as u64 + 1) * row, "{first:?}");
    // Nothing written: nothing but the placeholder.
    drawn(&mut k, &mut set, Shadows::NONE, 0.0);
    k.present(2);
    assert_eq!(k.r.take_scene_stats().uploaded, row);
    // One row of the third page written, and the same row set to what it
    // holds: that page only.
    set.put(
        2 * BODY_PAGE as u32 + 5,
        Shape::Cube,
        MaterialId::LIT,
        0,
        box_at(69, 0.5),
    );
    set.put(7, Shape::Cube, MaterialId::LIT, 0, box_at(7, 0.0));
    drawn(&mut k, &mut set, Shadows::NONE, 0.0);
    k.present(3);
    let stats = k.r.take_scene_stats();
    assert_eq!(stats.uploaded, (BODY_PAGE as u64 + 1) * row, "{stats:?}");
    assert_eq!(stats.bodies, n as u32);
    // A body removed: the last row moves into its place, its page and the
    // last are written.
    set.remove(3);
    assert_eq!(set.len(), n - 1);
    assert_eq!(set.get(n as u32 - 1), Some(&box_at(n - 1, 0.0)));
    drawn(&mut k, &mut set, Shadows::NONE, 0.0);
    k.present(4);
    let stats = k.r.take_scene_stats();
    assert_eq!(
        stats.uploaded,
        (2 * BODY_PAGE as u64 - 1 + 1) * row,
        "{stats:?}"
    );
    assert_eq!(stats.bodies, n as u32 - 1);
}

#[test]
fn what_a_set_draws_matches_what_it_was_set_to_after_removals() {
    let white = LinearStraight::new(0.8, 0.8, 0.8, 1.0);
    let box_at = |i: usize| {
        let (x, z) = ((i % 8) as f32 * 0.5 - 2.0, (i / 8) as f32 * 0.5 - 2.0);
        instance(vec3(x, 0.0, z), Quat::IDENTITY, Vec3::splat(0.2), white)
    };
    let mut set = SceneBodies::new();
    for i in 0..64 {
        set.put(i, Shape::Cube, MaterialId::LIT, 0, box_at(i as usize));
    }
    let mut k = Kit::new();
    drawn(&mut k, &mut set, Shadows::NONE, 0.0);
    k.present(1);
    // Every third gone, and some moved to a sphere: a bucket of their own.
    let mut f = frame(Shadows::NONE);
    for i in 0..64usize {
        if i % 3 == 0 {
            set.remove(i as u32);
        } else if i % 5 == 0 {
            set.put(i as u32, Shape::Sphere, MaterialId::LIT, 0, box_at(i));
            f.push(Shape::Sphere, box_at(i));
        } else {
            f.push(Shape::Cube, box_at(i));
        }
    }
    let mut expect = Kit::new();
    expect.r.swap_scene(SLOT, &mut f);
    let expected = expect.present(1);
    drawn(&mut k, &mut set, Shadows::NONE, 0.0);
    assert!(k.present(2) == expected, "pixel for pixel");
}

#[test]
fn a_page_out_of_view_is_culled() {
    let mut k = Kit::new();
    let red = LinearStraight::new(1.0, 0.0, 0.0, 1.0);
    let mut set = SceneBodies::new();
    // A page in view and a page far behind the camera.
    for i in 0..2 * BODY_PAGE {
        let z = if i < BODY_PAGE { 0.0 } else { 80.0 };
        let at = vec3((i % BODY_PAGE) as f32 * 0.1 - 1.6, 0.0, z);
        let box_ = instance(at, Quat::IDENTITY, Vec3::splat(0.05), red);
        set.put(i as u32, Shape::Cube, MaterialId::LIT, 0, box_);
    }
    drawn(&mut k, &mut set, Shadows::NONE, 0.0);
    k.present(1);
    let stats = k.r.take_scene_stats();
    assert_eq!(
        (stats.bodies, stats.bodies_culled, stats.draws),
        (BODY_PAGE as u32, BODY_PAGE as u32, 1)
    );
    // Only the page drawn is written, and the placeholder.
    let row = SceneInstance::SIZE as u64;
    assert_eq!(stats.uploaded, (BODY_PAGE as u64 + 1) * row);
}

#[test]
fn a_rows_motion_is_drawn_back_by_the_frames_lag() {
    let red = LinearStraight::new(0.9, 0.1, 0.1, 1.0);
    let moved = vec3(1.5, 0.0, 1.0);
    let step = vec3(-1.2, 0.0, 0.3);
    let draw_at = |lag: f32| {
        let mut f = frame(Shadows::NONE);
        let at = moved - step * lag;
        f.push(
            Shape::Sphere,
            instance(at, Quat::IDENTITY, Vec3::splat(0.4), red),
        );
        let mut k = Kit::new();
        k.r.swap_scene(SLOT, &mut f);
        k.present(1)
    };
    let mut row = instance(moved, Quat::IDENTITY, Vec3::splat(0.4), red);
    row.motion = [step.x, step.y, step.z, 0.0];
    let mut set = SceneBodies::new();
    set.put(0, Shape::Sphere, MaterialId::LIT, 0, row);
    let mut k = Kit::new();
    for (t, lag) in [0.0f32, 0.5, 1.0].into_iter().enumerate() {
        drawn(&mut k, &mut set, Shadows::NONE, lag);
        let px = k.present(t as u64 + 1);
        let expected = draw_at(lag);
        // The two place the sphere by different arithmetic: a pixel may
        // round apart.
        let apart = px
            .chunks(4)
            .zip(expected.chunks(4))
            .filter(|(a, b)| a.iter().zip(b.iter()).any(|(x, y)| x.abs_diff(*y) > 8))
            .count();
        assert!(apart <= 4, "lag {lag}: {apart} pixels apart");
    }
    // Between steps nothing is written.
    k.r.take_scene_stats();
    drawn(&mut k, &mut set, Shadows::NONE, 0.25);
    k.present(9);
    assert_eq!(k.r.take_scene_stats().uploaded, SceneInstance::SIZE as u64);
}

#[test]
fn a_set_no_frame_holds_is_let_go_of_and_uploaded_whole_when_held_again() {
    let mut k = Kit::new();
    let mut set = bodies();
    drawn(&mut k, &mut set, Shadows::NONE, 0.0);
    k.present(1);
    // A frame without it: the lane lets it go at the fill.
    let mut f = frame(Shadows::NONE);
    k.r.swap_scene(SLOT, &mut f);
    let px = k.present(2);
    let background = at(&px, 48, 48);
    assert!(background[2] > 200 && background[0] < 40, "{background:?}");
    k.r.take_scene_stats();
    drawn(&mut k, &mut set, Shadows::NONE, 0.0);
    k.present(3);
    let stats = k.r.take_scene_stats();
    assert_eq!(stats.bodies, 3);
    // Two buckets of whole pages' rows written as the rows they hold, and
    // the placeholder.
    assert_eq!(stats.uploaded, 4 * SceneInstance::SIZE as u64, "{stats:?}");
    // A cleared set draws nothing.

    set.clear();
    drawn(&mut k, &mut set, Shadows::NONE, 0.0);
    let px = k.present(4);
    assert_eq!(k.r.take_scene_stats().bodies, 0);
    let background = at(&px, 48, 48);
    assert!(background[2] > 200 && background[0] < 40, "{background:?}");
    k.r.release_scene(&mut k.gpu, SLOT);
}

/// A body walking from cluster to cluster leaves no bucket behind: the
/// set holds the buckets its bodies are in, and draws the same.
#[test]
fn a_set_lets_go_of_the_buckets_its_bodies_left() {
    let red = LinearStraight::new(0.9, 0.1, 0.1, 1.0);
    let row = |x: f32| instance(vec3(x, 0.0, 0.0), Quat::IDENTITY, Vec3::splat(0.4), red);
    let mut set = SceneBodies::new();
    set.put(0, Shape::Sphere, MaterialId::LIT, 0, row(0.0));
    set.put(1, Shape::Cube, MaterialId::LIT, 0, row(-1.5));
    let mut k = Kit::new();
    for cluster in 1..40u32 {
        let x = (cluster % 4) as f32 * 0.5;
        set.put(0, Shape::Sphere, MaterialId::LIT, cluster, row(x));
        assert_eq!(set.set().buckets(), 2, "at cluster {cluster}");
        drawn(&mut k, &mut set, Shadows::NONE, 0.0);
        let px = k.present(u64::from(cluster));
        let mut f = frame(Shadows::NONE);
        f.push(Shape::Sphere, row(x));
        f.push(Shape::Cube, row(-1.5));
        let mut fresh = Kit::new();
        fresh.r.swap_scene(SLOT, &mut f);
        assert_eq!(px, fresh.present(1), "at cluster {cluster}");
    }
    set.remove(1);
    assert_eq!(set.set().buckets(), 1);
}

/// A crowd of `n` cubes on a grid, most of them past the view's edges.
#[cfg(target_vendor = "apple")]
fn crowd(n: u32) -> SceneBodies {
    let mut bodies = SceneBodies::new();
    let side = (n as f32).sqrt().ceil() as u32;
    for k in 0..n {
        let (x, z) = ((k % side) as f32, (k / side) as f32);
        let at = vec3(x * 0.5 - side as f32 * 0.25, 0.0, -z * 0.5 + 2.0);
        let c = 0.3 + 0.6 * ((k * 37) % 11) as f32 / 10.0;
        let color = LinearStraight::new(c, 0.4, 1.0 - c, 1.0);
        let i = instance(at, Quat::IDENTITY, vec3(0.2, 0.2, 0.2), color);
        bodies.put(k, Shape::Cube, MaterialId::LIT, 0, i);
    }
    bodies
}

/// A crowd drawn culled by pages, then twice culled on the GPU, on one
/// device: the pictures match and the second kernel run starts over.
struct Crowd;

impl devices::Draw for Crowd {
    fn draw<B: devices::Device>(&self, gpu: &mut B) -> Vec<u8> {
        use viso_gpu::{TextureDesc, TextureFormat};
        if !gpu.caps().compute_dispatch || !gpu.caps().indirect_draw {
            return Vec::new();
        }
        let side = 128.0;
        let target = gpu.create_texture(&TextureDesc {
            width: 128,
            height: 128,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "crowd",
        });
        let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
        r.set_surface_size([side, side], 1.0);
        let mut bodies = crowd(4096);
        let mut draw = |r: &mut Renderer, gpu: &mut B, on: bool, revision: u64| {
            let mut f = frame(Shadows::default());
            f.gpu_cull = on;
            f.push_bodies(&mut bodies);
            r.swap_scene(SLOT, &mut f);
            let rect = Rect {
                x: 0.0,
                y: 0.0,
                w: side,
                h: side,
            };
            r.upload(
                gpu,
                &[Primitive::Scene(SceneDraw {
                    rect,
                    slot: SLOT,
                    revision,
                    mask: None,
                })],
            );
            r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [side, side]);
            gpu.read(target)
        };
        let pages = draw(&mut r, gpu, false, 1);
        let stats = r.take_scene_stats();
        assert_eq!(stats.compute_dispatches, 0);
        assert!(stats.bodies_culled > 0, "most of the crowd is out of view");
        let kernel = draw(&mut r, gpu, true, 2);
        let stats = r.take_scene_stats();
        assert_eq!(stats.gpu_culled_buckets, 1, "{stats:?}");
        // The arguments' reset, then the bucket's cull.
        assert_eq!(stats.compute_dispatches, 2);
        // Drawn again on the GPU, unchanged: the arguments start over.
        let again = draw(&mut r, gpu, true, 3);
        let off = |a: &[u8], b: &[u8]| {
            a.chunks(4)
                .zip(b.chunks(4))
                .filter(|(p, q)| p.iter().zip(q.iter()).any(|(x, y)| x.abs_diff(*y) > 2))
                .count()
        };
        assert!(pages.chunks(4).any(|p| p[2] > 60), "the crowd shows");
        assert_eq!(off(&pages, &kernel), 0);
        assert_eq!(off(&kernel, &again), 0);
        kernel
    }
}

/// A sphere of `rings × segments` quads about the origin, radius one.
fn dense_sphere(rings: u32, segments: u32) -> (Vec<SceneVertex>, Vec<u32>) {
    let mut vertices = Vec::new();
    for r in 0..=rings {
        let v = r as f32 / rings as f32;
        let (sp, cp) = (v * core::f32::consts::PI).sin_cos();
        for g in 0..=segments {
            let u = g as f32 / segments as f32;
            let (st, ct) = (u * core::f32::consts::TAU).sin_cos();
            let n = [sp * ct, cp, sp * st];
            vertices.push(SceneVertex {
                position: n,
                normal: n,
                uv: [u, v],
                tangent: [-st, 0.0, ct, 1.0],
            });
        }
    }
    let at = |r: u32, g: u32| r * (segments + 1) + g;
    let mut indices = Vec::new();
    for r in 0..rings {
        for g in 0..segments {
            let (a, b, c, d) = (at(r, g), at(r + 1, g), at(r + 1, g + 1), at(r, g + 1));
            indices.extend([a, c, b, a, d, c]);
        }
    }
    (vertices, indices)
}

/// A dense sphere placed twice, one in view and one across the view's edge,
/// drawn whole, then culled by clusters on the GPU: the pictures match.
struct Clustered;

impl devices::Draw for Clustered {
    fn draw<B: devices::Device>(&self, gpu: &mut B) -> Vec<u8> {
        use viso_gpu::{TextureDesc, TextureFormat};
        if !gpu.caps().compute_dispatch || !gpu.caps().indirect_draw {
            return Vec::new();
        }
        let side = 128.0;
        let target = gpu.create_texture(&TextureDesc {
            width: 128,
            height: 128,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "clustered",
        });
        let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
        r.set_surface_size([side, side], 1.0);
        let (vertices, indices) = dense_sphere(64, 128);
        assert!(indices.len() / 3 >= 4096, "large enough to cluster");
        let mesh = r.create_scene_mesh(gpu, &vertices, &indices);
        let color = LinearStraight::new(0.9, 0.5, 0.2, 1.0);
        let draw = |r: &mut Renderer, gpu: &mut B, on: bool, revision: u64| {
            let mut f = frame(Shadows::default());
            f.gpu_cull = on;
            f.push(
                mesh,
                instance(vec3(0.0, 0.5, 0.0), Quat::IDENTITY, Vec3::splat(1.5), color),
            );
            f.push(
                mesh,
                instance(vec3(3.2, 0.5, 0.0), Quat::IDENTITY, Vec3::splat(1.5), color),
            );
            r.swap_scene(SLOT, &mut f);
            let rect = Rect {
                x: 0.0,
                y: 0.0,
                w: side,
                h: side,
            };
            r.upload(
                gpu,
                &[Primitive::Scene(SceneDraw {
                    rect,
                    slot: SLOT,
                    revision,
                    mask: None,
                })],
            );
            r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [side, side]);
            gpu.read(target)
        };
        let whole = draw(&mut r, gpu, false, 1);
        let stats = r.take_scene_stats();
        assert_eq!(
            (stats.gpu_clustered_draws, stats.compute_dispatches),
            (0, 0)
        );
        let clustered = draw(&mut r, gpu, true, 2);
        let stats = r.take_scene_stats();
        // One placement a job: the arguments' reset, then each placement's.
        assert_eq!(stats.gpu_clustered_draws, 2, "{stats:?}");
        assert_eq!(stats.compute_dispatches, 3);
        assert_eq!(stats.culled, 0, "{stats:?}");
        let again = draw(&mut r, gpu, true, 3);
        let off = |a: &[u8], b: &[u8]| {
            a.chunks(4)
                .zip(b.chunks(4))
                .filter(|(p, q)| p.iter().zip(q.iter()).any(|(x, y)| x.abs_diff(*y) > 2))
                .count()
        };
        assert!(whole.chunks(4).any(|p| p[2] > 60), "the sphere shows");
        assert_eq!(off(&whole, &clustered), 0);
        assert_eq!(off(&clustered, &again), 0);
        clustered
    }
}

#[test]
fn a_large_mesh_culled_by_its_clusters_draws_what_it_draws_whole() {
    for (name, picture) in devices::on_devices(&Clustered) {
        eprintln!("{name}: {} bytes", picture.len());
    }
}

/// A ground lit by a lightmap in shadow at `-x` and in the sun at `+x`,
/// and the same ground without it: the left and right of each, drawn.
struct Lightmapped;

impl devices::Draw for Lightmapped {
    fn draw<B: devices::Device>(&self, gpu: &mut B) -> Vec<u8> {
        use viso_gpu::{TextureDesc, TextureFormat};
        use viso_render::scene3d::{Lightmap, SceneMesh};
        let side = 128.0;
        let target = gpu.create_texture(&TextureDesc {
            width: 128,
            height: 128,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "lightmapped",
        });
        let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
        r.set_surface_size([side, side], 1.0);
        let corner = |x: f32, z: f32| SceneVertex {
            position: [x, 0.0, z],
            normal: [0.0, 1.0, 0.0],
            uv: [0.0; 2],
            tangent: [1.0, 0.0, 0.0, 1.0],
        };
        let vertices = vec![
            corner(-3.0, -3.0),
            corner(3.0, -3.0),
            corner(-3.0, 3.0),
            corner(3.0, 3.0),
        ];
        let plain = SceneMesh::new(vertices, &[[0.8, 0.8, 0.8, 1.0]; 4], &[0, 2, 1, 1, 2, 3]);
        let sun = Lightmap::new(4, 1, vec![0, 0, 255, 255]).expect("four texels");
        let lit = plain
            .clone()
            .lit_by(sun, &[[0.0, 0.5], [1.0, 0.5], [0.0, 0.5], [1.0, 0.5]]);
        let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
        let mut picture = Vec::new();
        for (revision, mesh) in [plain, lit].into_iter().enumerate() {
            let mut group = SceneGroup::new();
            group.push_mesh(
                &Arc::new(mesh),
                MaterialId::LIT,
                instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, white),
            );
            let mut f = frame(Shadows::default());
            f.push_group(&Arc::new(group));
            r.swap_scene(SLOT, &mut f);
            let rect = Rect {
                x: 0.0,
                y: 0.0,
                w: side,
                h: side,
            };
            r.upload(
                gpu,
                &[Primitive::Scene(SceneDraw {
                    rect,
                    slot: SLOT,
                    revision: revision as u64 + 1,
                    mask: None,
                })],
            );
            r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [side, side]);
            let px = gpu.read(target);
            for x in [24u32, 104] {
                let i = ((80 * 128 + x) * 4) as usize;
                picture.extend_from_slice(&px[i..i + 4]);
            }
        }
        picture
    }
}

#[test]
fn a_lightmap_s_baked_shadow_takes_the_sun_where_it_says() {
    let sum = |p: &[u8]| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]);
    let check = |name: &str, p: &[u8]| {
        let [plain_left, plain_right, left, right] = [0, 1, 2, 3].map(|k| &p[k * 4..k * 4 + 4]);
        assert!(
            sum(plain_left).abs_diff(sum(plain_right)) < 12,
            "{name}: the plain ground is lit alike across: {plain_left:?} {plain_right:?}"
        );
        assert!(
            sum(right).abs_diff(sum(plain_right)) < 12,
            "{name}: in the sun as without it: {right:?} {plain_right:?}"
        );
        assert!(
            sum(left) + 60 < sum(right),
            "{name}: the shadow takes the sun: {left:?} {right:?}"
        );
    };
    check(
        "cpu",
        &devices::Draw::draw(&Lightmapped, &mut CpuRaster::new()),
    );
    for (name, picture) in devices::on_devices(&Lightmapped) {
        check(name, &picture);
    }
}

#[test]
fn a_crowd_culled_on_the_gpu_draws_what_its_pages_draw() {
    for (name, picture) in devices::on_devices(&Crowd) {
        eprintln!("{name}: {} bytes", picture.len());
    }
}
