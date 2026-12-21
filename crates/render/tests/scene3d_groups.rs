//! Retained instance groups in the 3D scene lane: a group draws what its
//! instances pushed with the frame draw, uploads them once rather than on
//! every fill, is culled whole when out of view, casts its shadow, and is
//! let go of once no frame holds it.

mod devices;

use std::sync::Arc;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, GpuBackend, RawWindowHandle, SurfaceId, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{
    AmbientOcclusion, Camera, Dither, SceneFrame, SceneGroup, SceneInstance, Shadows, Shape,
    instance,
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
        viso_render::scene3d::link_for(&gpu);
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

fn group() -> Arc<SceneGroup> {
    let mut group = SceneGroup::new();
    for (shape, i) in content() {
        group.push(shape, i);
    }
    Arc::new(group)
}

fn grouped(k: &mut Kit, shadows: Shadows) -> Arc<SceneGroup> {
    let group = group();
    let mut f = frame(shadows);
    f.push_group(&group);
    k.r.swap_scene(SLOT, &mut f);
    group
}

#[test]
fn a_group_draws_what_its_instances_pushed_draw() {
    let mut a = Kit::new();
    pushed(&mut a, Shadows::NONE);
    let expected = a.present(1);
    let mut b = Kit::new();
    grouped(&mut b, Shadows::NONE);
    let px = b.present(1);
    assert_eq!(px, expected, "pixel for pixel");
    let stats = b.r.take_scene_stats();
    assert_eq!((stats.groups, stats.groups_culled), (1, 0));
    // One draw per mesh in one material.
    assert_eq!(stats.draws, 2, "{stats:?}");
}

#[test]
fn a_group_uploads_once_where_pushed_instances_upload_every_fill() {
    let mut a = Kit::new();
    let mut b = Kit::new();
    let id = grouped(&mut b, Shadows::NONE);
    b.present(1);
    pushed(&mut a, Shadows::NONE);
    a.present(1);
    a.r.take_scene_stats();
    b.r.take_scene_stats();
    // Ten more frames, each with the camera a little further round.
    for t in 2..12u64 {
        let mut f = frame(Shadows::NONE);
        f.camera.eye = vec3(t as f32 * 0.1, 4.0, 6.0);
        for (shape, i) in content() {
            f.push(shape, i);
        }
        a.r.swap_scene(SLOT, &mut f);
        a.present(t);
        let mut f = frame(Shadows::NONE);
        f.camera.eye = vec3(t as f32 * 0.1, 4.0, 6.0);
        f.push_group(&id);
        b.r.swap_scene(SLOT, &mut f);
        b.present(t);
    }
    let (pushed, grouped) = (a.r.take_scene_stats(), b.r.take_scene_stats());
    assert_eq!((pushed.passes, grouped.passes), (10, 10));
    let per_fill = 3 * SceneInstance::SIZE as u64;
    assert_eq!(pushed.uploaded, 10 * per_fill);
    // A fill of only a group writes one placeholder instance for the
    // screen passes, never the group's.
    assert_eq!(grouped.uploaded, 10 * SceneInstance::SIZE as u64);
}

#[test]
fn a_group_out_of_view_is_culled_whole() {
    let mut k = Kit::new();
    let mut group = SceneGroup::new();
    let red = LinearStraight::new(1.0, 0.0, 0.0, 1.0);
    for x in 0..20 {
        group.push(
            Shape::Cube,
            instance(
                vec3(x as f32, 0.0, 80.0),
                Quat::IDENTITY,
                Vec3::splat(0.5),
                red,
            ),
        );
    }
    let id = Arc::new(group);
    let mut f = frame(Shadows::NONE);
    f.push_group(&id);
    k.r.swap_scene(SLOT, &mut f);
    k.present(1);
    let stats = k.r.take_scene_stats();
    assert_eq!((stats.groups, stats.groups_culled, stats.draws), (0, 1, 0));
}

#[test]
fn a_group_casts_its_shadow() {
    let mut lit = Kit::new();
    grouped(&mut lit, Shadows::NONE);
    let lit_px = lit.present(1);
    let mut shadowed = Kit::new();
    grouped(&mut shadowed, Shadows::default());
    let shadowed_px = shadowed.present(1);
    let stats = shadowed.r.take_scene_stats();
    assert_eq!(stats.shadow_passes, 1);
    assert!(stats.shadow_draws >= 1, "{stats:?}");
    // Somewhere on the ground the shadow falls: darker than lit.
    let darker = lit_px
        .chunks(4)
        .zip(shadowed_px.chunks(4))
        .filter(|(l, s)| u16::from(s[2]) + 20 < u16::from(l[2]))
        .count();
    assert!(darker > 50, "{darker} pixels shadowed");
}

#[test]
fn a_group_no_frame_holds_is_let_go_of() {
    let mut k = Kit::new();
    let held = grouped(&mut k, Shadows::NONE);
    k.present(1);
    assert_eq!(
        Arc::strong_count(&held),
        3,
        "the test, the frame and the lane"
    );
    // A frame without it: the lane lets it go at the fill.
    let mut f = frame(Shadows::NONE);
    k.r.swap_scene(SLOT, &mut f);
    let px = k.present(2);
    assert_eq!(
        Arc::strong_count(&held),
        2,
        "the test and the frame swapped back"
    );
    drop(f);
    assert_eq!(Arc::strong_count(&held), 1);
    let background = at(&px, 48, 48);
    assert!(background[2] > 200 && background[0] < 40, "{background:?}");
    // Held again, it uploads again.
    k.r.take_scene_stats();
    let mut f = frame(Shadows::NONE);
    f.push_group(&held);
    k.r.swap_scene(SLOT, &mut f);
    k.present(3);
    let stats = k.r.take_scene_stats();
    assert_eq!(stats.groups, 1);
    assert_eq!(stats.uploaded, 4 * SceneInstance::SIZE as u64, "{stats:?}");
    // Its slot released, the lane and the slot's frame let go of it.
    k.r.release_scene(&mut k.gpu, SLOT);
    assert_eq!(Arc::strong_count(&held), 1);
}

#[test]
fn a_group_past_its_reach_is_neither_drawn_nor_cast() {
    let mut near = Kit::new();
    let mut group = SceneGroup::new();
    for (shape, i) in content() {
        group.push(shape, i);
    }
    // The camera is some 7 m from the content.
    group.set_reach(20.0);
    let reached = Arc::new(group.clone());
    let mut f = frame(Shadows::default());
    f.push_group(&reached);
    near.r.swap_scene(SLOT, &mut f);
    near.present(1);
    let stats = near.r.take_scene_stats();
    assert_eq!((stats.groups, stats.draws), (1, 2), "{stats:?}");
    group.set_reach(3.0);
    let short = Arc::new(group);
    let mut far = Kit::new();
    let mut f = frame(Shadows::default());
    f.push_group(&short);
    far.r.swap_scene(SLOT, &mut f);
    let px = far.present(1);
    let stats = far.r.take_scene_stats();
    assert_eq!((stats.groups, stats.groups_culled, stats.draws), (0, 1, 0));
    assert_eq!(stats.shadow_draws, 0, "{stats:?}");
    let background = at(&px, 48, 48);
    assert!(background[2] > 200, "{background:?}");
}

/// A group dithers out over the last of its reach rather than cutting off:
/// half way through the band, half the cube's pixels are drawn, an even
/// share of each 4 × 4 block; an instance pushed with a fade distance of
/// its own fades alike.
#[test]
fn a_group_dithers_out_over_the_band_before_its_reach() {
    let white = LinearStraight::new(0.8, 0.8, 0.8, 1.0);
    let cube = instance(Vec3::ZERO, Quat::IDENTITY, vec3(1.2, 1.2, 1.2), white);
    // The cube's origin is √52 m from the eye: half through the band.
    let half_way = 52f32.sqrt() / (1.0 - 0.5 * viso_render::scene3d::FADE_BAND);
    let drawn = |px: &[u8]| {
        (0..H)
            .flat_map(|y| (0..W).map(move |x| (x, y)))
            .filter(|&(x, y)| at(px, x, y)[2] < 200)
            .count()
    };
    let draw = |reach: f32| {
        let mut group = SceneGroup::new();
        group.push(Shape::Cube, cube);
        group.set_reach(reach);
        let group = Arc::new(group);
        let mut k = Kit::new();
        let mut f = frame(Shadows::default());
        f.push_group(&group);
        k.r.swap_scene(SLOT, &mut f);
        k.present(1)
    };
    let whole = draw(20.0);
    let faded = draw(half_way);
    let (n, m) = (drawn(&whole), drawn(&faded));
    assert!(n > 400, "{n}");
    let share = m as f32 / n as f32;
    assert!((0.4..0.6).contains(&share), "{m} of {n}");
    // A block wholly on the cube keeps half its pixels, spread over it.
    let (bx, by) = (44, 52);
    assert!((0..4).all(|i| at(&whole, bx + i, by + i)[2] < 200));
    let kept: Vec<bool> = (0..16)
        .map(|i| at(&faded, bx + i % 4, by + i / 4)[2] < 200)
        .collect();
    assert_eq!(kept.iter().filter(|&&k| k).count(), 8, "{kept:?}");
    for row in kept.chunks(4) {
        assert_eq!(row.iter().filter(|&&k| k).count(), 2, "{kept:?}");
    }

    let mut own = cube;
    own.motion[3] = half_way;
    let mut k = Kit::new();
    let mut f = frame(Shadows::default());
    f.push(Shape::Cube, own);
    k.r.swap_scene(SLOT, &mut f);
    assert_eq!(drawn(&k.present(1)), m);
}

/// Rows of three cubes going away from the eye, a group fading out up to
/// `reach`, drawn on a device, on a floor lit with `occlusion` where it
/// is given; what it drew and what the lane counted.
#[derive(Clone, Copy)]
struct Rows {
    rows: u32,
    reach: f32,
    occlusion: Option<AmbientOcclusion>,
}

impl Rows {
    fn drawn<B: Device>(&self, gpu: &mut B) -> (Vec<u8>, viso_render::scene3d::SceneStats) {
        viso_render::scene3d::link_for(gpu);
        let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
        r.set_surface_size([W as f32, H as f32], 1.0);
        let mut group = SceneGroup::new();
        for row in 0..self.rows {
            for column in 0..3 {
                let at = vec3(column as f32 * 1.2 - 1.2, 0.0, -(row as f32) * 1.2);
                let tint = LinearStraight::new(0.3 + 0.2 * column as f32, 0.7, 0.4, 1.0);
                group.push(
                    Shape::Cube,
                    instance(at, Quat::IDENTITY, vec3(0.4, 0.4, 0.4), tint),
                );
            }
        }
        group.set_reach(self.reach);
        let group = Arc::new(group);
        let mut f = frame(Shadows::default());
        f.camera.eye = vec3(0.0, 2.5, 3.5);
        f.camera.target = vec3(0.0, 0.0, -2.4);
        f.push_group(&group);
        if let Some(occlusion) = self.occlusion {
            f.lighting.occlusion = occlusion;
            f.push(
                Shape::Cube,
                instance(
                    vec3(0.0, -0.45, -8.0),
                    Quat::IDENTITY,
                    vec3(12.0, 0.1, 24.0),
                    LinearStraight::new(0.8, 0.8, 0.8, 1.0),
                ),
            );
        }
        r.swap_scene(SLOT, &mut f);
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: W as f32,
            h: H as f32,
        };
        let target = gpu.create_texture(&TextureDesc {
            width: W,
            height: H,
            format: TextureFormat::Bgra8Unorm,
            render_target: true,
            label: "groups",
        });
        r.upload(
            gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot: SLOT,
                revision: 1,
                mask: None,
            })],
        );
        r.render_to_texture(gpu, target, CLEAR, [W as f32, H as f32]);
        (gpu.read(target), r.take_scene_stats())
    }
}

impl Draw for Rows {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        self.drawn(gpu).0
    }
}

/// What `rows` draws on each device differs from the CPU raster's in
/// fewer than one pixel in 400.
fn alike_on_devices(rows: &Rows) {
    let cpu = rows.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(rows) {
        let off = differing(&cpu, &px, 3);
        assert!(
            off * 400 < (W * H) as usize,
            "{off} pixels differ on {device}"
        );
    }
}

/// A group whose instances reach from near the eye into the band before
/// its reach, some drawn whole and some dithering out, draws on each device
/// what the CPU raster draws: the whole ones by the program that drops no
/// fragment, the rest by the full one after it.
#[test]
fn a_group_reaching_into_its_band_draws_on_each_device_what_the_cpu_raster_draws() {
    // The farthest row, 8.5 m from the eye, half way through the band; the
    // others nearer than it.
    let rows = Rows {
        rows: 5,
        reach: 9.6,
        occlusion: None,
    };
    let (_, stats) = rows.drawn(&mut CpuRaster::new());
    // One run, drawn twice.
    assert_eq!((stats.draws, stats.instances), (2, 30), "{stats:?}");
    alike_on_devices(&rows);
}

/// A long run reaching past its band draws twice only the parts of it on
/// the band: the near ones whole, the far ones in full, those past its
/// reach not at all, and draws on each device what the CPU raster draws.
#[test]
fn a_long_run_draws_twice_only_its_parts_on_the_band() {
    // Whole up to 12.8 m from the eye, gone past 16 m: the near rows whole,
    // the far ones out.
    let rows = Rows {
        rows: 16,
        reach: 16.0,
        occlusion: None,
    };
    let (_, stats) = rows.drawn(&mut CpuRaster::new());
    assert!(stats.draws >= 2, "{stats:?}");
    assert!(
        stats.instances > 48 && stats.instances < 2 * 48,
        "{stats:?}"
    );
    alike_on_devices(&rows);
    // Gone past 8 m: its far parts not drawn at all.
    let short = Rows { reach: 8.0, ..rows };
    let (_, stats) = short.drawn(&mut CpuRaster::new());
    assert!(stats.instances < 48, "{stats:?}");
    alike_on_devices(&short);
}

/// The view's depth of a run across its band, which the occlusion reads,
/// is drawn by the depth program that drops no fragment for its whole
/// parts and the full one for the rest: occluded alike on each device.
#[test]
fn a_run_across_its_band_is_occluded_on_each_device_as_on_the_cpu_raster() {
    let rows = Rows {
        rows: 16,
        reach: 16.0,
        occlusion: Some(AmbientOcclusion::default()),
    };
    let plain = Rows {
        occlusion: Some(AmbientOcclusion::NONE),
        ..rows
    };
    let cpu = rows.draw(&mut CpuRaster::new());
    assert!(differing(&cpu, &plain.draw(&mut CpuRaster::new()), 3) > 0);
    alike_on_devices(&rows);
}

/// A group's shadow is the shadow of its instances pushed one by one with
/// its fade: its runs wholly nearer than their band cast through the
/// depth program that drops no fragment, the rest through the full one,
/// so no instance in the band casts whole.
#[test]
fn a_group_across_its_band_casts_as_its_instances_pushed_do() {
    let floor = instance(
        vec3(0.0, -0.45, -8.0),
        Quat::IDENTITY,
        vec3(12.0, 0.1, 24.0),
        LinearStraight::new(0.8, 0.8, 0.8, 1.0),
    );
    let cubes: Vec<SceneInstance> = (0..12)
        .flat_map(|row| {
            (0..3).map(move |column| {
                let at = vec3(column as f32 * 1.2 - 1.2, 0.0, -(row as f32) * 1.2);
                let tint = LinearStraight::new(0.3 + 0.2 * column as f32, 0.7, 0.4, 1.0);
                instance(at, Quat::IDENTITY, vec3(0.4, 0.4, 0.4), tint)
            })
        })
        .collect();
    let reach = 12.0;
    let draw = |grouped: bool| {
        let mut k = Kit::new();
        let mut f = frame(Shadows::default());
        f.camera.eye = vec3(0.0, 2.5, 3.5);
        f.camera.target = vec3(0.0, 0.0, -2.4);
        f.lighting.direction = vec3(-0.6, 1.0, 0.3);
        f.push(Shape::Cube, floor);
        if grouped {
            let mut group = SceneGroup::new();
            for &cube in &cubes {
                group.push(Shape::Cube, cube);
            }
            group.set_reach(reach);
            f.push_group(&Arc::new(group));
        } else {
            for &cube in &cubes {
                let mut own = cube;
                own.motion[3] = reach;
                f.push(Shape::Cube, own);
            }
        }
        k.r.swap_scene(SLOT, &mut f);
        k.present(1)
    };
    let (grouped, pushed) = (draw(true), draw(false));
    let off = differing(&grouped, &pushed, 3);
    assert!(off * 2000 < (W * H) as usize, "{off} pixels differ");
}

/// A group draws a mesh it owns by the colors of its vertices, uploading
/// the mesh with itself once, however many fills draw it.
#[test]
fn a_group_draws_the_mesh_it_owns_by_its_vertex_colors() {
    use viso_render::scene3d::{MaterialId, SceneMesh, SceneVertex};
    // A square 4 m a side on the ground: red at -x, green at +x.
    let corner = |x: f32, z: f32| SceneVertex {
        position: [x, 0.0, z],
        normal: [0.0, 1.0, 0.0],
        uv: [0.0; 2],
        tangent: [1.0, 0.0, 0.0, 1.0],
    };
    let vertices = vec![
        corner(-2.0, -2.0),
        corner(2.0, -2.0),
        corner(-2.0, 2.0),
        corner(2.0, 2.0),
    ];
    let (red, green) = ([0.9, 0.05, 0.05, 1.0], [0.05, 0.9, 0.05, 1.0]);
    let mesh = Arc::new(SceneMesh::new(
        vertices,
        &[red, green, red, green],
        &[0, 2, 1, 1, 2, 3],
    ));
    let mut group = SceneGroup::new();
    let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
    group.push_mesh(
        &mesh,
        MaterialId::UNLIT,
        instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, white),
    );
    let group = Arc::new(group);
    let mut k = Kit::new();
    let fill = |k: &mut Kit, revision| {
        let mut f = frame(Shadows::default());
        f.push_group(&group);
        k.r.swap_scene(SLOT, &mut f);
        k.present(revision)
    };
    let px = fill(&mut k, 1);
    let first = k.r.take_scene_stats();
    let (left, right) = (at(&px, 28, 60), at(&px, 68, 60));
    // Red fades to green across it.
    assert!(
        left[0] > right[0] + 60 && right[1] > left[1] + 60,
        "{left:?} {right:?}"
    );
    assert!(left[2] < 100 && right[2] < 100, "the ground, not the sky");
    // Past what every fill writes (a frame of no instances of its own still
    // writes one), the first uploads the mesh and its instance.
    fill(&mut k, 2);
    let again = k.r.take_scene_stats().uploaded;
    assert_eq!(
        first.uploaded - again,
        (mesh.bytes() + SceneInstance::SIZE) as u64,
        "{first:?}"
    );
}

/// Ground in [`MaterialId::BAKED`] is darker where its vertex colors' alpha,
/// its baked occlusion, is low, and opaque all over.
#[test]
fn baked_ground_darkens_where_its_vertices_see_little_sky() {
    use viso_render::scene3d::{MaterialId, SceneMesh, SceneVertex};
    let corner = |x: f32, z: f32| SceneVertex {
        position: [x, 0.0, z],
        normal: [0.0, 1.0, 0.0],
        uv: [0.0; 2],
        tangent: [1.0, 0.0, 0.0, 1.0],
    };
    let vertices = vec![
        corner(-2.0, -2.0),
        corner(2.0, -2.0),
        corner(-2.0, 2.0),
        corner(2.0, 2.0),
    ];
    // Open sky at -x, a tenth of it at +x.
    let (open, shut) = ([0.6, 0.6, 0.6, 1.0], [0.6, 0.6, 0.6, 0.1]);
    let mesh = Arc::new(SceneMesh::new(
        vertices,
        &[open, shut, open, shut],
        &[0, 2, 1, 1, 2, 3],
    ));
    let draw = |material| {
        let mut group = SceneGroup::new();
        let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
        group.push_mesh(
            &mesh,
            material,
            instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, white),
        );
        let group = Arc::new(group);
        let mut k = Kit::new();
        let mut f = frame(Shadows::default());
        f.push_group(&group);
        k.r.swap_scene(SLOT, &mut f);
        let px = k.present(1);
        (at(&px, 28, 60), at(&px, 68, 60))
    };
    let (left, right) = draw(MaterialId::BAKED);
    let sum = |p: [u8; 3]| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]);
    assert!(sum(left) > sum(right) + 12, "{left:?} {right:?}");
    // Lit, the same vertices draw alike across: the alpha is no occlusion.
    let (lit_left, lit_right) = draw(MaterialId::LIT);
    assert!(
        sum(lit_left).abs_diff(sum(lit_right)) < 6,
        "{lit_left:?} {lit_right:?}"
    );
}

/// Past the upload budget a new group waits for a later frame, its
/// stand-in drawn in its place meanwhile; the first group of a frame is
/// uploaded whatever its size, so every frame makes headway.
#[test]
fn a_group_past_the_upload_budget_draws_its_stand_in_until_a_later_frame() {
    let mut k = Kit::new();
    k.r.set_scene_upload_budget(1);
    let red = LinearStraight::new(1.0, 0.0, 0.0, 1.0);
    let cube = |x: f32| instance(vec3(x, 0.0, 0.0), Quat::IDENTITY, Vec3::splat(0.5), red);
    let mut first = SceneGroup::new();
    first.push(Shape::Cube, cube(-1.5));
    let mut stand_in = SceneGroup::new();
    stand_in.push(Shape::Cube, cube(1.5));
    let mut second = SceneGroup::new();
    for _ in 0..8 {
        second.push(Shape::Sphere, cube(1.5));
    }
    second.set_stand_in(Arc::new(stand_in));
    let (first, second) = (Arc::new(first), Arc::new(second));
    let mut f = frame(Shadows::NONE);
    f.push_group(&first);
    f.push_group(&second);
    k.r.swap_scene(SLOT, &mut f);
    k.present(1);
    let stats = k.r.take_scene_stats();
    assert_eq!(stats.groups_waiting, 1, "{stats:?}");
    assert_eq!(stats.groups, 2, "the first and the stand-in");
    assert_eq!(stats.uploaded, 3 * SceneInstance::SIZE as u64, "{stats:?}");
    // The next frame uploads the second, though the scene did not change.
    k.present(1);
    let stats = k.r.take_scene_stats();
    assert_eq!(stats.groups_waiting, 0, "{stats:?}");
    assert_eq!((stats.passes, stats.groups), (1, 2), "{stats:?}");
    assert_eq!(stats.uploaded, 9 * SceneInstance::SIZE as u64, "{stats:?}");
    // And then nothing more.
    k.present(1);
    assert_eq!(k.r.take_scene_stats().passes, 0);
}

/// Ground baked under a box standing on it ([`BakeScene`]): its lightmap's
/// sun shadows the ground away from the light, its sky darkens it about the
/// box's foot, and the box's own vertices take their baked occlusion.
#[test]
fn a_baked_lightmap_shadows_and_occludes_the_ground_it_was_baked_over() {
    use viso_math::Mat4;
    use viso_render::scene3d::{
        BakeScene, Lightmap, MaterialId, OcclusionBake, SceneMesh, SceneVertex, SunBake,
    };
    let corner = |x: f32, z: f32| SceneVertex {
        position: [x, 0.0, z],
        normal: [0.0, 1.0, 0.0],
        uv: [0.0; 2],
        tangent: [1.0, 0.0, 0.0, 1.0],
    };
    let ground = SceneMesh::new(
        vec![
            corner(-3.0, -3.0),
            corner(3.0, -3.0),
            corner(-3.0, 3.0),
            corner(3.0, 3.0),
        ],
        &[[0.8, 0.8, 0.8, 1.0]; 4],
        &[0, 2, 1, 1, 2, 3],
    );
    let (vertices, indices) = Shape::Cube.geometry();
    let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
    let block = SceneMesh::new(vertices, &[[0.8, 0.8, 0.8, 1.0]], &indices);
    let block_at =
        Mat4::from_translation(vec3(0.0, 0.5, 0.0)).mul(&Mat4::from_scale(Vec3::splat(0.5)));
    let world = BakeScene::new([(&ground, Mat4::IDENTITY), (&block, block_at)]);
    let toward = frame(Shadows::NONE).lighting.direction;
    let unwrapped = ground.unwrap(0.05, 256);
    let sky = OcclusionBake {
        rays: 64,
        reach: 1.5,
    };
    let bake = |sun: bool, sky: Option<OcclusionBake>| {
        let sun = sun.then(|| SunBake::new([toward.x, toward.y, toward.z]));
        world
            .lightmap(&unwrapped.mesh, Mat4::IDENTITY, unwrapped.size, sun, sky)
            .expect("a lightmap")
    };
    let draw = |map: Lightmap, block: &SceneMesh| {
        let mut group = SceneGroup::new();
        let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
        let ground = Arc::new(unwrapped.mesh.clone().with_lightmap(map));
        group.push_mesh(
            &ground,
            MaterialId::LIT,
            instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, white),
        );
        group.push_mesh(
            &Arc::new(block.clone()),
            MaterialId::BAKED,
            instance(vec3(0.0, 0.5, 0.0), Quat::IDENTITY, Vec3::splat(0.5), white),
        );
        let group = Arc::new(group);
        let mut k = Kit::new();
        let mut f = frame(Shadows::NONE);
        f.push_group(&group);
        k.r.swap_scene(SLOT, &mut f);
        k.present(1)
    };
    let luma = |p: [u8; 3]| u32::from(p[0]) + u32::from(p[1]) + u32::from(p[2]);
    // Where `b` is darker than `a` by more than a step, and their mean x.
    let darker = |a: &[u8], b: &[u8]| {
        let (mut n, mut x_sum, mut brighter) = (0u32, 0u32, 0u32);
        for y in 0..H {
            for x in 0..W {
                let (pa, pb) = (luma(at(a, x, y)), luma(at(b, x, y)));
                if pb + 12 < pa {
                    n += 1;
                    x_sum += x;
                }
                if pb > pa + 3 {
                    brighter += 1;
                }
            }
        }
        (n, x_sum.checked_div(n).unwrap_or(0), brighter)
    };
    let open = Lightmap::new(
        unwrapped.size[0],
        unwrapped.size[1],
        vec![255; (unwrapped.size[0] * unwrapped.size[1]) as usize],
    )
    .unwrap();
    let plain = draw(open, &block);
    let sunlit = draw(bake(true, None), &block);
    let (n, x, brighter) = darker(&plain, &sunlit);
    // The light is toward -x: the shadow falls toward +x.
    assert!(n > 60, "a shadow of {n} pixels");
    assert!(x > W / 2 + 6, "toward +x: {x}");
    assert_eq!(brighter, 0);
    // The sky's occlusion darkens about the box's foot, on both sides.
    let both = draw(bake(true, Some(sky)), &block);
    let (n, _, brighter) = darker(&sunlit, &both);
    assert!(n > 20, "{n} pixels occluded");
    assert_eq!(brighter, 0);
    // The box's own baked occlusion: its lowest vertices see the least sky.
    let occlusion = world.vertex_occlusion(&block, block_at, sky);
    let low = block
        .vertices()
        .iter()
        .zip(&occlusion)
        .filter(|(v, _)| v.position[1] < 0.0 && v.normal[1] == 0.0)
        .map(|(_, o)| *o)
        .fold(1.0f32, f32::min);
    let high = block
        .vertices()
        .iter()
        .zip(&occlusion)
        .filter(|(v, _)| v.normal[1] > 0.5)
        .map(|(_, o)| *o)
        .fold(0.0f32, f32::max);
    assert!(low < 0.75 && high == 1.0, "{low} {high}");
    let occluded = draw(bake(true, Some(sky)), &block.clone().occluded(&occlusion));
    let (n, _, brighter) = darker(&both, &occluded);
    assert!(n > 4, "{n} box pixels occluded");
    assert_eq!(brighter, 0);
}

/// A lightmapped mesh keeps its material's maps: a ground in a green color
/// map draws as green over a lightmap as without one.
#[test]
fn a_lightmapped_mesh_keeps_its_materials_maps() {
    use viso_render::scene3d::model::{ImageKind, ModelImage};
    use viso_render::scene3d::{Lightmap, Material, MaterialMaps, SceneMesh, SceneVertex};
    let corner = |x: f32, z: f32, u: f32, v: f32| SceneVertex {
        position: [x, 0.0, z],
        normal: [0.0, 1.0, 0.0],
        uv: [u, v],
        tangent: [1.0, 0.0, 0.0, 1.0],
    };
    let ground = SceneMesh::new(
        vec![
            corner(-3.0, -3.0, 0.0, 0.0),
            corner(3.0, -3.0, 1.0, 0.0),
            corner(-3.0, 3.0, 0.0, 1.0),
            corner(3.0, 3.0, 1.0, 1.0),
        ],
        &[],
        &[0, 2, 1, 1, 2, 3],
    );
    let uv1 = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [1.0, 1.0]];
    let open = Lightmap::new(2, 2, vec![255; 4]).expect("four texels");
    let lit = ground.clone().lit_by(open, &uv1);
    let green = ModelImage {
        width: 1,
        height: 1,
        rgba: vec![30, 220, 30, 255],
        kind: ImageKind::Color,
        mips: Vec::new(),
        encoded: None,
    };
    let mut k = Kit::new();
    let material =
        k.r.create_scene_material_mapped(
            &mut k.gpu,
            &Material::default(),
            &MaterialMaps {
                color: Some(green),
                ..MaterialMaps::default()
            },
        )
        .expect("mapped");
    let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
    let mut drawn = Vec::new();
    for (revision, mesh) in [ground, lit].into_iter().enumerate() {
        let mut group = SceneGroup::new();
        group.push_mesh(
            &Arc::new(mesh),
            material,
            instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, white),
        );
        let group = Arc::new(group);
        let mut f = frame(Shadows::NONE);
        f.push_group(&group);
        k.r.swap_scene(SLOT, &mut f);
        drawn.push(at(&k.present(revision as u64 + 1), W / 2, H * 2 / 3));
    }
    let [plain, lit] = [drawn[0], drawn[1]];
    assert!(plain[1] > plain[0] + 40, "green without: {plain:?}");
    for c in 0..3 {
        assert!(plain[c].abs_diff(lit[c]) < 8, "{plain:?} {lit:?}");
    }
}

/// A mesh drawn deformed: the frame's vertices in place of its own, the
/// mesh uploaded once while frames draw it; vertices not matching it draw
/// nothing.
#[test]
fn a_deformed_mesh_draws_its_frames_vertices_uploading_the_mesh_once() {
    use viso_render::scene3d::{MaterialId, SceneMesh, SceneVertex};
    let corner = |x: f32, y: f32| SceneVertex {
        position: [x, y, 0.0],
        normal: [0.0, 0.0, 1.0],
        uv: [0.0; 2],
        tangent: [1.0, 0.0, 0.0, 1.0],
    };
    let rest = vec![
        corner(-0.5, -0.5),
        corner(0.5, -0.5),
        corner(-0.5, 0.5),
        corner(0.5, 0.5),
    ];
    let mesh = Arc::new(SceneMesh::new(
        rest.clone(),
        &[[1.0, 0.2, 0.2, 1.0]; 4],
        &[0, 1, 2, 2, 1, 3],
    ));
    let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
    let place = instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, white);
    let mut k = Kit::new();
    let draw = |k: &mut Kit, vertices: &[SceneVertex], revision: u64| {
        let mut f = frame(Shadows::NONE);
        f.camera.eye = vec3(0.0, 0.0, 4.0);
        f.push_deformed(&mesh, MaterialId::LIT, place, vertices);
        k.r.swap_scene(SLOT, &mut f);
        let px = k.present(revision);
        (px, k.r.take_scene_stats().uploaded)
    };
    let red = |px: &[u8], x: u32, y: u32| {
        let p = at(px, x, y);
        p[0] > 100 && p[1] < 80
    };
    let (still, first) = draw(&mut k, &rest, 1);
    assert!(red(&still, W / 2, H / 2), "drawn where it rests");
    assert!(!red(&still, W * 7 / 8, H / 2));
    // Its right side pulled out a unit.
    let mut pulled = rest.clone();
    pulled[1].position[0] += 1.0;
    pulled[3].position[0] += 1.0;
    let (moved, again) = draw(&mut k, &pulled, 2);
    assert!(red(&moved, W * 7 / 8 - 6, H / 2), "stretched to the right");
    // The mesh's bytes the first fill alone.
    let mesh_bytes = mesh.bytes() as u64;
    assert_eq!(
        first - again,
        mesh_bytes,
        "the mesh once: {first} then {again}"
    );
    let (none, _) = draw(&mut k, &rest[..3], 3);
    assert!(!red(&none, W / 2, H / 2), "short of the mesh's vertices");
}

/// A plane in [`MaterialId::BAKED`] lit by the sky alone, its instance's
/// alpha `share`: the centre pixel, BGRA, on `gpu`.
fn baked_plane<B: viso_gpu::GpuBackend>(
    gpu: &mut B,
    share: f32,
    read: impl Fn(&mut B, viso_gpu::TextureId) -> Vec<u8>,
) -> [u8; 4] {
    use viso_gpu::{TextureDesc, TextureFormat};
    use viso_render::scene3d::{AmbientOcclusion, MaterialId};
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "baked",
    });
    // The sun off, nothing but the sky: a frame the lean program may draw.
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 4.0, 0.01),
        target: Vec3::ZERO,
        ..Camera::default()
    };
    f.lighting.intensity = 0.0;
    f.lighting.ambient = 1.0;
    f.lighting.reflections = 0.0;
    f.lighting.shadows = Shadows::NONE;
    f.lighting.occlusion = AmbientOcclusion::NONE;
    let grey = 0.6 * share;
    f.push_with(
        Shape::Plane,
        MaterialId::BAKED,
        SceneInstance {
            color: [grey, grey, grey, share],
            ..instance(
                Vec3::ZERO,
                Quat::IDENTITY,
                vec3(4.0, 1.0, 4.0),
                LinearStraight::new(1.0, 1.0, 1.0, 1.0),
            )
        },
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
    r.render_to_texture(gpu, target, CLEAR, [W as f32, H as f32]);
    let px = read(gpu, target);
    let at = ((H / 2 * W + W / 2) * 4) as usize;
    [px[at], px[at + 1], px[at + 2], px[at + 3]]
}

/// In the baked material an instance's alpha is its own share of the sky:
/// a copy seeing a third of it is darker by it, covering whole; and the
/// sky alone lighting the frame keeps it (a frame the lean program draws
/// otherwise), on the CPU raster and on Metal alike.
#[test]
fn a_baked_instance_s_alpha_is_its_share_of_the_sky() {
    let check = |open: [u8; 4], third: [u8; 4]| {
        assert_eq!(third[3], 255, "whole: {third:?}");
        let (o, t) = (u32::from(open[2]), u32::from(third[2]));
        // A third of the light, encoded: well under two thirds of it.
        assert!(t * 3 < o * 2 && t > 0, "{open:?} {third:?}");
    };
    let mut cpu = CpuRaster::new();
    let read = |g: &mut CpuRaster, t| g.read_texture(t);
    let cpu_px = (
        baked_plane(&mut cpu, 1.0, read),
        baked_plane(&mut cpu, 0.33, read),
    );
    check(cpu_px.0, cpu_px.1);
    #[cfg(target_os = "macos")]
    if let Some(mut metal) = viso_gpu::MetalBackend::try_new() {
        let read = |g: &mut viso_gpu::MetalBackend, t| g.read_texture(t);
        let metal_px = (
            baked_plane(&mut metal, 1.0, read),
            baked_plane(&mut metal, 0.33, read),
        );
        check(metal_px.0, metal_px.1);
        for (a, b) in [(cpu_px.0, metal_px.0), (cpu_px.1, metal_px.1)] {
            assert!(
                a.iter().zip(&b).all(|(x, y)| x.abs_diff(*y) <= 3),
                "{a:?} against {b:?}"
            );
        }
    }
}

/// Three see-through cubes in a blended material, one behind the other
/// along the view, over the ground: the middle one in the frame, the others
/// in a group, or all three pushed with the frame.
fn blended_content(k: &mut Kit) -> (SceneFrame, Vec<(Shape, SceneInstance)>) {
    use viso_render::scene3d::{AlphaMode, Material};
    let glassy = k.r.create_scene_material(
        &mut k.gpu,
        &Material {
            alpha: AlphaMode::Blend,
            ..Material::default()
        },
    );
    let tint = |r, g, b| LinearStraight::new(r, g, b, 0.5);
    let cube = |z: f32, color| {
        instance(
            vec3(0.0, 0.0, z),
            Quat::IDENTITY,
            vec3(0.8, 0.8, 0.1),
            color,
        )
    };
    let mut f = frame(Shadows::NONE);
    f.push(
        Shape::Cube,
        instance(
            vec3(0.0, -0.8, 0.0),
            Quat::IDENTITY,
            vec3(4.0, 0.2, 4.0),
            LinearStraight::new(0.8, 0.8, 0.8, 1.0),
        ),
    );
    f.push_with(Shape::Cube, glassy, cube(0.0, tint(0.1, 0.9, 0.1)));
    let far = cube(-1.0, tint(0.9, 0.1, 0.1));
    let near = cube(1.0, tint(0.1, 0.1, 0.9));
    (f, vec![(Shape::Cube, far), (Shape::Cube, near)])
}

#[test]
fn a_groups_blended_instances_draw_sorted_with_the_frames() {
    use viso_render::scene3d::MaterialId;
    let mut a = Kit::new();
    let (mut f, rest) = blended_content(&mut a);
    // The material the cubes in the frame were pushed in.
    let glassy = f
        .batches()
        .map(|(m, _, _)| m)
        .find(|&m| m != MaterialId::LIT)
        .expect("the blended material");
    for (shape, i) in &rest {
        f.push_with(*shape, glassy, *i);
    }
    a.r.swap_scene(SLOT, &mut f);
    let expected = a.present(1);

    let mut b = Kit::new();
    let (mut f, rest) = blended_content(&mut b);
    let mut group = SceneGroup::new();
    for (shape, i) in &rest {
        group.push_with(*shape, glassy, *i);
    }
    let group = Arc::new(group);
    f.push_group(&group);
    b.r.swap_scene(SLOT, &mut f);
    let px = b.present(1);
    // The three tints mix where the cubes overlap: each drawn over the one
    // behind it.
    let mid = at(&px, W / 2, H / 2);
    assert!(mid[0] > 20 && mid[1] > 20 && mid[2] > 20, "{mid:?}");
    assert_eq!(differing(&px, &expected, 0), 0, "pixel for pixel");
    // Drawn again from the group's buffer, the group is uploaded once.
    b.r.take_scene_stats();
    let (mut f, _) = blended_content(&mut b);
    f.push_group(&group);
    b.r.swap_scene(SLOT, &mut f);
    assert_eq!(differing(&b.present(2), &expected, 0), 0);
    let again = b.r.take_scene_stats();
    assert_eq!(again.uploaded, 2 * SceneInstance::SIZE as u64, "{again:?}");
}

/// A group of the content moved by `by`, drawn unmoved.
fn built_moved(k: &mut Kit, by: Vec3) {
    let mut group = SceneGroup::new();
    for (shape, mut i) in content() {
        for (row, by) in i.rows.iter_mut().zip(by.to_array()) {
            row[3] += by;
        }
        group.push(shape, i);
    }
    let mut f = frame(Shadows::default());
    f.push_group(&Arc::new(group));
    k.r.swap_scene(SLOT, &mut f);
}

#[test]
fn a_group_drawn_moved_draws_as_one_made_moved_laid_out_again_only_when_the_move_changes() {
    let group = group();
    let moved = |k: &mut Kit, by: Vec3| {
        let mut f = frame(Shadows::default());
        f.push_group_moved(&group, Dither::ALL, by);
        k.r.swap_scene(SLOT, &mut f);
    };
    let mut b = Kit::new();
    for (t, by) in [vec3(0.5, 0.0, -0.3), vec3(-0.25, 0.0, 0.4)]
        .into_iter()
        .enumerate()
    {
        let t = 2 * t as u64;
        let mut a = Kit::new();
        built_moved(&mut a, by);
        let expected = a.present(1);
        b.r.take_scene_stats();
        moved(&mut b, by);
        assert_eq!(
            differing(&b.present(t + 1), &expected, 0),
            0,
            "moved by {by:?}"
        );
        let stats = b.r.take_scene_stats();
        // Laid out at its first move, and again at its second.
        assert_eq!(stats.groups_moved, u32::from(t > 0), "{stats:?}");
        // The same move again: nothing laid out or uploaded but the
        // placeholder instance.
        moved(&mut b, by);
        assert_eq!(differing(&b.present(t + 2), &expected, 0), 0);
        let again = b.r.take_scene_stats();
        assert_eq!(again.groups_moved, 0, "{again:?}");
        assert_eq!(again.uploaded, SceneInstance::SIZE as u64, "{again:?}");
    }
}
