//! A decal lays its picture over the ground inside its box and nowhere
//! else, cast down the box, `u` along its `x`; it leaves a wall it only
//! grazes; its normal map turns the light on the ground; and each GPU
//! device here draws it as the CPU raster does.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::model::{ImageKind, ModelImage};
use viso_render::scene3d::{Camera, Decal, SceneFrame, Shadows, Shape, instance};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// A gray ground, a block standing on it at the right (or none), and
/// `decal` (none: no decal) in a box about the origin reaching the block,
/// seen from ahead and above; drawn on `gpu`.
fn drawn<B: Device>(gpu: &mut B, decal: Option<&Decal>, block: bool) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "decals",
    });
    let decal = decal.map(|d| r.create_scene_decal(gpu, d).expect("it uploads"));
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 4.0, 4.0),
        target: vec3(0.0, 0.0, 0.0),
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.1, 0.1, 0.1, 1.0);
    f.lighting.direction = vec3(0.2, 1.0, 0.4);
    f.lighting.shadows = Shadows::NONE;
    let gray = LinearStraight::new(0.5, 0.5, 0.5, 1.0);
    f.push(
        Shape::Plane,
        instance(Vec3::ZERO, Quat::IDENTITY, vec3(4.0, 1.0, 4.0), gray),
    );
    f.push(
        if block { Shape::Cube } else { Shape::Plane },
        instance(
            vec3(1.6, 0.5, 0.0),
            Quat::IDENTITY,
            vec3(0.3, 0.5, 0.3),
            gray,
        ),
    );
    if let Some(d) = decal {
        f.push_decal(
            d,
            instance(
                Vec3::ZERO,
                Quat::IDENTITY,
                vec3(1.5, 0.5, 1.0),
                LinearStraight::new(1.0, 1.0, 1.0, 1.0),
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

/// A decal of `color`.
fn paint(color: LinearStraight) -> Decal {
    Decal {
        color,
        ..Decal::default()
    }
}

fn red() -> Decal {
    paint(LinearStraight::new(1.0, 0.0, 0.0, 1.0))
}

/// The BGRA pixel at `x`, `y`.
fn at(px: &[u8], x: u32, y: u32) -> [u8; 4] {
    let i = ((y * W + x) * 4) as usize;
    [px[i], px[i + 1], px[i + 2], px[i + 3]]
}

/// The pixels where `a` and `b` differ by more than `by` in a channel,
/// their least and greatest column and row.
fn changed(a: &[u8], b: &[u8], by: u8) -> (usize, [u32; 4]) {
    let (mut n, mut r) = (0, [W, 0, H, 0]);
    for (i, (p, q)) in a.chunks(4).zip(b.chunks(4)).enumerate() {
        if (0..3).any(|c| p[c].abs_diff(q[c]) > by) {
            let (x, y) = (i as u32 % W, i as u32 / W);
            n += 1;
            r = [r[0].min(x), r[1].max(x), r[2].min(y), r[3].max(y)];
        }
    }
    (n, r)
}

#[test]
fn a_decal_marks_the_ground_inside_its_box_only() {
    let bare = drawn(&mut CpuRaster::new(), None, true);
    let marked = drawn(&mut CpuRaster::new(), Some(&red()), true);
    let (n, [x0, x1, y0, y1]) = changed(&bare, &marked, 2);
    // About the middle of the view, wider than deep, and not reaching its
    // edges.
    assert!(n > 200, "{n} pixels marked");
    assert!(
        x0 > 4 && x1 < W - 4 && y0 > 4 && y1 < H - 4,
        "marked from ({x0}, {y0}) to ({x1}, {y1})"
    );
    assert!(x1 - x0 > y1 - y0, "({x0}, {y0}) to ({x1}, {y1})");
    let [b, g, r, _] = at(&marked, W / 2, H / 2);
    assert!(r > g + 60 && r > b + 60, "({r}, {g}, {b}) in the middle");
}

#[test]
fn its_picture_runs_along_the_box() {
    // Blue on the left half, green on the right.
    let mut rgba = Vec::new();
    for _ in 0..4 {
        for x in 0..8 {
            rgba.extend(if x < 4 {
                [0, 0, 255, 255]
            } else {
                [0, 255, 0, 255]
            });
        }
    }
    let image = ModelImage {
        width: 8,
        height: 4,
        rgba,
        kind: ImageKind::Color,
        mips: Vec::new(),
        encoded: None,
    };
    let px = drawn(
        &mut CpuRaster::new(),
        Some(&Decal {
            image: Some(image),
            ..Decal::default()
        }),
        true,
    );
    let [lb, lg, _, _] = at(&px, W / 2 - 10, H / 2);
    let [rb, rg, _, _] = at(&px, W / 2 + 10, H / 2);
    assert!(
        lb > lg + 40 && rg > rb + 40,
        "({lb}, {lg}) on the left, ({rb}, {rg}) on the right"
    );
}

#[test]
fn it_leaves_a_wall_it_only_grazes() {
    let bare = drawn(&mut CpuRaster::new(), None, true);
    let marked = drawn(&mut CpuRaster::new(), Some(&red()), true);
    let ground = drawn(&mut CpuRaster::new(), None, false);
    // The block's face toward the eye stands across the box's up: it keeps
    // its color, though the box reaches it; its top, facing up, is above
    // the box.
    let face: Vec<_> = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let (p, q) = (at(&bare, x, y), at(&ground, x, y));
            (0..3).any(|c| p[c].abs_diff(q[c]) > 8)
        })
        .collect();
    assert!(face.len() > 30, "{} pixels of the block", face.len());
    let off = face
        .iter()
        .filter(|&&(x, y)| {
            let (p, q) = (at(&bare, x, y), at(&marked, x, y));
            (0..3).any(|c| p[c].abs_diff(q[c]) > 24)
        })
        .count();
    assert!(
        off * 10 < face.len(),
        "{off} of {} pixels marked",
        face.len()
    );
}

#[test]
fn its_normal_map_turns_the_light() {
    // Tilted far toward -x or +x.
    let tilted = |v: u8| ModelImage {
        width: 1,
        height: 1,
        rgba: vec![v, 128, 200, 255],
        kind: ImageKind::Normal,
        mips: Vec::new(),
        encoded: None,
    };
    let gray = paint(LinearStraight::new(0.8, 0.8, 0.8, 1.0));
    let flat = drawn(&mut CpuRaster::new(), Some(&gray), true);
    let left = drawn(
        &mut CpuRaster::new(),
        Some(&Decal {
            normal: Some(tilted(20)),
            ..gray.clone()
        }),
        true,
    );
    let right = drawn(
        &mut CpuRaster::new(),
        Some(&Decal {
            normal: Some(tilted(235)),
            ..gray.clone()
        }),
        true,
    );
    // The sun lies a little toward +x: turned toward it, brighter than
    // turned away; either, darker than flat, which faces the sun most.
    let g = |px: &[u8]| at(px, W / 2, H / 2)[1];
    let (l, f, r) = (g(&left), g(&flat), g(&right));
    assert!(r > l + 20 && f > r, "{l} turned away, {f} flat, {r} toward");
}

struct Decals;

impl Draw for Decals {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut px = drawn(gpu, Some(&red()), true);
        px.extend(drawn(
            gpu,
            Some(&Decal {
                normal: Some(ModelImage {
                    width: 1,
                    height: 1,
                    rgba: vec![200, 100, 220, 255],
                    kind: ImageKind::Normal,
                    mips: Vec::new(),
                    encoded: None,
                }),
                ..paint(LinearStraight::new(0.2, 0.6, 0.9, 0.8))
            }),
            true,
        ));
        px
    }
}

#[test]
fn decals_draw_alike_on_every_device_here() {
    let cpu = Decals.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Decals) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (2 * W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
