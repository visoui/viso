//! A facade shows rooms behind its windows: the back wall straight ahead,
//! the side walls turning as the eye moves; lit rooms light, unlit ones
//! dark; furniture standing at its depth, curtains behind the glass; and
//! each GPU device here draws it as the CPU raster does.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::model::{ImageKind, ModelImage};
use viso_render::scene3d::{Camera, Interior, SceneFrame, Shadows, Shape, instance};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);
const PICTURE: u32 = 32;

const RED: [u8; 3] = [230, 30, 30];
const YELLOW: [u8; 3] = [230, 230, 30];
const CYAN: [u8; 3] = [30, 230, 230];
const GREEN: [u8; 3] = [30, 160, 30];
const BLUE: [u8; 3] = [30, 30, 160];

/// Two pictures of a cube room seen straight on: a red back wall in the
/// middle half, the left wall yellow, the right cyan, the floor green, the
/// ceiling blue; the second's back wall a darker red.
fn rooms() -> ModelImage {
    let mut px = Vec::new();
    for y in 0..PICTURE {
        for k in 0..2 {
            for x in 0..PICTURE {
                let c = |t: u32| (t as f32 + 0.5) / PICTURE as f32 * 2.0 - 1.0;
                let (cx, cy) = (c(x), c(y));
                let rgb = if cx.abs() < 0.5 && cy.abs() < 0.5 {
                    if k == 0 { RED } else { [160, 20, 20] }
                } else if cx.abs() > cy.abs() {
                    if cx < 0.0 { YELLOW } else { CYAN }
                } else if cy > 0.0 {
                    GREEN
                } else {
                    BLUE
                };
                px.extend([rgb[0], rgb[1], rgb[2], 255]);
            }
        }
    }
    ModelImage::mipped(2 * PICTURE, PICTURE, px, ImageKind::Color)
}

fn facade(lit: f32) -> Interior {
    Interior {
        facade: None,
        rooms: rooms(),
        pictures: 2,
        across: [3.0, 2.0],
        back: 0.5,
        light: [1.0; 3],
        lit,
        dark: 0.05,
        roughness: 0.8,
        furniture: None,
        furniture_depth: 0.0,
        curtain: None,
        curtained: 0.0,
    }
}

/// Two cutouts of a white box standing on the floor in the middle of the
/// room, the room around it clear.
fn furniture() -> ModelImage {
    let mut px = Vec::new();
    for y in 0..PICTURE {
        for _ in 0..2 {
            for x in 0..PICTURE {
                let solid = x.abs_diff(PICTURE / 2) < PICTURE / 5 && y > PICTURE / 2;
                px.extend([240, 240, 240, if solid { 255 } else { 0 }]);
            }
        }
    }
    ModelImage::mipped(2 * PICTURE, PICTURE, px, ImageKind::Color)
}

/// A gray curtain over the window's left and right thirds.
fn curtain() -> ModelImage {
    let mut px = Vec::new();
    for _ in 0..PICTURE {
        for x in 0..PICTURE {
            let cloth = !(PICTURE / 3..PICTURE - PICTURE / 3).contains(&x);
            px.extend([200, 200, 200, if cloth { 255 } else { 0 }]);
        }
    }
    ModelImage::mipped(PICTURE, PICTURE, px, ImageKind::Color)
}

/// [`facade`] all lit, its rooms furnished `depth` deep.
fn furnished(depth: f32) -> Interior {
    Interior {
        furniture: Some(furniture()),
        furniture_depth: depth,
        ..facade(1.0)
    }
}

/// The pixels of BGRA bytes `px` that are white or gray: every channel
/// bright and alike. Their count and their mean column.
fn pale(px: &[u8]) -> (usize, f32) {
    let (mut n, mut sum) = (0, 0.0);
    for (i, p) in px.chunks(4).enumerate() {
        let (lo, hi) = (p[0].min(p[1]).min(p[2]), p[0].max(p[1]).max(p[2]));
        if lo > 120 && hi - lo < 30 {
            n += 1;
            sum += (i as u32 % W) as f32;
        }
    }
    (n, sum / n.max(1) as f32)
}

/// A facade of `interior` facing the eye at `eye`, drawn on `gpu`.
fn drawn<B: Device>(gpu: &mut B, interior: &Interior, eye: Vec3) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "interior",
    });
    let material = r
        .create_scene_interior(gpu, interior)
        .expect("the facade's images upload");
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye,
        target: vec3(0.0, 0.0, 0.0),
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    f.lighting.sky = [0.02; 3];
    f.lighting.ground = [0.01; 3];
    f.lighting.shadows = Shadows::NONE;
    f.push_with(
        Shape::Plane,
        material,
        instance(
            Vec3::ZERO,
            facing(),
            Vec3::new(1.0, 1.0, 1.5),
            LinearStraight::new(1.0, 1.0, 1.0, 1.0),
        ),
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
    let px = gpu.read(target);
    r.release_scene_material(gpu, material);
    px
}

/// The plane turned to face `+z`, its first texture coordinate across to
/// the right and its second down.
fn facing() -> Quat {
    use core::f32::consts::FRAC_PI_2;
    Quat::from_axis_angle(vec3(0.0, 0.0, 1.0), FRAC_PI_2)
        .mul(Quat::from_axis_angle(vec3(1.0, 0.0, 0.0), FRAC_PI_2))
}

/// How many pixels of BGRA bytes `px` are red, yellow and cyan.
fn walls(px: &[u8]) -> [usize; 3] {
    let mut n = [0; 3];
    for p in px.chunks(4) {
        let (r, g, b) = (p[2], p[1], p[0]);
        let hi = |c: u8| c > 90;
        let lo = |c: u8| c < 50;
        if hi(r) && lo(g) && lo(b) {
            n[0] += 1;
        } else if hi(r) && hi(g) && lo(b) {
            n[1] += 1;
        } else if lo(r) && hi(g) && hi(b) {
            n[2] += 1;
        }
    }
    n
}

#[test]
fn a_window_shows_its_room_and_the_side_walls_turn_as_the_eye_moves() {
    let ahead = walls(&drawn(
        &mut CpuRaster::new(),
        &facade(1.0),
        vec3(0.0, 0.0, 4.0),
    ));
    // Straight on, the back wall fills the middle of each room and the side
    // walls show alike.
    assert!(ahead[0] > 200, "{ahead:?}: red, yellow, cyan pixels ahead");
    assert!(
        ahead[1].abs_diff(ahead[2]) * 4 < ahead[1] + ahead[2],
        "{ahead:?}"
    );
    // From the right, the eye looks left into each room: the left wall
    // shows, the right one hides.
    let right = walls(&drawn(
        &mut CpuRaster::new(),
        &facade(1.0),
        vec3(3.0, 0.0, 3.0),
    ));
    assert!(right[1] > right[2] * 3, "{right:?}: from the right");
    let left = walls(&drawn(
        &mut CpuRaster::new(),
        &facade(1.0),
        vec3(-3.0, 0.0, 3.0),
    ));
    assert!(left[2] > left[1] * 3, "{left:?}: from the left");
}

#[test]
fn an_unlit_room_is_dark() {
    let bright = |px: &[u8]| px.chunks(4).map(|p| u32::from(p[2])).sum::<u32>();
    let eye = vec3(0.0, 0.0, 4.0);
    let lit = bright(&drawn(&mut CpuRaster::new(), &facade(1.0), eye));
    let some = bright(&drawn(&mut CpuRaster::new(), &facade(0.5), eye));
    let none = bright(&drawn(&mut CpuRaster::new(), &facade(0.0), eye));
    assert!(none * 5 < lit, "red: {lit} all lit, {none} none");
    assert!(none < some && some < lit, "red: {lit}, {some}, {none}");
}

#[test]
fn furniture_stands_at_its_depth_in_the_room() {
    let eye = vec3(0.0, 0.0, 4.0);
    let side = vec3(3.0, 0.0, 3.0);
    let bare = drawn(&mut CpuRaster::new(), &facade(1.0), eye);
    let near = drawn(&mut CpuRaster::new(), &furnished(0.2), eye);
    assert_eq!(pale(&bare).0, 0, "no furniture, nothing white");
    // It stands in front of the back wall, hiding some of it.
    let (white, _) = pale(&near);
    assert!(white > 40, "{white} white pixels");
    assert!(
        walls(&near)[0] < walls(&bare)[0],
        "the back wall partly hidden"
    );
    // From the side, furniture deep in the room slides further from where
    // it stood ahead than furniture near the window.
    let slide = |depth: f32| {
        let ahead = pale(&drawn(&mut CpuRaster::new(), &furnished(depth), eye)).1;
        let aside = pale(&drawn(&mut CpuRaster::new(), &furnished(depth), side)).1;
        aside - ahead
    };
    let (shallow, deep) = (slide(0.1), slide(0.9));
    assert!(
        (deep - shallow).abs() > 1.5,
        "slid {shallow} near the window, {deep} deep"
    );
}

#[test]
fn a_drawn_curtain_hangs_behind_the_glass() {
    let eye = vec3(0.0, 0.0, 4.0);
    let curtained = |share: f32| Interior {
        curtain: Some(curtain()),
        curtained: share,
        ..facade(1.0)
    };
    let open = drawn(&mut CpuRaster::new(), &curtained(0.0), eye);
    let shut = drawn(&mut CpuRaster::new(), &curtained(1.0), eye);
    assert_eq!(pale(&open).0, 0, "no curtain drawn");
    let (cloth, _) = pale(&shut);
    assert!(cloth > 300, "{cloth} pixels of curtain");
    // The curtain covers the side walls, not the middle of the back wall:
    // half of it shows between the curtains.
    assert!(walls(&shut)[1] * 2 < walls(&open)[1], "{:?}", walls(&shut));
    assert!(
        walls(&shut)[0] * 3 > walls(&open)[0],
        "{:?} {:?}",
        walls(&shut),
        walls(&open)
    );
}

struct Facade;

impl Draw for Facade {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let mut px = drawn(gpu, &facade(0.6), vec3(0.0, 0.0, 4.0));
        px.extend(drawn(gpu, &facade(0.6), vec3(2.5, 1.0, 3.0)));
        let dressed = Interior {
            curtain: Some(curtain()),
            curtained: 0.5,
            ..furnished(0.5)
        };
        px.extend(drawn(gpu, &dressed, vec3(2.5, 1.0, 3.0)));
        px
    }
}

#[test]
fn interiors_draw_alike_on_every_device_here() {
    let cpu = Facade.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Facade) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (3 * W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
