//! Gaussian splat clouds: drawn where their splats are, blended back to
//! front whichever side they are seen from, hidden behind the opaque
//! surfaces, placed and tinted by their placement, gone with their
//! material; and each GPU device here draws alike.

#![cfg(not(target_arch = "wasm32"))]

mod devices;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{
    Camera, Material, Post, SceneFrame, SceneStats, Shadows, Shape, Splat, SplatHarmonics, Splats,
    instance,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

const W: u32 = 64;
const H: u32 = 48;
const SLOT: SceneSlot = SceneSlot(0);

fn splat(position: Vec3, scale: f32, color: LinearStraight) -> Splat {
    Splat {
        position,
        scale: Vec3::splat(scale),
        rotation: Quat::IDENTITY,
        color,
    }
}

const RED: LinearStraight = LinearStraight::new(1.0, 0.0, 0.0, 0.9);
const BLUE: LinearStraight = LinearStraight::new(0.0, 0.0, 1.0, 0.9);

/// A red splat in front of a blue one along `z`, and a ring of green ones,
/// seen from `eye`, an opaque cube in front of the ring's right side when
/// `cube`: the picture, and what the frame counted.
fn drawn<B: Device>(
    gpu: &mut B,
    eye: Vec3,
    cube: bool,
    tint: LinearStraight,
) -> (Vec<u8>, SceneStats) {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "splats",
    });
    let mut splats = vec![
        splat(vec3(0.0, 0.0, 0.5), 0.4, RED),
        splat(vec3(0.0, 0.0, -0.5), 0.4, BLUE),
    ];
    for k in 0..24 {
        let t = k as f32 / 24.0 * core::f32::consts::TAU;
        splats.push(Splat {
            position: vec3(t.cos() * 2.0, t.sin() * 1.2, 0.0),
            scale: vec3(0.25, 0.1, 0.1),
            rotation: Quat::from_axis_angle(Vec3::Z, t),
            color: LinearStraight::new(0.1, 0.8, 0.2, 1.0),
        });
    }
    let cloud = r
        .create_scene_splats(gpu, &Splats::from(splats))
        .expect("a cloud");
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye,
        target: Vec3::ZERO,
        ..Camera::default()
    };
    f.post = Post::NONE;
    f.lighting.shadows = Shadows::NONE;
    if cube {
        let grey = r.create_scene_material(
            gpu,
            &Material {
                base_color: LinearStraight::new(0.5, 0.5, 0.5, 1.0),
                ..Material::default()
            },
        );
        let toward = eye.normalize();
        f.push_with(
            Shape::Cube,
            grey,
            instance(
                vec3(2.0, 0.0, 0.0) + toward * 1.5,
                Quat::IDENTITY,
                Vec3::splat(0.8),
                LinearStraight::new(1.0, 1.0, 1.0, 1.0),
            ),
        );
    }
    f.push_splats(cloud, instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, tint));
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

/// The red, green and blue of the pixel at `x`, `y`.
fn rgb(px: &[u8], x: u32, y: u32) -> [u8; 3] {
    let i = ((y * W + x) * 4) as usize;
    [px[i + 2], px[i + 1], px[i]]
}

const WHITE: LinearStraight = LinearStraight::new(1.0, 1.0, 1.0, 1.0);

#[test]
fn the_nearer_splat_covers_the_farther_from_either_side() {
    let (front, stats) = drawn(&mut CpuRaster::new(), vec3(0.0, 0.0, 6.0), false, WHITE);
    assert_eq!(stats.splats, 26, "{stats:?}");
    let [r, _, b] = rgb(&front, W / 2, H / 2);
    assert!(r > 150 && b < 60, "{r} {b}");
    let (back, _) = drawn(&mut CpuRaster::new(), vec3(0.0, 0.0, -6.0), false, WHITE);
    let [r, _, b] = rgb(&back, W / 2, H / 2);
    assert!(b > 150 && r < 60, "{r} {b}");
    // The ring about them, its splats where they lie, the corners bare.
    let ring = (0..W)
        .flat_map(|x| (0..H).map(move |y| (x, y)))
        .filter(|&(x, y)| {
            let [r, g, b] = rgb(&front, x, y);
            g > 100 && g > r && g > b
        })
        .count();
    assert!(ring > 60, "{ring}");
    assert_eq!(rgb(&front, 0, 0), [0, 0, 0]);
}

#[test]
fn an_opaque_surface_hides_the_splats_behind_it() {
    let eye = vec3(0.0, 0.0, 6.0);
    let (open, _) = drawn(&mut CpuRaster::new(), eye, false, WHITE);
    let (hidden, _) = drawn(&mut CpuRaster::new(), eye, true, WHITE);
    let green = |px: &[u8]| {
        (W / 2..W)
            .flat_map(|x| (0..H).map(move |y| (x, y)))
            .filter(|&(x, y)| {
                let [r, g, b] = rgb(px, x, y);
                g > 100 && g > r + 40 && g > b + 40
            })
            .count()
    };
    assert!(
        green(&hidden) * 2 < green(&open),
        "{} {}",
        green(&hidden),
        green(&open)
    );
    // The middle, not behind it, as it was.
    assert_eq!(rgb(&hidden, W / 2, H / 2), rgb(&open, W / 2, H / 2));
}

#[test]
fn a_placements_color_tints_and_fades_the_cloud() {
    let eye = vec3(0.0, 0.0, 6.0);
    let (whole, _) = drawn(&mut CpuRaster::new(), eye, false, WHITE);
    let (faded, _) = drawn(
        &mut CpuRaster::new(),
        eye,
        false,
        LinearStraight::new(1.0, 1.0, 1.0, 0.5),
    );
    let (r0, r1) = (rgb(&whole, W / 2, H / 2)[0], rgb(&faded, W / 2, H / 2)[0]);
    assert!(r1 < r0 && r1 > r0 / 4, "{r0} {r1}");
    let (gone, stats) = drawn(
        &mut CpuRaster::new(),
        eye,
        false,
        LinearStraight::new(1.0, 1.0, 1.0, 0.0),
    );
    assert!(
        gone.as_chunks::<4>().0.iter().all(|p| p[..3] == [0, 0, 0]),
        "{stats:?}"
    );
}

#[test]
fn a_cloud_of_none_is_refused_and_one_goes_with_its_material() {
    let mut gpu = CpuRaster::new();
    viso_render::scene3d::link_for(&gpu);
    let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8Unorm);
    assert!(
        r.create_scene_splats(&mut gpu, &Splats::default())
            .is_none()
    );
    let one = Splats::from(vec![splat(Vec3::ZERO, 1.0, RED)]);
    let a = r.create_scene_splats(&mut gpu, &one).unwrap();
    r.release_scene_material(&mut gpu, a);
    let b = r.create_scene_splats(&mut gpu, &one).unwrap();
    assert_eq!(a, b, "its id handed out again");
}

struct Cloud;

impl Draw for Cloud {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        drawn(gpu, vec3(1.5, 1.0, 6.0), true, WHITE).0
    }
}

#[test]
fn splats_draw_alike_on_every_device_here() {
    let cpu = Cloud.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Cloud) {
        let off = differing(&cpu, &px, 8);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

/// A grey splat whose harmonics blue it seen from in front (`+z`) and
/// redden it from behind, seen from `eye`: the picture.
fn shaded<B: Device>(gpu: &mut B, eye: Vec3) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "shaded splats",
    });
    // sRGB half grey; the second coefficient goes with `z` along the way
    // from the eye.
    let grey = 0.214;
    let splats = Splats {
        splats: vec![splat(
            Vec3::ZERO,
            0.6,
            LinearStraight::new(grey, grey, grey, 1.0),
        )],
        harmonics: SplatHarmonics::new(1, &[[0.0; 3], [0.8, 0.0, -0.8], [0.0; 3]]),
    };
    let cloud = r.create_scene_splats(gpu, &splats).expect("a cloud");
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye,
        target: Vec3::ZERO,
        ..Camera::default()
    };
    f.post = Post::NONE;
    f.lighting.shadows = Shadows::NONE;
    f.push_splats(
        cloud,
        instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, WHITE),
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
fn a_splats_higher_harmonics_color_it_by_the_side_it_is_seen_from() {
    let front = shaded(&mut CpuRaster::new(), vec3(0.0, 0.0, 4.0));
    let behind = shaded(&mut CpuRaster::new(), vec3(0.0, 0.0, -4.0));
    let [fr, _, fb] = rgb(&front, W / 2, H / 2);
    let [br, _, bb] = rgb(&behind, W / 2, H / 2);
    assert!(fb > fr + 60, "in front: {fr} red, {fb} blue");
    assert!(br > bb + 60, "behind: {br} red, {bb} blue");
}

struct Shaded;

impl Draw for Shaded {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        shaded(gpu, vec3(2.0, 1.0, -4.0))
    }
}

#[test]
fn shaded_splats_draw_alike_on_every_device_here() {
    let cpu = Shaded.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Shaded) {
        let off = differing(&cpu, &px, 8);
        assert!(
            off * 100 < (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

/// Side of the sunlit pictures.
const SUN: u32 = 96;

/// What stands over the sunlit ground.
#[derive(Clone, Copy, PartialEq)]
enum Over {
    Nothing,
    /// A ball of opaque splats, casting where it says.
    Splats {
        casting: bool,
    },
    /// An opaque sphere as wide as the splats show.
    Sphere,
}

/// The ground seen from above in the sun under `over`: the picture.
fn sunlit<B: Device>(gpu: &mut B, over: Over) -> Vec<u8> {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([SUN as f32, SUN as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: SUN,
        height: SUN,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "sunlit",
    });
    let mut f = SceneFrame::new();
    f.camera = Camera {
        eye: vec3(0.0, 12.0, 0.01),
        target: Vec3::ZERO,
        ..Camera::default()
    };
    f.post = Post::NONE;
    f.lighting.direction = vec3(-0.8, 1.0, 0.3);
    f.lighting.ambient = 0.2;
    f.lighting.reflections = 0.0;
    f.lighting.occlusion = viso_render::scene3d::AmbientOcclusion::NONE;
    f.push(
        Shape::Plane,
        instance(
            Vec3::ZERO,
            Quat::IDENTITY,
            vec3(20.0, 1.0, 20.0),
            LinearStraight::new(0.8, 0.8, 0.8, 1.0),
        ),
    );
    let (centre, radius) = (vec3(-1.0, 2.0, 0.0), 0.6);
    let blue = LinearStraight::new(0.1, 0.1, 0.9, 1.0);
    match over {
        Over::Splats { casting } => {
            // Its surface, a splat to each of a spiral's points.
            let n = 400;
            let splats: Vec<Splat> = (0..n)
                .map(|i| {
                    let y = 1.0 - 2.0 * (i as f32 + 0.5) / n as f32;
                    let t = i as f32 * 2.399_963;
                    let ring = (1.0 - y * y).sqrt();
                    splat(
                        centre + vec3(ring * t.cos(), y, ring * t.sin()) * radius,
                        0.08,
                        blue,
                    )
                })
                .collect();
            let cloud = r
                .create_scene_splats(gpu, &Splats::from(splats))
                .expect("a cloud");
            let place = instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, WHITE);
            if casting {
                f.push_splats_casting(cloud, place);
            } else {
                f.push_splats(cloud, place);
            }
        }
        Over::Sphere => f.push(
            Shape::Sphere,
            instance(centre, Quat::IDENTITY, Vec3::splat(radius + 0.09), blue),
        ),
        Over::Nothing => {}
    }
    r.swap_scene(SLOT, &mut f);
    r.upload(
        gpu,
        &[Primitive::Scene(SceneDraw {
            rect: Rect {
                x: 0.0,
                y: 0.0,
                w: SUN as f32,
                h: SUN as f32,
            },
            slot: SLOT,
            revision: 1,
            mask: None,
        })],
    );
    r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [SUN as f32, SUN as f32]);
    gpu.read(target)
}

/// Each pixel where the ground of `px` shows (grey, not the blue caster)
/// darker than in `lit`.
fn shadowed(lit: &[u8], px: &[u8]) -> Vec<bool> {
    lit.as_chunks::<4>()
        .0
        .iter()
        .zip(px.as_chunks::<4>().0)
        .map(|(l, p)| {
            u16::from(p[0]) <= u16::from(p[2]) + 12 && u16::from(p[2]) + 25 < u16::from(l[2])
        })
        .collect()
}

#[test]
fn a_ball_of_splats_casts_the_shadow_a_sphere_there_would() {
    let mut gpu = CpuRaster::new();
    let lit = sunlit(&mut gpu, Over::Nothing);
    let splats = shadowed(&lit, &sunlit(&mut gpu, Over::Splats { casting: true }));
    let sphere = shadowed(&lit, &sunlit(&mut gpu, Over::Sphere));
    let (a, b) = (
        splats.iter().filter(|&&s| s).count(),
        sphere.iter().filter(|&&s| s).count(),
    );
    let both = splats
        .iter()
        .zip(&sphere)
        .filter(|(x, y)| **x && **y)
        .count();
    assert!(b > 100, "the sphere's shadow, {b} pixels");
    assert!(
        a * 100 > b * 75 && a * 100 < b * 130,
        "{a} pixels against {b}"
    );
    assert!(both * 100 > b * 70, "{both} of {b} alike");
    // Pushed to be drawn alone, it casts none.
    let unshadowed = shadowed(&lit, &sunlit(&mut gpu, Over::Splats { casting: false }));
    assert_eq!(unshadowed.iter().filter(|&&s| s).count(), 0);
}

struct Sunlit;

impl Draw for Sunlit {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        sunlit(gpu, Over::Splats { casting: true })
    }
}

#[test]
fn splat_shadows_draw_alike_on_every_device_here() {
    let cpu = Sunlit.draw(&mut CpuRaster::new());
    for (device, px) in on_devices(&Sunlit) {
        let off = differing(&cpu, &px, 8);
        assert!(
            off * 100 < (SUN * SUN) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
}

/// A crowd too large to sort on the frame's thread: three layers of
/// translucent splats (red behind, green, blue in front along `z`), seen
/// from each of `views` in turn by one renderer: the pictures, and what the
/// last frame counted.
fn crowd<B: Device>(gpu: &mut B, views: &[Vec3]) -> (Vec<Vec<u8>>, SceneStats) {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "crowd",
    });
    let colors = [
        LinearStraight::new(1.0, 0.1, 0.1, 0.5),
        LinearStraight::new(0.1, 1.0, 0.1, 0.5),
        LinearStraight::new(0.1, 0.1, 1.0, 0.5),
    ];
    let splats: Vec<Splat> = (0..75_000u32)
        .map(|k| {
            let (layer, i) = ((k % 3) as usize, k / 3);
            let (x, y) = ((i % 160) as f32 / 160.0, (i / 160) as f32 / 157.0);
            splat(
                vec3(x * 4.0 - 2.0, y * 3.0 - 1.5, layer as f32 * 0.6 - 0.6),
                0.03,
                colors[layer],
            )
        })
        .collect();
    let cloud = r
        .create_scene_splats(gpu, &Splats::from(splats))
        .expect("a cloud");
    let mut pictures = Vec::new();
    let mut stats = SceneStats::default();
    for (k, &from) in views.iter().enumerate() {
        let mut f = SceneFrame::new();
        f.camera = Camera {
            eye: from,
            target: Vec3::ZERO,
            ..Camera::default()
        };
        f.post = Post::NONE;
        f.lighting.shadows = Shadows::NONE;
        f.push_splats(
            cloud,
            instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, WHITE),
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
                revision: 1 + k as u64,
                mask: None,
            })],
        );
        r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
        stats = r.take_scene_stats();
        pictures.push(gpu.read(target));
    }
    (pictures, stats)
}

const FRONT: Vec3 = vec3(0.5, 0.3, 5.0);
const BEHIND: Vec3 = vec3(-0.5, 0.3, -5.0);

struct Crowd;

impl Draw for Crowd {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        crowd(gpu, &[FRONT, BEHIND]).0.concat()
    }
}

#[test]
fn a_crowd_sorted_on_the_device_draws_as_one_sorted_on_the_host() {
    // The host's reference: each view a cloud's first, sorted at once.
    let front = crowd(&mut CpuRaster::new(), &[FRONT]).0.remove(0);
    let back = crowd(&mut CpuRaster::new(), &[BEHIND]).0.remove(0);
    // Back to front each way: blue nearest from the front, red from behind.
    let [r, _, b] = rgb(&front, W / 2, H / 2);
    assert!(u32::from(b) > 2 * u32::from(r), "blue in front: {r} {b}");
    let [r, _, b] = rgb(&back, W / 2, H / 2);
    assert!(u32::from(r) > 2 * u32::from(b), "red in front: {r} {b}");
    let cpu = [front, back].concat();
    // A device sorting turns at once, its frame sorted again on it.
    for (device, px) in on_devices(&Crowd) {
        let off = differing(&cpu, &px, 8);
        assert!(
            off * 100 < 2 * (W * H) as usize,
            "{off} pixels differ between the CPU raster and {device}"
        );
    }
    #[cfg(target_vendor = "apple")]
    if let Some(mut gpu) = viso_gpu::MetalBackend::try_new() {
        let (_, stats) = crowd(&mut gpu, &[FRONT, BEHIND]);
        assert_eq!(stats.compute_dispatches, 9, "the turn sorted on the device");
        assert!(stats.uploaded < 1000, "no splat written from the host");
    }
}

/// What the device's sort costs a frame: a million splats drawn turned
/// (sorted) against drawn again unturned (not), each waited for.
#[test]
#[ignore = "a timing, not a check"]
#[cfg(target_vendor = "apple")]
fn how_long_the_device_sort_takes() {
    use viso_gpu::GpuBackend;
    let Some(mut gpu) = viso_gpu::MetalBackend::try_new() else {
        return;
    };
    let gpu = &mut gpu;
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8Unorm);
    let (w, h) = (1280u32, 720u32);
    r.set_surface_size([w as f32, h as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: w,
        height: h,
        format: TextureFormat::Bgra8Unorm,
        render_target: true,
        label: "crowd",
    });
    let splats: Vec<Splat> = (0..1_000_000u32)
        .map(|k| {
            let h = k.wrapping_mul(2_654_435_761);
            let f = |s: u32| ((h >> s) & 1023) as f32 / 1023.0 - 0.5;
            splat(
                vec3(f(0) * 4.0, f(10) * 3.0, f(20) * 2.0),
                0.01,
                LinearStraight::new(0.5, 0.6, 0.7, 0.5),
            )
        })
        .collect();
    let cloud = r.create_scene_splats(gpu, &Splats::from(splats)).unwrap();
    let frame = |r: &mut Renderer, gpu: &mut viso_gpu::MetalBackend, k: u64, a: f32| {
        let mut f = SceneFrame::new();
        f.camera = Camera {
            eye: vec3(5.0 * a.sin(), 0.5, 5.0 * a.cos()),
            target: Vec3::ZERO,
            ..Camera::default()
        };
        f.post = Post::NONE;
        f.lighting.shadows = Shadows::NONE;
        f.push_splats(
            cloud,
            instance(Vec3::ZERO, Quat::IDENTITY, Vec3::ONE, WHITE),
        );
        r.swap_scene(SLOT, &mut f);
        r.upload(
            gpu,
            &[Primitive::Scene(SceneDraw {
                rect: Rect {
                    x: 0.0,
                    y: 0.0,
                    w: w as f32,
                    h: h as f32,
                },
                slot: SLOT,
                revision: k,
                mask: None,
            })],
        );
        let start = std::time::Instant::now();
        r.render_to_texture(gpu, target, [0.0; 4], [w as f32, h as f32]);
        let _ = gpu.read(target);
        start.elapsed().as_secs_f64() * 1e3
    };
    let (mut sorted, mut still) = (0.0, 0.0);
    let mut k = 1;
    for i in 0..12 {
        let a = i as f32 * 0.3;
        let s = frame(&mut r, gpu, k, a);
        let t = frame(&mut r, gpu, k + 1, a);
        k += 2;
        if i >= 2 {
            sorted += s / 10.0;
            still += t / 10.0;
        }
    }
    println!("a million splats: {sorted:.2} ms turned and sorted, {still:.2} ms unturned");
}
