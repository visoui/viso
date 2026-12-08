//! The environment drawn as the dome behind a scene, sharp from its map or
//! blurred from its levels; the stars of the night sky; and each GPU device
//! here draws them as the CPU raster does.

mod devices;

use std::sync::Arc;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{Camera, Dome, Environment, SceneFrame, Shadows, Shape, Sky, instance};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

/// A 256 × 128 map: red ahead (`-z`), blue to the right (`+x`), green
/// behind and to the left, a white band at the horizon ahead.
fn map() -> Arc<Environment> {
    let (w, h) = (256usize, 128usize);
    let mut texels = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let u = (x as f32 + 0.5) / w as f32;
            let c = if (y as i32 - 64).abs() < 2 && (0.4..0.6).contains(&u) {
                [2.0, 2.0, 2.0]
            } else if (0.375..0.625).contains(&u) {
                [0.8, 0.05, 0.05]
            } else if (0.625..0.875).contains(&u) {
                [0.05, 0.05, 0.8]
            } else {
                [0.05, 0.6, 0.05]
            };
            texels.push(c);
        }
    }
    Arc::new(Environment::from_equirect(w as u32, h as u32, &texels))
}

/// What the eye sees looking along `look` from the origin, a gray box
/// before it, the frame's sky `sky` or else a dome of `dome` over
/// `environment`; drawn on `gpu`.
fn drawn<B: Device>(
    gpu: &mut B,
    look: Vec3,
    environment: Option<Arc<Environment>>,
    dome: Option<Dome>,
    sky: Option<Sky>,
) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "dome",
    });
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: Vec3::ZERO,
        target: look,
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    f.environment = environment;
    f.dome = dome;
    f.sky = sky;
    f.lighting.shadows = Shadows::NONE;
    f.push(
        Shape::Cube,
        instance(
            look.normalize() * 6.0 + vec3(0.0, -2.0, 0.0),
            Quat::IDENTITY,
            Vec3::new(0.5, 0.5, 0.5),
            LinearStraight::new(0.5, 0.5, 0.5, 1.0),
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
    gpu.read(target)
}

/// The red, green and blue of BGRA bytes `px` at `(x, y)`.
fn at(px: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * W + x) * 4) as usize;
    [px[i + 2], px[i + 1], px[i]]
}

/// The largest step between neighbours along a row above the middle.
fn edge(px: &[u8]) -> u32 {
    (0..W - 1)
        .map(|x| {
            let (a, b) = (at(px, x, H / 4), at(px, x + 1, H / 4));
            (0..3).map(|i| u32::from(a[i].abs_diff(b[i]))).sum::<u32>()
        })
        .max()
        .unwrap_or(0)
}

#[test]
fn the_dome_shows_the_environment_behind_the_scene() {
    let ahead = drawn(
        &mut CpuRaster::new(),
        vec3(0.0, 0.3, -1.0),
        Some(map()),
        Some(Dome::default()),
        None,
    );
    let sky = at(&ahead, W / 2, 8);
    assert!(sky[0] > 120 && sky[1] < 60 && sky[2] < 60, "{sky:?} ahead");
    let right = drawn(
        &mut CpuRaster::new(),
        vec3(1.0, 0.3, 0.0),
        Some(map()),
        Some(Dome::default()),
        None,
    );
    let sky = at(&right, W / 2, 8);
    assert!(sky[2] > 120 && sky[0] < 60, "{sky:?} to the right");
    // The box before it still shows.
    let none = drawn(
        &mut CpuRaster::new(),
        vec3(0.0, 0.3, -1.0),
        Some(map()),
        None,
        None,
    );
    assert_eq!(at(&none, W / 2, 8), [0, 0, 0], "no dome, the background");
}

#[test]
fn a_blurred_dome_softens_its_edges() {
    // Toward where the red meets the blue.
    let look = vec3(0.707, 0.0, -0.707);
    let sharp = drawn(
        &mut CpuRaster::new(),
        look,
        Some(map()),
        Some(Dome::default()),
        None,
    );
    let soft = drawn(
        &mut CpuRaster::new(),
        look,
        Some(map()),
        Some(Dome {
            blur: 0.6,
            ..Dome::default()
        }),
        None,
    );
    let (a, b) = (edge(&sharp), edge(&soft));
    assert!(b * 3 < a, "the edge: {a} sharp, {b} blurred");
}

fn night(stars: f32) -> Sky {
    Sky {
        sun: vec3(0.3, -0.4, -1.0),
        stars,
        ..Sky::default()
    }
}

/// How many pixels of BGRA bytes `px` above its middle row are brighter
/// than the night around them.
fn lit(px: &[u8]) -> usize {
    (0..H / 2)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .filter(|&(x, y)| at(px, x, y).iter().any(|&c| c > 40))
        .count()
}

#[test]
fn stars_come_out_at_night() {
    let look = vec3(0.0, 0.6, -1.0);
    let starry = lit(&drawn(
        &mut CpuRaster::new(),
        look,
        None,
        None,
        Some(night(1.0)),
    ));
    let dark = lit(&drawn(
        &mut CpuRaster::new(),
        look,
        None,
        None,
        Some(night(0.0)),
    ));
    let day = lit(&drawn(
        &mut CpuRaster::new(),
        look,
        None,
        None,
        Some(Sky {
            sun: vec3(0.3, 0.8, -1.0),
            stars: 1.0,
            ..Sky::default()
        }),
    ));
    assert!(starry > 8 && starry < 300, "{starry} pixels of stars");
    assert_eq!(dark, 0);
    // By day the sky itself is bright; no star shows over it.
    let day_alone = lit(&drawn(
        &mut CpuRaster::new(),
        look,
        None,
        None,
        Some(Sky {
            sun: vec3(0.3, 0.8, -1.0),
            ..Sky::default()
        }),
    ));
    assert_eq!(day, day_alone);
}

struct Domed;

impl Draw for Domed {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let look = vec3(0.3, 0.2, -1.0);
        let mut px = drawn(gpu, look, Some(map()), Some(Dome::default()), None);
        px.extend(drawn(
            gpu,
            look,
            Some(map()),
            Some(Dome {
                blur: 0.5,
                strength: 0.7,
            }),
            None,
        ));
        px.extend(drawn(
            gpu,
            vec3(0.0, 0.6, -1.0),
            None,
            None,
            Some(night(1.0)),
        ));
        px
    }
}

#[test]
fn domes_and_stars_draw_alike_on_every_device_here() {
    let cpu = Domed.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Domed) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (3 * W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
