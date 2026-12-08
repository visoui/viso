//! Lines and points are as wide as asked in pixels, smoothed, round at
//! their ends, hidden behind what stands in front of them unless drawn
//! over everything; the axes and the view cube draw in their corner; and
//! each GPU device here draws them as the CPU raster does.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, vec3};
use viso_render::scene3d::{Axes, Camera, Post, SceneFrame, Shadows, Shape, ViewCube, instance};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 120;
const H: u32 = 80;
const SLOT: SceneSlot = SceneSlot(0);

/// `add` drawn into a frame looking at the origin from ahead, a gray box
/// standing at the origin when `boxed`, before a black background, on
/// `gpu`.
fn drawn<B: Device>(gpu: &mut B, boxed: bool, add: &dyn Fn(&mut SceneFrame)) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "lines",
    });
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 0.0, 6.0),
        target: vec3(0.0, 0.0, 0.0),
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    f.lighting.shadows = Shadows::NONE;
    f.post = Post::NONE;
    if boxed {
        f.push(
            Shape::Cube,
            instance(
                vec3(0.0, 0.0, 1.0),
                Quat::IDENTITY,
                vec3(0.6, 0.6, 0.6),
                LinearStraight::new(0.5, 0.5, 0.5, 1.0),
            ),
        );
    }
    add(&mut f);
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

fn cpu(boxed: bool, add: &dyn Fn(&mut SceneFrame)) -> Vec<u8> {
    drawn(&mut CpuRaster::new(), boxed, add)
}

/// The red of pixel `(x, y)`.
fn red(px: &[u8], x: u32, y: u32) -> u8 {
    px[((y * W + x) * 4 + 2) as usize]
}

/// How much red column `x` holds, summed down it, in pixels' worth.
fn column(px: &[u8], x: u32) -> f32 {
    (0..H).map(|y| f32::from(red(px, x, y)) / 255.0).sum()
}

const RED: LinearStraight = LinearStraight::new(1.0, 0.0, 0.0, 1.0);

#[test]
fn a_line_is_as_wide_as_asked_smoothed_and_round_at_its_ends() {
    let line = |w: f32| {
        cpu(false, &move |f| {
            f.push_line(vec3(-1.0, 0.0, 0.0), vec3(1.0, 0.0, 0.0), RED, w)
        })
    };
    for width in [1.0, 3.0, 6.0] {
        let px = line(width);
        let across = column(&px, W / 2);
        assert!(
            (across - width).abs() < 0.35,
            "{width} wide: {across} pixels down its middle"
        );
        // Unlit: its middle its own color.
        if width >= 3.0 {
            let peak = (0..H).map(|y| red(&px, W / 2, y)).max().unwrap();
            assert!(peak >= 250, "{peak}");
        }
    }
    // Its ends are round: past the end, less than its width, then none.
    let px = line(8.0);
    let end = (0..W).rev().find(|&x| column(&px, x) > 0.0).unwrap();
    assert!(column(&px, end) < 4.0 && column(&px, end - 6) > 7.0);
    // A point: a disc as wide as asked.
    let dot = cpu(false, &|f| f.push_point(vec3(0.0, 0.0, 0.0), RED, 10.0));
    let wide = (0..W).filter(|&x| column(&dot, x) > 0.5).count();
    assert!((9..=11).contains(&wide), "{wide} columns");
    let area: f32 = (0..W).map(|x| column(&dot, x)).sum();
    assert!((area - 78.5).abs() < 4.0, "{area}");
}

#[test]
fn a_line_hides_behind_what_stands_before_it_unless_drawn_over() {
    let through =
        |f: &mut SceneFrame| f.push_line(vec3(-2.0, 0.0, 0.0), vec3(2.0, 0.0, 0.0), RED, 3.0);
    let over =
        |f: &mut SceneFrame| f.push_line_over(vec3(-2.0, 0.0, 0.0), vec3(2.0, 0.0, 0.0), RED, 3.0);
    let (hidden, shown) = (cpu(true, &through), cpu(true, &over));
    let y = H / 2;
    // Past the box, both; across it, only the one drawn over.
    let side = W / 2 + 22;
    assert!(red(&hidden, side, y) > 200 && red(&shown, side, y) > 200);
    assert!(red(&hidden, W / 2, y) < 140, "{}", red(&hidden, W / 2, y));
    assert!(red(&shown, W / 2, y) > 250);
}

#[test]
fn the_axes_and_the_cube_draw_in_their_corners() {
    let bare = cpu(false, &|_| {});
    let gizmos = cpu(false, &|f| {
        Axes {
            radius: 16.0,
            offset: [22.0, -22.0],
            ..Axes::default()
        }
        .push(f);
        ViewCube {
            size: 24.0,
            offset: [-22.0, 22.0],
            ..ViewCube::default()
        }
        .push(f);
    });
    let changed = |xs: std::ops::Range<u32>, ys: std::ops::Range<u32>| {
        ys.flat_map(|y| xs.clone().map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let i = ((y * W + x) * 4) as usize;
                (0..3).any(|c| bare[i + c] != gizmos[i + c])
            })
            .count()
    };
    // The axes in the bottom left, the cube in the top right, nothing in
    // the other corners or the middle.
    assert!(changed(0..44, H - 44..H) > 60);
    assert!(changed(W - 44..W, 0..44) > 300);
    assert_eq!(changed(W - 40..W, H - 30..H), 0);
    assert_eq!(changed(0..40, 0..30), 0);
    assert_eq!(changed(50..70, 30..50), 0);
}

struct Lined;

impl Draw for Lined {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut px = drawn(gpu, true, &|f| {
            f.push_line(vec3(-2.0, -0.5, 0.0), vec3(2.0, 0.8, 0.5), RED, 3.0);
            f.push_line(
                vec3(-2.0, 0.5, -1.0),
                vec3(1.5, -0.8, 2.0),
                LinearStraight::new(0.2, 1.0, 0.4, 0.7),
                1.5,
            );
            f.push_point(
                vec3(1.2, 0.9, 0.0),
                LinearStraight::new(0.3, 0.5, 1.0, 1.0),
                9.0,
            );
        });
        px.extend(drawn(gpu, true, &|f| {
            f.push_line_over(vec3(-2.0, 0.0, 0.0), vec3(2.0, 0.1, 0.0), RED, 5.0);
            Axes::default().push(f);
            ViewCube::default().push(f);
        }));
        px
    }
}

#[test]
fn lines_draw_alike_on_every_device_here() {
    let cpu = Lined.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Lined) {
        let off = differing(&cpu, &px, 6);
        assert!(
            off * 100 < (2 * W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
