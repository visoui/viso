use viso_gpu::scene::SceneVertex;
use viso_math::{Mat4, Vec3, vec3};

use super::super::group::SceneMesh;
use super::*;

/// A quad `half` across at height 0, facing up.
fn ground(half: f32) -> SceneMesh {
    let v = |x: f32, z: f32| SceneVertex {
        position: [x, 0.0, z],
        normal: [0.0, 1.0, 0.0],
        uv: [0.0; 2],
        tangent: [1.0, 0.0, 0.0, 1.0],
    };
    SceneMesh::new(
        vec![
            v(-half, -half),
            v(half, -half),
            v(-half, half),
            v(half, half),
        ],
        &[],
        &[0, 2, 1, 1, 2, 3],
    )
}

fn shape(shape: super::super::Shape) -> SceneMesh {
    let (vertices, indices) = shape.geometry();
    let indices: Vec<u32> = indices.into_iter().map(u32::from).collect();
    SceneMesh::new(vertices, &[], &indices)
}

fn placed(at: [f32; 3], half: [f32; 3]) -> Mat4 {
    Mat4::from_translation(Vec3::new(at[0], at[1], at[2]))
        .mul(&Mat4::from_scale(Vec3::new(half[0], half[1], half[2])))
}

/// A sky of constant radiance `l`.
fn sky(l: f32) -> [[f32; 4]; 9] {
    let mut sh = [[0.0; 4]; 9];
    sh[0] = [l, l, l, 0.0];
    sh
}

fn looking_down(height: f32) -> Camera {
    Camera {
        eye: vec3(0.0, height, 0.01),
        target: Vec3::ZERO,
        up: vec3(0.0, 0.0, -1.0),
        ..Camera::default()
    }
}

fn mean(image: &[[f32; 3]]) -> [f32; 3] {
    let n = image.len() as f32;
    image
        .iter()
        .fold([0.0; 3], |s, c| add(s, *c))
        .map(|v| v / n)
}

/// The root of the mean square of `a`'s difference from `b`, luminance.
fn rmse(a: &[[f32; 3]], b: &[[f32; 3]]) -> f32 {
    let sum: f32 = a
        .iter()
        .zip(b)
        .map(|(x, y)| (luminance(*x) - luminance(*y)).powi(2))
        .sum();
    (sum / a.len() as f32).sqrt()
}

#[test]
fn open_ground_returns_its_albedo_of_the_sky_and_of_the_sun_by_its_cosine() {
    let floor = ground(500.0);
    let world = BakeScene::shaded([(&floor, Mat4::IDENTITY, [0.5; 3])]);
    let light = ProbeLight {
        toward: unit([0.0, 1.0, 1.0]),
        sun: [2.0; 3],
        sky: sky(0.5),
        ambient: 2.0,
    };
    let mut tracer = PathTracer::new(32, 24);
    tracer.trace(&world, &light, &looking_down(5.0), &Trace::DEFAULT, 64);
    assert_eq!(tracer.samples(), 64);
    // A white sky of 1 over the ground's half, and the sun's 2 at 45°.
    let want = 0.5 * 1.0 + 0.5 * 2.0 * core::f32::consts::FRAC_1_SQRT_2;
    let got = mean(&tracer.image());
    for v in got {
        assert!((v - want).abs() / want < 0.01, "{got:?} against {want}");
    }
    // Looking up, the sky as it is.
    let up = Camera {
        eye: vec3(0.0, 1.0, 0.0),
        target: vec3(0.0, 2.0, 0.01),
        ..Camera::default()
    };
    tracer.trace(&world, &light, &up, &Trace::DEFAULT, 1);
    assert_eq!(tracer.samples(), 1, "a new camera starts over");
    for c in tracer.image() {
        assert!(c.iter().all(|&v| (v - 1.0).abs() < 1e-4), "{c:?}");
    }
}

#[test]
fn a_box_shadows_the_ground_and_a_red_wall_reddens_it() {
    let floor = ground(500.0);
    let cube = shape(super::super::Shape::Cube);
    // A grey ground, a white box standing on it, the sun straight above.
    let world = BakeScene::shaded([
        (&floor, Mat4::IDENTITY, [0.5; 3]),
        (&cube, placed([0.0, 0.5, 0.0], [0.5; 3]), [0.8; 3]),
    ]);
    let light = ProbeLight {
        toward: unit([1.0, 1.0, 0.0]),
        sun: [3.0; 3],
        sky: sky(0.2),
        ambient: 1.0,
    };
    let camera = looking_down(8.0);
    let mut tracer = PathTracer::new(48, 48);
    tracer.trace(&world, &light, &camera, &Trace::DEFAULT, 64);
    let image = tracer.image();
    // The pixel over a point of the ground.
    let rays = Rays::of(&camera, [48, 48]);
    let pixel = |x: f32, z: f32| {
        let at = (0..48 * 48)
            .min_by(|&a, &b| {
                let off = |i: usize| {
                    let (from, dir) = rays.through((i % 48) as f32 + 0.5, (i / 48) as f32 + 0.5);
                    let t = -from[1] / dir[1];
                    let p = add(from, scale(dir, t));
                    (p[0] - x).powi(2) + (p[2] - z).powi(2)
                };
                off(a).total_cmp(&off(b))
            })
            .unwrap();
        image[at]
    };
    // The sun at 45° casts the box's shadow a metre off its far side.
    let shadow = luminance(pixel(-1.0, 0.0));
    let lit = luminance(pixel(1.5, 1.5));
    assert!(lit > 0.5 * 3.0 * core::f32::consts::FRAC_1_SQRT_2, "{lit}");
    assert!(shadow < 0.3 * lit, "{shadow} against {lit}");

    // A red wall in the sun reddens the ground before it, not afar.
    let wall = shape(super::super::Shape::Cube);
    let world = BakeScene::shaded([
        (&floor, Mat4::IDENTITY, [0.8; 3]),
        (
            &wall,
            placed([3.0, 2.0, 0.0], [0.2, 2.0, 3.0]),
            [0.9, 0.1, 0.1],
        ),
    ]);
    let light = ProbeLight {
        toward: unit([-1.0, 1.0, 0.0]),
        sun: [3.0; 3],
        sky: sky(0.1),
        ambient: 1.0,
    };
    let camera = Camera {
        eye: vec3(0.0, 10.0, 0.01),
        ..looking_down(10.0)
    };
    let mut tracer = PathTracer::new(48, 48);
    tracer.trace(&world, &light, &camera, &Trace::DEFAULT, 128);
    let image = tracer.image();
    let rays = Rays::of(&camera, [48, 48]);
    let ratio = |x: f32| {
        let i = (0..48 * 48)
            .min_by(|&a, &b| {
                let off = |i: usize| {
                    let (from, dir) = rays.through((i % 48) as f32 + 0.5, (i / 48) as f32 + 0.5);
                    let t = -from[1] / dir[1];
                    let p = add(from, scale(dir, t));
                    (p[0] - x).powi(2) + p[2].powi(2)
                };
                off(a).total_cmp(&off(b))
            })
            .unwrap();
        image[i][0] / image[i][1]
    };
    let (near, far) = (ratio(2.5), ratio(-4.0));
    assert!(
        near > 1.15 && near > far + 0.08,
        "red by the wall: {near}, afar {far}"
    );
}

#[test]
fn an_image_is_the_same_however_its_samples_are_taken() {
    let floor = ground(50.0);
    let ball = shape(super::super::Shape::Sphere);
    let world = BakeScene::shaded([
        (&floor, Mat4::IDENTITY, [0.6; 3]),
        (&ball, placed([0.0, 1.0, 0.0], [1.0; 3]), [0.7, 0.5, 0.3]),
    ]);
    let light = ProbeLight {
        toward: unit([0.4, 1.0, 0.3]),
        sun: [2.0; 3],
        sky: sky(0.3),
        ambient: 1.0,
    };
    let camera = Camera {
        eye: vec3(0.0, 2.0, 6.0),
        target: vec3(0.0, 1.0, 0.0),
        ..Camera::default()
    };
    let run = |steps: &[u32]| {
        let mut tracer = PathTracer::new(24, 16);
        for &s in steps {
            tracer.trace(&world, &light, &camera, &Trace::DEFAULT, s);
        }
        tracer
            .image()
            .iter()
            .flat_map(|c| c.map(f32::to_bits))
            .collect::<Vec<_>>()
    };
    let whole = run(&[4]);
    assert_eq!(whole, run(&[4]), "bit for bit");
    // Summed in another order the mean rounds apart by an ulp or so.
    let parts: Vec<f32> = run(&[1, 3]).into_iter().map(f32::from_bits).collect();
    for (a, b) in whole.iter().map(|&v| f32::from_bits(v)).zip(parts) {
        assert!((a - b).abs() <= 1e-5 * a.abs().max(1.0), "{a} {b}");
    }
}

#[test]
fn a_ball_is_shaded_smooth_across_its_faces() {
    let ball = shape(super::super::Shape::Sphere);
    let smooth = BakeScene::shaded([(&ball, Mat4::IDENTITY, [1.0; 3])]);
    let flat = BakeScene::tinted([(&ball, Mat4::IDENTITY, [1.0; 3])]);
    let mut worse = 0.0f32;
    let mut better = 0.0f32;
    for k in 0..200 {
        let a = k as f32 * 0.37;
        let dir = unit([a.sin() * 0.3, -1.0, a.cos() * 0.3]);
        let from = scale(dir, -3.0);
        let (t, tri) = smooth.nearest(from, dir, 0.0, f32::MAX).expect("a hit");
        let radial = unit(add(from, scale(dir, t)));
        let n = smooth.shading(tri, from, dir);
        let f = flat.shading(tri, from, dir);
        worse = worse.max(1.0 - dot(f, radial));
        better = better.max(1.0 - dot(n, radial));
    }
    assert!(better < 0.2 * worse, "{better} against the faces' {worse}");
}

#[test]
fn denoised_a_few_paths_read_near_many() {
    let floor = ground(50.0);
    let ball = shape(super::super::Shape::Sphere);
    let cube = shape(super::super::Shape::Cube);
    let world = BakeScene::shaded([
        (&floor, Mat4::IDENTITY, [0.6; 3]),
        (&ball, placed([-1.2, 1.0, 0.0], [1.0; 3]), [0.8, 0.3, 0.2]),
        (&cube, placed([1.3, 0.7, 0.5], [0.7; 3]), [0.2, 0.5, 0.8]),
    ]);
    let light = ProbeLight {
        toward: unit([0.5, 1.0, 0.4]),
        sun: [2.5; 3],
        sky: sky(0.4),
        ambient: 1.0,
    };
    let camera = Camera {
        eye: vec3(0.0, 3.0, 7.0),
        target: vec3(0.0, 0.8, 0.0),
        ..Camera::default()
    };
    let size = (160, 100);
    let mut reference = PathTracer::new(size.0, size.1);
    reference.trace(&world, &light, &camera, &Trace::DEFAULT, 256);
    let truth = reference.image();
    let mut few = PathTracer::new(size.0, size.1);
    few.trace(&world, &light, &camera, &Trace::DEFAULT, 4);
    let noisy = few.image();
    let clean = few.denoised(&Denoise::DEFAULT);
    // Where the picture is smooth (each pixel within 0.05 of its eight
    // neighbours), the noise is mostly gone.
    let (w, h) = (size.0 as usize, size.1 as usize);
    let smooth: Vec<usize> = (0..w * h)
        .filter(|&i| {
            let (x, y) = (i % w, i / w);
            x > 0 && y > 0 && x + 1 < w && y + 1 < h && {
                let l = luminance(truth[i]);
                (0..9).all(|k| {
                    let q = (y + k / 3 - 1) * w + x + k % 3 - 1;
                    (luminance(truth[q]) - l).abs() < 0.05
                })
            }
        })
        .collect();
    assert!(smooth.len() > w * h / 2, "{}", smooth.len());
    let pick = |img: &[[f32; 3]]| smooth.iter().map(|&i| img[i]).collect::<Vec<_>>();
    let (before, after) = (
        rmse(&pick(&noisy), &pick(&truth)),
        rmse(&pick(&clean), &pick(&truth)),
    );
    assert!(after < 0.25 * before, "{after} against {before}");
    // Overall closer, the light kept (the mean within 2 %).
    assert!(rmse(&clean, &truth) < rmse(&noisy, &truth));
    let (m, t) = (luminance(mean(&clean)), luminance(mean(&truth)));
    assert!((m - t).abs() / t < 0.02, "{m} against {t}");
    // Outlines kept: across one, no worse than the paths themselves.
    let edges: Vec<usize> = (0..w * h)
        .filter(|&i| i % w + 1 < w && (luminance(truth[i]) - luminance(truth[i + 1])).abs() > 0.3)
        .collect();
    let at = |img: &[[f32; 3]]| edges.iter().map(|&i| img[i]).collect::<Vec<_>>();
    let (noisy_edge, clean_edge) = (
        rmse(&at(&noisy), &at(&truth)),
        rmse(&at(&clean), &at(&truth)),
    );
    assert!(
        clean_edge < 1.1 * noisy_edge,
        "outlines {clean_edge} against {noisy_edge}"
    );
}

#[test]
#[ignore]
fn how_long_a_trace_takes() {
    let floor = ground(50.0);
    let ball = shape(super::super::Shape::Sphere);
    let cube = shape(super::super::Shape::Cube);
    let mut meshes = vec![(&floor, Mat4::IDENTITY, [0.6; 3])];
    for k in 0..200 {
        let (x, z) = ((k % 20) as f32 - 10.0, (k / 20) as f32 * 1.5 - 7.0);
        let m = if k % 2 == 0 { &ball } else { &cube };
        meshes.push((m, placed([x, 0.4, z], [0.4; 3]), [0.7, 0.6, 0.5]));
    }
    let world = BakeScene::shaded(meshes);
    let light = ProbeLight {
        toward: unit([0.5, 1.0, 0.4]),
        sun: [2.5; 3],
        sky: sky(0.4),
        ambient: 1.0,
    };
    let camera = Camera {
        eye: vec3(0.0, 4.0, 12.0),
        target: vec3(0.0, 0.0, 0.0),
        ..Camera::default()
    };
    let mut tracer = PathTracer::new(1280, 720);
    let t = std::time::Instant::now();
    tracer.trace(&world, &light, &camera, &Trace::DEFAULT, 1);
    let one = t.elapsed();
    let t = std::time::Instant::now();
    tracer.trace(&world, &light, &camera, &Trace::DEFAULT, 4);
    let four = t.elapsed();
    let t = std::time::Instant::now();
    let _ = tracer.denoised(&Denoise::DEFAULT);
    eprintln!(
        "{} triangles, 1280×720: a path a pixel {one:?}, four {four:?}, denoised {:?}",
        world.triangles(),
        t.elapsed()
    );
}

/// The world texture a traced view reads, nearest texel, and no mean yet.
struct Packed<'a>(&'a TracedWorld);

impl viso_gpu::scene::SceneTextures for Packed<'_> {
    fn sample(&self, slot: usize, uv: [f32; 2], _: [f32; 2], _: [f32; 2]) -> [f32; 4] {
        if slot != viso_gpu::scene::TRACE_WORLD_SLOT {
            return [0.0; 4];
        }
        let w = viso_gpu::scene::TRACE_WIDTH as usize;
        let x = ((uv[0] * w as f32) as usize).min(w - 1);
        let y = ((uv[1] * self.0.rows as f32) as usize).min(self.0.rows as usize - 1);
        self.0.texels[y * w + x]
    }
}

#[test]
fn the_device_program_traces_the_paths_this_tracer_does() {
    let floor = ground(50.0);
    let ball = shape(super::super::Shape::Sphere);
    let cube = shape(super::super::Shape::Cube);
    let world = BakeScene::shaded([
        (&floor, Mat4::IDENTITY, [0.6; 3]),
        (&ball, placed([-1.2, 1.0, 0.0], [1.0; 3]), [0.8, 0.3, 0.2]),
        (&cube, placed([1.3, 0.7, 0.5], [0.7; 3]), [0.2, 0.5, 0.8]),
    ]);
    let light = ProbeLight {
        toward: unit([0.5, 1.0, 0.4]),
        sun: [2.5; 3],
        sky: sky(0.4),
        ambient: 1.0,
    };
    let camera = Camera {
        eye: vec3(0.0, 3.0, 7.0),
        target: vec3(0.0, 0.8, 0.0),
        ..Camera::default()
    };
    let (w, h) = (64u32, 40u32);
    let packed = TracedWorld::new(&world).expect("a world");
    let trace = Trace {
        clamp: 8.0,
        ..Trace::DEFAULT
    };
    let inverse = camera.view_proj(w as f32 / h as f32).invert();
    for sample in [0, 5] {
        let mut tracer = PathTracer::new(w, h);
        if sample > 0 {
            tracer.trace(&world, &light, &camera, &trace, sample);
        }
        let before = tracer.image();
        tracer.trace(&world, &light, &camera, &trace, 1);
        let after = tracer.image();
        let n = sample as f32;
        let uniforms = trace_uniforms(
            &packed,
            &light,
            &trace,
            &inverse,
            camera.eye.to_array(),
            [w, h],
            sample,
        );
        let mut off = 0;
        for i in 0..(w * h) as usize {
            let (x, y) = ((i as u32 % w) as f32, (i as u32 / w) as f32);
            let ndc = [
                (x + 0.5) / w as f32 * 2.0 - 1.0,
                1.0 - (y + 0.5) / h as f32 * 2.0,
            ];
            let got = viso_gpu::scene::trace_path(&uniforms, ndc, &Packed(&packed)).0;
            // This tracer's path: the sum after it less the sum before.
            let want: [f32; 3] =
                core::array::from_fn(|k| after[i][k] * (n + 1.0) - before[i][k] * n);
            if (0..3).any(|k| (got[k] - want[k]).abs() > 2e-3 * want[k].abs().max(1.0)) {
                off += 1;
            }
        }
        // A rare path may part where a ray grazes an edge.
        assert!(
            off * 200 < (w * h) as usize,
            "sample {sample}: {off} paths apart"
        );
    }
}
