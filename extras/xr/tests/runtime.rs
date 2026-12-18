//! A session against the device's OpenXR runtime, on GLES and on Vulkan:
//! it starts, its frames draw each eye through its own camera into the
//! runtime's images (both in one pass into one array's layers where the
//! device can) with the scene's depth beside them where the runtime takes
//! depth, a panel is drawn into its own image and shown as a quad, the
//! controllers read and pulse, and it ends when asked. Where no runtime is
//! (no loader, no headset, no Vulkan device for it) the test says so and
//! passes, unless `VISO_XR_REQUIRE` is set; a headless Monado
//! (`XRT_COMPOSITOR_NULL=1`, `SIMULATED_ENABLE=1`, and
//! `SIMULATED_LEFT=simple SIMULATED_RIGHT=simple` for controllers to pulse)
//! is one to run it against, with llvmpipe and lavapipe.

#![cfg(any(target_os = "linux", target_os = "android"))]

use viso_gpu::{Gles3Backend, TextureFormat, TextureId, VulkanBackend};
use viso_math::{LinearStraight, Quat, Vec3, vec2, vec3};
use viso_render::scene3d::{SceneFrame, Shape, instance};
use viso_render::{Border, Primitive, Quad, Rect, Renderer, Rgba, SceneDraw, SceneSlot};
use viso_xr::{Hand, Panel, Pose, SessionState, Xr, XrBackend, XrError, XrOptions};

const BACKGROUND: [f32; 4] = [0.0, 0.0, 0.0, 1.0];

/// A floor and a ring of boxes about the origin at head height, seen by
/// `camera`.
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

fn whole(w: u32, h: u32) -> Rect {
    Rect {
        x: 0.0,
        y: 0.0,
        w: w as f32,
        h: h as f32,
    }
}

/// Whether a session that would not open should skip the test.
fn skipped(e: &XrError) -> bool {
    std::env::var_os("VISO_XR_REQUIRE").is_none()
        && matches!(
            e,
            XrError::Loader(_) | XrError::NoHeadset | XrError::Graphics(_)
        )
}

/// What a run of frames drew and read back.
#[derive(Default)]
struct Seen {
    drawn: u32,
    pulsed: bool,
    at_once: bool,
    /// Each eye's image and, where the scene's depth was drawn into it,
    /// its depth, read back at the fifth frame.
    eyes: Vec<Vec<u8>>,
    depths: Vec<Vec<u8>>,
    /// Frames whose every eye handed the compositor its depth.
    depth_frames: u32,
    /// The panel's image as first drawn, and how many frames drew it.
    panel: Vec<u8>,
    panel_draws: u32,
    /// A tracked controller's pointer was there.
    aimed: bool,
}

/// Runs `xr`'s frames until it ends, drawing the scene into each eye, its
/// depth where the runtime takes it, and a panel; `read` reads a texture
/// back, a depth image too where `depths`.
fn run<G: XrBackend>(
    gpu: &mut G,
    xr: &mut Xr<G>,
    read: fn(&mut G, TextureId) -> Vec<u8>,
    depths: bool,
) -> Seen {
    viso_render::scene3d::link_for(gpu);
    let mut renderer = Renderer::new(gpu, xr.format());
    viso_render::scene3d::link_for(gpu);
    let mut panel_renderer = Renderer::new(gpu, xr.format());
    let panel = xr
        .add_panel(
            gpu,
            Panel {
                pose: Pose {
                    position: vec3(0.0, 1.5, -1.0),
                    orientation: Quat::IDENTITY,
                },
                size: vec2(0.6, 0.4),
                pixels: [300, 200],
            },
        )
        .expect("a panel");
    let slot = SceneSlot(0);
    let mut revision = 0;
    let mut seen = Seen::default();
    for _ in 0..600 {
        let Some(mut frame) = xr.begin_frame(gpu).expect("a frame") else {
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
        assert_eq!(l.depth.is_some(), xr.takes_depth());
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
                gpu,
                &[Primitive::Scene(SceneDraw {
                    rect: whole(w, h),
                    slot,
                    revision,
                    mask: None,
                })],
            );
            let viewport = [w as f32, h as f32];
            let kept = match frame.views_depth {
                Some(depth) => renderer
                    .render_views_to_texture_with_depth(gpu, views, depth, BACKGROUND, viewport)
                    .expect("a stereo frame draws both eyes in one pass"),
                None => {
                    assert!(
                        renderer.render_views_to_texture(gpu, views, BACKGROUND, viewport),
                        "a stereo frame draws both eyes in one pass"
                    );
                    false
                }
            };
            for eye in &mut frame.eyes {
                eye.depth_drawn = kept;
            }
            seen.at_once = true;
        }
        let one_by_one = frame.views.is_none();
        for eye in frame.eyes.iter_mut().filter(|_| one_by_one) {
            let [w, h] = eye.size;
            renderer.set_surface_size([w as f32, h as f32], 1.0);
            let mut f = scene(eye.camera);
            renderer.swap_scene(slot, &mut f);
            revision += 1;
            renderer.upload(
                gpu,
                &[Primitive::Scene(SceneDraw {
                    rect: whole(w, h),
                    slot,
                    revision,
                    mask: None,
                })],
            );
            let viewport = [w as f32, h as f32];
            match eye.depth {
                Some(depth) => {
                    eye.depth_drawn = renderer
                        .render_to_texture_with_depth(gpu, eye.target, depth, BACKGROUND, viewport);
                }
                None => renderer.render_to_texture(gpu, eye.target, BACKGROUND, viewport),
            }
        }
        if frame.eyes.iter().all(|e| e.depth_drawn) {
            seen.depth_frames += 1;
        }
        // The panel, drawn when it is new: red, a white bar along its top.
        for p in &frame.panels {
            assert_eq!(p.panel, panel);
            let [w, h] = p.size;
            panel_renderer.set_surface_size([w as f32, h as f32], 1.0);
            panel_renderer.upload(
                gpu,
                &[
                    Primitive::Quad(Quad {
                        rect: whole(w, h),
                        color: Rgba::new(1.0, 0.0, 0.0, 1.0),
                        radius: 0.0,
                        border: Border::NONE,
                    }),
                    Primitive::Quad(Quad {
                        rect: whole(w, h / 4),
                        color: Rgba::new(1.0, 1.0, 1.0, 1.0),
                        radius: 0.0,
                        border: Border::NONE,
                    }),
                ],
            );
            panel_renderer.render_to_texture(gpu, p.target, [0.0; 4], [w as f32, h as f32]);
            if seen.panel_draws == 0 {
                seen.panel = read(gpu, p.target);
            }
            seen.panel_draws += 1;
        }
        if seen.drawn == 4 {
            for eye in &frame.eyes {
                seen.eyes.push(read(gpu, eye.target));
                if let (Some(d), true, true) = (eye.depth, eye.depth_drawn, depths) {
                    seen.depths.push(read(gpu, d));
                }
            }
        }
        xr.end_frame(gpu, frame).expect("the frame shows");
        seen.drawn += 1;
        let left = *xr.input().controller(Hand::Left);
        if xr.state() == SessionState::Focused && left.active && !seen.pulsed {
            assert!(left.grip.is_some(), "a tracked controller has a grip pose");
            xr.vibrate(Hand::Left, 0.5, 0.1, None).expect("a pulse");
            seen.pulsed = true;
        }
        if left.active && left.aim.is_some() {
            let aim = xr.aim(Hand::Left).expect("a tracked aim points");
            assert!((aim.ray.direction.length() - 1.0).abs() < 1e-4);
            seen.aimed = true;
        }
        if seen.drawn == 30 {
            xr.request_exit();
        }
    }
    seen
}

/// The sums of each channel of row `y` of an image `w` texels wide, four
/// bytes a texel.
fn row(px: &[u8], w: u32, y: usize) -> [u32; 3] {
    let r = &px[y * w as usize * 4..(y + 1) * w as usize * 4];
    let mut sum = [0u32; 3];
    for p in r.chunks(4) {
        for c in 0..3 {
            sum[c] += u32::from(p[c]);
        }
    }
    sum
}

/// What every run checks: frames drawn, the controller pulsed, the eyes
/// drawn and different, the panel drawn once, red under a white top.
fn check_common<G: XrBackend>(gpu: &G, seen: &Seen, rgba: bool, upright: bool) {
    assert!(seen.drawn >= 30, "{} frames drawn", seen.drawn);
    assert!(seen.pulsed, "a controller was there to pulse");
    assert!(seen.aimed, "a controller's aim was there");
    // A device drawing two views a pass draws both eyes in one.
    assert_eq!(seen.at_once, gpu.caps().multiview);
    // Each eye drew the scene, not only the clear colour, and the two
    // differ.
    assert_eq!(seen.eyes.len(), 2);
    for px in &seen.eyes {
        let distinct: std::collections::HashSet<&[u8]> = px.chunks(4).collect();
        assert!(distinct.len() > 8, "{} colours", distinct.len());
    }
    assert_ne!(seen.eyes[0], seen.eyes[1]);
    // Drawn once, shown since.
    assert_eq!(seen.panel_draws, 1);
    let (red, blue) = if rgba { (0, 2) } else { (2, 0) };
    let w = 300;
    let rows = seen.panel.len() / (w as usize * 4);
    assert_eq!(rows, 200);
    let (first, last) = (row(&seen.panel, w, 0), row(&seen.panel, w, rows - 1));
    // Its top row white, its bottom red: upright as the compositor shows
    // the image (a GL image's first row is its bottom).
    let (top, bottom) = if upright {
        (first, last)
    } else {
        (last, first)
    };
    assert!(top[blue] > 200 * w, "the top is white: {top:?}");
    assert!(
        bottom[red] > 200 * w && bottom[blue] < 40 * w,
        "the bottom is red: {bottom:?}"
    );
}

#[test]
fn a_session_draws_its_eyes_and_reads_its_controllers() {
    let Some(mut gpu) = Gles3Backend::try_new() else {
        eprintln!("no GLES driver; skipped");
        return;
    };
    let mut xr = match Xr::new(&mut gpu, &XrOptions::default()) {
        Ok(xr) => xr,
        Err(e) if skipped(&e) => {
            eprintln!("no OpenXR runtime here ({e}): skipped");
            return;
        }
        Err(e) => panic!("{e}"),
    };
    let sizes = xr.eye_sizes();
    assert_eq!(sizes.len(), 2, "a stereo headset");
    let seen = run(&mut gpu, &mut xr, |gpu, t| gpu.read_texture(t), false);
    assert_eq!(xr.state(), SessionState::Exiting);
    check_common(&gpu, &seen, true, false);
    // Upright as the compositor shows a GL image: its first row the bottom,
    // the grey floor, and its last the top, the blue sky.
    let [w, _] = sizes[0];
    let rows = seen.eyes[0].len() / (w as usize * 4);
    let (bottom, top) = (row(&seen.eyes[0], w, 0), row(&seen.eyes[0], w, rows - 1));
    assert!(2 * top[2] > 3 * top[0], "the top is sky: {top:?}");
    assert!(
        4 * bottom[2] < 5 * bottom[0],
        "the bottom is floor: {bottom:?}"
    );
    xr.close(&mut gpu);
}

#[test]
fn a_vulkan_session_draws_its_eyes_and_their_depth() {
    let (mut xr, mut gpu) = match Xr::new_vulkan(&XrOptions::default()) {
        Ok(opened) => opened,
        Err(e) if skipped(&e) => {
            eprintln!("no OpenXR runtime with Vulkan here ({e}): skipped");
            return;
        }
        Err(e) => panic!("{e}"),
    };
    let sizes = xr.eye_sizes();
    assert_eq!(sizes.len(), 2, "a stereo headset");
    // The scene's own format, which it renders straight into.
    assert_eq!(xr.format(), TextureFormat::Bgra8UnormSrgb);
    let seen = run(&mut gpu, &mut xr, VulkanBackend::read_texture, true);
    assert_eq!(xr.state(), SessionState::Exiting);
    check_common(&gpu, &seen, false, true);
    // Its first row the top, the blue sky, and its last the bottom, the
    // grey floor (BGRA).
    let [w, _] = sizes[0];
    let rows = seen.eyes[0].len() / (w as usize * 4);
    let (top, bottom) = (row(&seen.eyes[0], w, 0), row(&seen.eyes[0], w, rows - 1));
    assert!(2 * top[0] > 3 * top[2], "the top is sky: {top:?}");
    assert!(
        4 * bottom[0] < 5 * bottom[2],
        "the bottom is floor: {bottom:?}"
    );
    if xr.takes_depth() {
        // Every frame handed each eye's depth over, reversed: 0 for the
        // sky, near / distance for what is in view, none nearer than the
        // floor below the head.
        assert_eq!(seen.depth_frames, seen.drawn, "depth with every frame");
        assert_eq!(seen.depths.len(), 2);
        for d in &seen.depths {
            let values: Vec<f32> = d
                .chunks(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                .collect();
            assert_eq!(values.len(), (sizes[0][0] * sizes[0][1]) as usize);
            let near = XrOptions::default().near;
            assert!(values.iter().all(|&v| (0.0..=near / 0.5).contains(&v)));
            let sky = values.iter().filter(|&&v| v == 0.0).count();
            let solid = values.len() - sky;
            assert!(sky > values.len() / 20, "{sky} texels of sky");
            assert!(
                solid > values.len() / 4,
                "{solid} texels of floor and boxes"
            );
        }
    } else {
        eprintln!("the runtime takes no depth: depth not checked");
    }
    xr.close(&mut gpu);
}
