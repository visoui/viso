//! A session against the device's OpenXR runtime: it starts, its frames
//! draw each eye through its own camera into the runtime's images (both in
//! one pass into one array's layers where the device can), the
//! controllers read and pulse, and it ends when asked. Where no runtime is
//! (no loader, no headset) the test says so and passes, unless
//! `VISO_XR_REQUIRE` is set; a headless Monado (`XRT_COMPOSITOR_NULL=1`,
//! `SIMULATED_ENABLE=1`) is one to run it against.

#![cfg(any(target_os = "linux", target_os = "android"))]

use viso_gpu::{Gles3Backend, GpuBackend};
use viso_math::{LinearStraight, Quat, Vec3, vec3};
use viso_render::scene3d::{SceneFrame, Shape, instance};
use viso_render::{Primitive, Rect, Renderer, SceneDraw, SceneSlot};
use viso_xr::{Hand, SessionState, Xr, XrError, XrOptions};

const BACKGROUND: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// A floor and a ring of boxes about the origin at head height, seen by
/// `eye`.
fn scene(camera: viso_render::scene3d::Camera) -> SceneFrame {
    let mut f = SceneFrame::new();
    f.camera = camera;
    f.background = LinearStraight::new(0.1, 0.2, 0.4, 1.0);
    f.push(
        Shape::Plane,
        instance(
            Vec3::ZERO,
            Quat::IDENTITY,
            Vec3::splat(20.0),
            LinearStraight::new(0.6, 0.6, 0.6, 1.0),
        ),
    );
    for k in 0..8 {
        let a = k as f32 * core::f32::consts::FRAC_PI_4;
        f.push(
            Shape::Cube,
            instance(
                vec3(2.0 * a.sin(), 1.5, -2.0 * a.cos()),
                Quat::IDENTITY,
                Vec3::splat(0.5),
                LinearStraight::new(0.9, 0.2 + 0.1 * k as f32, 0.2, 1.0),
            ),
        );
    }
    f
}

#[test]
fn a_session_draws_its_eyes_and_reads_its_controllers() {
    let mut gpu = Gles3Backend::new();
    let mut xr = match Xr::new(&mut gpu, &XrOptions::default()) {
        Ok(xr) => xr,
        Err(e @ (XrError::Loader(_) | XrError::NoHeadset))
            if std::env::var_os("VISO_XR_REQUIRE").is_none() =>
        {
            eprintln!("no OpenXR runtime here ({e}): skipped");
            return;
        }
        Err(e) => panic!("{e}"),
    };
    let sizes = xr.eye_sizes();
    assert_eq!(sizes.len(), 2, "a stereo headset");
    let mut renderer = Renderer::new(&mut gpu, xr.format());
    let slot = SceneSlot(0);
    let mut revision = 0;
    let mut drawn = 0;
    let mut pulsed = false;
    let mut seen = Vec::new();
    let mut at_once = false;
    for _ in 0..600 {
        let Some(frame) = xr.begin_frame(&mut gpu).expect("a frame") else {
            if xr.state() == SessionState::Exiting {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
            continue;
        };
        assert_eq!(frame.eyes.len(), 2);
        // The eyes are apart, and each frustum is off-centre outward.
        let [l, r] = [frame.eyes[0], frame.eyes[1]];
        assert!((l.pose.position - r.pose.position).length() > 0.01);
        // Both eyes at once where they are one array's layers.
        if let Some(views) = frame.views {
            let [w, h] = l.size;
            renderer.set_surface_size([w as f32, h as f32], 1.0);
            let mut f = scene(l.camera);
            f.stereo = Some(r.camera);
            f.lighting.occlusion.strength = 0.0;
            renderer.swap_scene(slot, &mut f);
            revision += 1;
            renderer.upload(
                &mut gpu,
                &[Primitive::Scene(SceneDraw {
                    rect: Rect {
                        x: 0.0,
                        y: 0.0,
                        w: w as f32,
                        h: h as f32,
                    },
                    slot,
                    revision,
                    mask: None,
                })],
            );
            assert!(
                renderer.render_views_to_texture(&mut gpu, views, BACKGROUND, [w as f32, h as f32]),
                "a stereo frame draws both eyes in one pass"
            );
            at_once = true;
        }
        for eye in frame.eyes.iter().filter(|_| frame.views.is_none()) {
            let [w, h] = eye.size;
            renderer.set_surface_size([w as f32, h as f32], 1.0);
            let mut f = scene(eye.camera);
            renderer.swap_scene(slot, &mut f);
            revision += 1;
            renderer.upload(
                &mut gpu,
                &[Primitive::Scene(SceneDraw {
                    rect: Rect {
                        x: 0.0,
                        y: 0.0,
                        w: w as f32,
                        h: h as f32,
                    },
                    slot,
                    revision,
                    mask: None,
                })],
            );
            renderer.render_to_texture(&mut gpu, eye.target, BACKGROUND, [w as f32, h as f32]);
        }
        if drawn == 4 {
            for eye in &frame.eyes {
                seen.push(gpu.read_texture(eye.target));
            }
        }
        xr.end_frame(&mut gpu, frame).expect("the frame shows");
        drawn += 1;
        let left = *xr.input().controller(Hand::Left);
        if xr.state() == SessionState::Focused && left.active && !pulsed {
            assert!(left.grip.is_some(), "a tracked controller has a grip pose");
            xr.vibrate(Hand::Left, 0.5, 0.1, None).expect("a pulse");
            pulsed = true;
        }
        if drawn == 30 {
            xr.request_exit();
        }
    }
    assert!(drawn >= 30, "{drawn} frames drawn");
    assert!(pulsed, "a controller was there to pulse");
    assert_eq!(xr.state(), SessionState::Exiting);
    // A device drawing two views a pass draws both eyes in one.
    assert_eq!(at_once, gpu.caps().multiview);
    // Each eye drew the scene, not only the clear colour, and the two
    // differ.
    assert_eq!(seen.len(), 2);
    for px in &seen {
        let distinct: std::collections::HashSet<&[u8]> = px.chunks(4).collect();
        assert!(distinct.len() > 8, "{} colours", distinct.len());
    }
    assert_ne!(seen[0], seen[1]);
    // Upright as the compositor shows a GL image: its first row the bottom,
    // the grey floor, and its last the top, the blue sky.
    let [w, _] = sizes[0];
    let row = |px: &[u8], y: usize| -> [u32; 3] {
        let r = &px[y * w as usize * 4..(y + 1) * w as usize * 4];
        let mut sum = [0u32; 3];
        for p in r.chunks(4) {
            for c in 0..3 {
                sum[c] += u32::from(p[c]);
            }
        }
        sum
    };
    let rows = seen[0].len() / (w as usize * 4);
    let (bottom, top) = (row(&seen[0], 0), row(&seen[0], rows - 1));
    assert!(2 * top[2] > 3 * top[0], "the top is sky: {top:?}");
    assert!(
        4 * bottom[2] < 5 * bottom[0],
        "the bottom is floor: {bottom:?}"
    );
    xr.close(&mut gpu);
}
