//! A traced view: a frame naming a still world is path traced through it,
//! one more path a pixel each fill, its picture the CPU path tracer's mean
//! of as many paths, exposed and tone mapped; it starts over when the
//! camera moves, stops refilling once it holds its paths, and each GPU
//! device here draws it as the CPU raster does.

mod devices;

use std::sync::Arc;

use devices::{Device, Draw, differing, on_devices};
use viso_gpu::{CpuRaster, TextureDesc, TextureFormat};
use viso_math::{LinearStraight, Mat4, Vec3, vec3};
use viso_render::scene3d::{
    BakeScene, Camera, Denoise, PathTracer, ProbeLight, SceneFrame, SceneMesh, Shape, Trace,
    TracedView, TracedWorld, trace_srgb8,
};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};

/// A target as large as the lane's targets step, so the view's pixels are
/// the tracer's.
const W: u32 = 128;
const H: u32 = 64;
const SLOT: SceneSlot = SceneSlot(0);

fn mesh(shape: Shape) -> SceneMesh {
    let (vertices, indices) = shape.geometry();
    let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
    SceneMesh::new(vertices, &[], &indices)
}

fn placed(at: [f32; 3], half: [f32; 3]) -> Mat4 {
    Mat4::from_translation(Vec3::new(at[0], at[1], at[2]))
        .mul(&Mat4::from_scale(Vec3::new(half[0], half[1], half[2])))
}

/// A grey ground, a red ball and a blue box on it.
fn world() -> BakeScene {
    let cube = mesh(Shape::Cube);
    let ball = mesh(Shape::Sphere);
    BakeScene::shaded([
        (&cube, placed([0.0, -0.5, 0.0], [8.0, 0.5, 8.0]), [0.6; 3]),
        (&ball, placed([-1.2, 1.0, 0.0], [1.0; 3]), [0.8, 0.3, 0.2]),
        (&cube, placed([1.3, 0.7, 0.5], [0.7; 3]), [0.2, 0.5, 0.8]),
    ])
}

fn camera(x: f32) -> Camera {
    Camera {
        eye: vec3(x, 3.0, 7.0),
        target: vec3(0.0, 0.8, 0.0),
        ..Camera::default()
    }
}

fn frame(
    world: &Arc<TracedWorld>,
    camera: Camera,
    samples: u32,
    denoise: Option<Denoise>,
) -> SceneFrame {
    let mut f = SceneFrame::new();
    f.camera = camera;
    f.background = LinearStraight::new(0.0, 0.0, 0.0, 1.0);
    f.lighting.direction = vec3(0.5, 1.0, 0.4);
    // Drawn, a frame would show this; traced, it shows the world.
    f.push(
        Shape::Cube,
        viso_render::scene3d::instance(
            Vec3::ZERO,
            viso_math::Quat::IDENTITY,
            Vec3::new(9.0, 9.0, 9.0),
            LinearStraight::new(1.0, 0.0, 1.0, 1.0),
        ),
    );
    f.traced = Some(TracedView {
        samples,
        denoise,
        ..TracedView::new(Arc::clone(world))
    });
    f
}

/// `frames` frames of the traced view drawn on `gpu`, the camera moved to
/// `moved` before the last `after` of them; the last picture and the paths
/// a pixel the renderer traced in all.
fn drawn<B: Device>(
    gpu: &mut B,
    world: &Arc<TracedWorld>,
    frames: u32,
    moved: Option<(f32, u32)>,
    samples: u32,
    denoise: Option<Denoise>,
) -> (Vec<u8>, u32) {
    viso_render::scene3d::link_for(gpu);
    let mut r = Renderer::new(gpu, TextureFormat::Bgra8UnormSrgb);
    r.set_surface_size([W as f32, H as f32], 1.0);
    let target = gpu.create_texture(&TextureDesc {
        width: W,
        height: H,
        format: TextureFormat::Bgra8UnormSrgb,
        render_target: true,
        label: "traced",
    });
    let rect = Rect {
        x: 0.0,
        y: 0.0,
        w: W as f32,
        h: H as f32,
    };
    let mut f = frame(world, camera(0.0), samples, denoise);
    r.swap_scene(SLOT, &mut f);
    let mut traced = 0;
    for k in 0..frames {
        if let Some((x, after)) = moved
            && k == frames - after
        {
            let mut f = frame(world, camera(x), samples, denoise);
            r.swap_scene(SLOT, &mut f);
        }
        r.upload(
            gpu,
            &[Primitive::Scene(SceneDraw {
                rect,
                slot: SLOT,
                revision: 1,
                mask: None,
            })],
        );
        r.render_to_texture(gpu, target, [0.0, 0.0, 0.0, 1.0], [W as f32, H as f32]);
        traced += r.take_scene_stats().traced;
    }
    (gpu.read(target), traced)
}

/// The CPU path tracer's picture of `samples` paths a pixel from `camera`,
/// as BGRA bytes.
fn traced(world: &BakeScene, camera: &Camera, samples: u32) -> Vec<u8> {
    let f = frame(
        &Arc::new(TracedWorld::new(world).unwrap()),
        *camera,
        1,
        None,
    );
    let light = ProbeLight::of(&f.lighting, &f.lighting.sky_environment());
    let mut tracer = PathTracer::new(W, H);
    tracer.trace(world, &light, camera, &Trace::DEFAULT, samples);
    trace_srgb8(&tracer.image(), f.lighting.exposure)
        .into_iter()
        .flat_map(|[r, g, b, a]| [b, g, r, a])
        .collect()
}

#[test]
fn a_traced_view_is_the_path_tracers_mean_and_starts_over_when_the_camera_moves() {
    let scene = world();
    let packed = Arc::new(TracedWorld::new(&scene).expect("a world"));
    // Eight frames traced, then four more drawn of a view that holds its
    // eight paths.
    let (px, count) = drawn(&mut CpuRaster::new(), &packed, 12, None, 8, None);
    assert_eq!(count, 8, "eight paths a pixel, then no more");
    let want = traced(&scene, &camera(0.0), 8);
    let off = differing(&px, &want, 3);
    assert!(off * 100 < (W * H) as usize, "{off} pixels apart");
    // No magenta: the frame's own meshes are not drawn.
    assert!(
        px.as_chunks::<4>()
            .0
            .iter()
            .all(|p| !(p[0] > 200 && p[2] > 200 && p[1] < 50))
    );

    // Moved for the last three: three paths of the new view.
    let (px, count) = drawn(&mut CpuRaster::new(), &packed, 6, Some((1.5, 3)), 16, None);
    assert_eq!(count, 6);
    let want = traced(&scene, &camera(1.5), 3);
    let off = differing(&px, &want, 3);
    assert!(
        off * 100 < (W * H) as usize,
        "{off} pixels apart after the move"
    );
}

/// The luminance of BGRA bytes, as a share of white.
fn lum(p: &[u8]) -> f32 {
    (0.0722 * p[0] as f32 + 0.7152 * p[1] as f32 + 0.2126 * p[2] as f32) / 255.0
}

/// The root of the mean square of `a`'s luminance's difference from `b`'s
/// over pixels `at`.
fn rmse(a: &[u8], b: &[u8], at: &[usize]) -> f32 {
    let sum: f32 = at
        .iter()
        .map(|&i| (lum(&a[i * 4..]) - lum(&b[i * 4..])).powi(2))
        .sum();
    (sum / at.len() as f32).sqrt()
}

#[test]
fn a_denoised_traced_view_of_a_few_paths_reads_near_many() {
    let scene = world();
    let packed = Arc::new(TracedWorld::new(&scene).expect("a world"));
    let truth = traced(&scene, &camera(0.0), 256);
    let (noisy, _) = drawn(&mut CpuRaster::new(), &packed, 4, None, 4, None);
    let (clean, _) = drawn(
        &mut CpuRaster::new(),
        &packed,
        4,
        None,
        4,
        Some(Denoise::DEFAULT),
    );
    // Where the picture is smooth (each pixel within 0.03 of its eight
    // neighbours), the noise is mostly gone.
    let (w, h) = (W as usize, H as usize);
    let smooth: Vec<usize> = (0..w * h)
        .filter(|&i| {
            let (x, y) = (i % w, i / w);
            x > 0 && y > 0 && x + 1 < w && y + 1 < h && {
                let l = lum(&truth[i * 4..]);
                (0..9).all(|k| {
                    let q = (y + k / 3 - 1) * w + x + k % 3 - 1;
                    (lum(&truth[q * 4..]) - l).abs() < 0.03
                })
            }
        })
        .collect();
    assert!(smooth.len() > w * h / 3, "{}", smooth.len());
    let (before, after) = (rmse(&noisy, &truth, &smooth), rmse(&clean, &truth, &smooth));
    assert!(after < 0.4 * before, "{after} against {before}");
    // The light kept: the mean within 2 %.
    let all: Vec<usize> = (0..w * h).collect();
    let mean = |p: &[u8]| all.iter().map(|&i| lum(&p[i * 4..])).sum::<f32>() / all.len() as f32;
    let (m, t) = (mean(&clean), mean(&truth));
    assert!((m - t).abs() / t < 0.02, "{m} against {t}");
    assert!(rmse(&clean, &truth, &all) < rmse(&noisy, &truth, &all));
}

struct Traced(Arc<TracedWorld>, Option<Denoise>);

impl Draw for Traced {
    fn draw<B: Device>(&self, gpu: &mut B) -> Vec<u8> {
        drawn(gpu, &self.0, 4, None, 4, self.1).0
    }
}

#[test]
fn a_traced_view_draws_alike_on_every_device_here() {
    let packed = Arc::new(TracedWorld::new(&world()).expect("a world"));
    for denoise in [None, Some(Denoise::DEFAULT)] {
        let cpu = Traced(Arc::clone(&packed), denoise).draw(&mut CpuRaster::new());
        for (device, px) in on_devices(&Traced(Arc::clone(&packed), denoise)) {
            let off = differing(&cpu, &px, 4);
            assert!(
                off * 50 < (W * H) as usize,
                "{off} pixels differ between the CPU raster and {device}, denoised {}",
                denoise.is_some()
            );
        }
    }
}

#[test]
#[ignore]
#[cfg(target_vendor = "apple")]
fn how_long_a_path_a_pixel_takes_on_metal() {
    use viso_gpu::GpuBackend;
    let Some(mut gpu) = viso_gpu::MetalBackend::try_new() else {
        return;
    };
    let cube = mesh(Shape::Cube);
    let ball = mesh(Shape::Sphere);
    let mut meshes = vec![(&cube, placed([0.0, -0.5, 0.0], [50.0, 0.5, 50.0]), [0.6; 3])];
    for k in 0..200 {
        let (x, z) = ((k % 20) as f32 - 10.0, (k / 20) as f32 * 1.5 - 7.0);
        let m = if k % 2 == 0 { &ball } else { &cube };
        meshes.push((m, placed([x, 0.4, z], [0.4; 3]), [0.7, 0.6, 0.5]));
    }
    let scene = BakeScene::shaded(meshes);
    let packed = Arc::new(TracedWorld::new(&scene).unwrap());
    for denoise in [None, Some(Denoise::DEFAULT)] {
        let (w, h) = (1280u32, 720u32);
        viso_render::scene3d::link_for(&gpu);
        let mut r = Renderer::new(&mut gpu, TextureFormat::Bgra8UnormSrgb);
        r.set_surface_size([w as f32, h as f32], 1.0);
        let target = gpu.create_texture(&TextureDesc {
            width: w,
            height: h,
            format: TextureFormat::Bgra8UnormSrgb,
            render_target: true,
            label: "timed",
        });
        let mut f = frame(
            &packed,
            Camera {
                eye: vec3(0.0, 4.0, 12.0),
                target: Vec3::ZERO,
                ..Camera::default()
            },
            1000,
            denoise,
        );
        r.swap_scene(SLOT, &mut f);
        let rect = Rect {
            x: 0.0,
            y: 0.0,
            w: w as f32,
            h: h as f32,
        };
        let mut run = |gpu: &mut viso_gpu::MetalBackend, n: u32| {
            let t = std::time::Instant::now();
            for _ in 0..n {
                r.upload(
                    gpu,
                    &[Primitive::Scene(SceneDraw {
                        rect,
                        slot: SLOT,
                        revision: 1,
                        mask: None,
                    })],
                );
                r.render_to_texture(gpu, target, [0.0; 4], [w as f32, h as f32]);
            }
            let _ = gpu.read(target);
            t.elapsed() / n
        };
        run(&mut gpu, 2);
        let each = run(&mut gpu, 20);
        eprintln!(
            "{} triangles, {w}×{h}: {each:?} a path a pixel",
            scene.triangles()
        );
    }
}
