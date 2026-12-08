//! A terrain shows each layer where its splat map weighs it, tiled across
//! the ground; where layers meet, the higher one shows rather than both
//! fading through each other; its relief shades the layers' heights; with
//! cliffs a wall is tiled from the side, not streaked; and each GPU device
//! here draws it as the CPU raster does.

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::model::{ImageKind, ModelImage};
use viso_render::scene3d::{Camera, SceneFrame, Shadows, Shape, Terrain, TerrainLayer, instance};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 96;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);
const TEXELS: u32 = 16;

/// A layer of `rgb`, its height a checker of four-texel squares, high and
/// low, where `bumpy`, else halfway everywhere.
fn layer(rgb: [u8; 3], bumpy: bool, roughness: f32) -> TerrainLayer {
    let mut px = Vec::new();
    for y in 0..TEXELS {
        for x in 0..TEXELS {
            let height = match bumpy {
                true if (x / 4 + y / 4) % 2 == 0 => 255,
                true => 0,
                false => 128,
            };
            px.extend([rgb[0], rgb[1], rgb[2], height]);
        }
    }
    TerrainLayer {
        image: ModelImage::mipped(TEXELS, TEXELS, px, ImageKind::Color),
        roughness,
    }
}

/// Red stones far off fading into blue sand near the eye, mixed over a
/// band `blend` wide.
fn ground(blend: f32) -> Terrain {
    let mut splat = Vec::new();
    for _ in 0..TEXELS {
        for x in 0..TEXELS {
            let far = (255 * (TEXELS - 1 - x) / (TEXELS - 1)) as u8;
            splat.extend([far, 255 - far, 0, 0]);
        }
    }
    Terrain {
        layers: [
            layer([200, 40, 30], true, 0.9),
            layer([30, 60, 200], false, 0.9),
            layer([40, 200, 40], false, 0.9),
            layer([128, 128, 128], false, 0.9),
        ],
        splat: ModelImage::mipped(TEXELS, TEXELS, splat, ImageKind::Data),
        tile: 0.5,
        blend,
        relief: 0.0,
        cliffs: false,
    }
}

/// Every layer a black and white checker of four-texel squares.
fn checkered(cliffs: bool) -> Terrain {
    let mut px = Vec::new();
    for y in 0..TEXELS {
        for x in 0..TEXELS {
            let v = if (x / 4 + y / 4) % 2 == 0 { 230 } else { 20 };
            px.extend([v, v, v, 128]);
        }
    }
    let layer = TerrainLayer {
        image: ModelImage::mipped(TEXELS, TEXELS, px, ImageKind::Color),
        roughness: 0.9,
    };
    Terrain {
        layers: [layer.clone(), layer.clone(), layer.clone(), layer],
        splat: ModelImage::mipped(1, 1, vec![255, 0, 0, 0], ImageKind::Data),
        tile: 0.5,
        blend: 0.1,
        relief: 0.0,
        cliffs,
    }
}

/// A ground plane in `terrain` seen from above and ahead, drawn on `gpu`.
fn drawn<B: Device>(gpu: &mut B, terrain: &Terrain) -> Vec<u8> {
    drawn_with(gpu, terrain, true, false)
}

/// The ground plane where `ground`, and a wall facing the eye behind it
/// where `wall`, in `terrain`, drawn on `gpu`.
fn drawn_with<B: Device>(gpu: &mut B, terrain: &Terrain, ground: bool, wall: bool) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "terrain",
    });
    let material = r
        .create_scene_terrain(gpu, terrain)
        .expect("the terrain's images upload");
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 3.0, 2.0),
        target: vec3(0.0, 0.0, 0.0),
        ..Camera::default()
    };
    f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    f.lighting.sky = [0.3, 0.3, 0.3];
    f.lighting.ground = [0.1; 3];
    f.lighting.direction = vec3(0.2, 1.0, 0.3);
    f.lighting.shadows = Shadows::NONE;
    let white = LinearStraight::new(1.0, 1.0, 1.0, 1.0);
    if ground {
        f.push_with(
            Shape::Plane,
            material,
            instance(Vec3::ZERO, Quat::IDENTITY, Vec3::new(2.0, 1.0, 1.2), white),
        );
    }
    if wall {
        let upright = Quat::from_axis_angle(vec3(1.0, 0.0, 0.0), core::f32::consts::FRAC_PI_2);
        f.push_with(
            Shape::Plane,
            material,
            instance(
                vec3(0.0, 0.4, -0.4),
                upright,
                Vec3::new(1.6, 1.0, 0.8),
                white,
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
    let px = gpu.read(target);
    r.release_scene_material(gpu, material);
    px
}

/// The mean red and blue of BGRA bytes `px` over columns `xs`, rows
/// `ys`.
fn mean(px: &[u8], xs: std::ops::Range<u32>, ys: std::ops::Range<u32>) -> [f32; 2] {
    let (mut sum, mut n) = ([0.0f32; 2], 0.0);
    for y in ys {
        for x in xs.clone() {
            let i = ((y * W + x) * 4) as usize;
            sum[0] += f32::from(px[i + 2]);
            sum[1] += f32::from(px[i]);
            n += 1.0;
        }
    }
    sum.map(|s| s / n)
}

/// How many pixels about where the layers meet show both at once: red
/// and blue each a good share of the brighter.
fn mixed(px: &[u8]) -> usize {
    let mut n = 0;
    for y in H / 2 - 8..H / 2 + 8 {
        for x in 16..W - 16 {
            let i = ((y * W + x) * 4) as usize;
            let (r, b) = (u32::from(px[i + 2]), u32::from(px[i]));
            if r.min(b) * 10 > r.max(b) * 6 && r.max(b) > 20 {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn each_layer_shows_where_the_splat_map_weighs_it() {
    let px = drawn(&mut CpuRaster::new(), &ground(0.1));
    let xs = W / 2 - 16..W / 2 + 16;
    let far = mean(&px, xs.clone(), 18..24);
    let near = mean(&px, xs, 42..50);
    assert!(far[0] > far[1] * 2.0, "far {far:?}: red stones");
    assert!(near[1] > near[0] * 2.0, "near {near:?}: blue sand");
}

#[test]
fn where_layers_meet_the_higher_one_shows() {
    let fading = mixed(&drawn(&mut CpuRaster::new(), &ground(2.0)));
    let rising = mixed(&drawn(&mut CpuRaster::new(), &ground(0.05)));
    assert!(
        rising * 3 < fading,
        "{fading} pixels mixed cross-fading, {rising} by height"
    );
}

/// How many pixels differ from the one beside them, across (`down`
/// false) or below, by more than `step` in any channel.
fn edges(px: &[u8], down: bool, step: u8) -> usize {
    let (dx, dy) = if down { (0, 1) } else { (1, 0) };
    let mut n = 0;
    for y in 0..H - dy {
        for x in 0..W - dx {
            let i = ((y * W + x) * 4) as usize;
            let j = (((y + dy) * W + x + dx) * 4) as usize;
            if (0..3).any(|c| px[i + c].abs_diff(px[j + c]) > step) {
                n += 1;
            }
        }
    }
    n
}

#[test]
fn the_relief_shades_the_layers_heights() {
    let flat = drawn(&mut CpuRaster::new(), &ground(0.1));
    let raised = drawn(
        &mut CpuRaster::new(),
        &Terrain {
            relief: 0.05,
            ..ground(0.1)
        },
    );
    // Only the stones far off are bumpy; the sand near the eye is level.
    let (flat_far, raised_far) = (
        mean(&flat, 16..W - 16, 18..24),
        mean(&raised, 16..W - 16, 18..24),
    );
    let shaded = |px: &[u8]| {
        let mut n = 0;
        for y in 16..26 {
            for x in 16..W - 16 {
                let i = ((y * W + x) * 4) as usize;
                if px[i + 2].abs_diff(px[i + 6]) > 6 {
                    n += 1;
                }
            }
        }
        n
    };
    assert!(
        shaded(&raised) > shaded(&flat) * 3 + 20,
        "{} shaded edges raised, {} flat; far {flat_far:?} {raised_far:?}",
        shaded(&raised),
        shaded(&flat)
    );
    let near = |px: &[u8]| mean(px, W / 2 - 16..W / 2 + 16, 46..52);
    let (a, b) = (near(&flat), near(&raised));
    assert!(
        (a[1] - b[1]).abs() < 2.0,
        "the level sand as it was: {a:?} {b:?}"
    );
}

#[test]
fn with_cliffs_a_wall_is_tiled_from_the_side() {
    let streaked = edges(
        &drawn_with(&mut CpuRaster::new(), &checkered(false), false, true),
        true,
        40,
    );
    let tiled = edges(
        &drawn_with(&mut CpuRaster::new(), &checkered(true), false, true),
        true,
        40,
    );
    assert!(
        tiled > streaked * 2 + 40,
        "{tiled} edges down the wall with cliffs, {streaked} without"
    );
    // The ground alone reads alike either way.
    let a = drawn_with(&mut CpuRaster::new(), &checkered(false), true, false);
    let b = drawn_with(&mut CpuRaster::new(), &checkered(true), true, false);
    assert!(differing(&a, &b, 2) < 10, "the ground with cliffs");
}

struct Ground;

impl Draw for Ground {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        drawn(gpu, &ground(0.1))
    }
}

/// The ground and a wall, raised and with cliffs.
struct Cliffs;

impl Draw for Cliffs {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        let terrain = Terrain {
            relief: 0.05,
            cliffs: true,
            ..ground(0.1)
        };
        drawn_with(gpu, &terrain, true, true)
    }
}

#[test]
fn terrain_draws_alike_on_every_device_here() {
    let cpu = Ground.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Ground) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

#[test]
fn relief_and_cliffs_draw_alike_on_every_device_here() {
    let cpu = Cliffs.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Cliffs) {
        let off = differing(&cpu, &px, 4);
        assert!(
            off * 50 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}
